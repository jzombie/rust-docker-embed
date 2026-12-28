#![doc = include_str!("../README.md")]
//! Browser-side Muxio RPC client, compiled to WebAssembly.
//!
//! The browser owns the WebSocket; JavaScript glue (`src/rpc.ts` in
//! the frontend) pumps bytes between that socket and this module via
//! `muxio-wasm-rpc-client`'s `static_lib` bridge:
//!
//! - WASM -> network: this crate's emit callback invokes the JS
//!   global `static_muxio_write_bytes_uint8`, which the glue defines
//!   to `socket.send(...)`.
//! - Network -> WASM: the glue calls `static_muxio_read_bytes_uint8`
//!   on every socket message, and the handle-connect/disconnect
//!   exports on open/close.
//!
//! Everything is plain RPC in both directions (no streaming):
//! - Outgoing: [`send_chat_message`] and `fetch_recent_messages`
//!   call the shared contract with the same `call(...)` API a native
//!   Muxio client would use, surfaced to TypeScript as Promises.
//! - Incoming (live events): at init this module registers a handler
//!   for the server's `ChatMessageNotification` calls on the
//!   client's endpoint, and forwards each one to the JS global
//!   `on_chat_message(seq, author, text)` provided by the glue.

use docker_embed_chat_example_service_definition::{
    ChatMessageNotification, GenerateUsername, GetRecentMessages, RpcMethodPrebuffered,
    SendChatMessage, SetTyping, TypingChanged, TypingNotice,
};
use docker_embed_extras::js_sys::Promise;
use docker_embed_extras::muxio_rpc_service_endpoint::RpcServiceEndpointInterface;
use docker_embed_extras::muxio_wasm_rpc_client::{
    RpcCallPrebuffered,
    static_lib::{init_static_client, with_static_client_async},
};
use docker_embed_extras::wasm_bindgen;
use docker_embed_extras::wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    /// Provided by the JS glue (`src/rpc.ts`): called with each chat
    /// message learned about, however it arrived (notification from
    /// the server, history fetch, or our own successful send).
    // sent_at_ms arrives as f64, not i64: wasm-bindgen marshals i64
    // as JS BigInt, which breaks Date arithmetic in the UI. Epoch
    // milliseconds (~1.7e12) are exact in f64 (< 2^53).
    fn on_chat_message(
        seq: u32,
        author: &str,
        text: &str,
        sent_at_ms: f64,
        server_utc_offset_minutes: i32,
    );

    /// Provided by the JS glue: called when someone's typing state
    /// changes, via a server-to-client TypingChanged RPC.
    fn on_typing_changed(author: &str, typing: bool);
}

/// Initialize the global static RPC client and register the
/// notification handler on its endpoint. Idempotent initialization;
/// handler registration is attempted on every call and a duplicate
/// registration error is ignored. The frontend glue awaits the
/// returned Promise once, right after instantiating the module.
#[wasm_bindgen]
pub fn init_muxio_client() -> Promise {
    let _ = init_static_client();
    with_static_client_async(|client| async move {
        let _ = client
            .get_endpoint()
            .register_prebuffered(
                ChatMessageNotification::METHOD_ID,
                |request_bytes, _ctx| async move {
                    let message = ChatMessageNotification::decode_request(&request_bytes)?;
                    on_chat_message(
                        message.seq,
                        &message.author,
                        &message.text,
                        message.sent_at_ms as f64,
                        message.server_utc_offset_minutes,
                    );
                    ChatMessageNotification::encode_response(true)
                        .map_err(|err| Box::new(err) as Box<dyn std::error::Error + Send + Sync>)
                },
            )
            .await;
        let _ = client
            .get_endpoint()
            .register_prebuffered(TypingChanged::METHOD_ID, |request_bytes, _ctx| async move {
                let notice = TypingChanged::decode_request(&request_bytes)?;
                on_typing_changed(&notice.author, notice.typing);
                TypingChanged::encode_response(true)
                    .map_err(|err| Box::new(err) as Box<dyn std::error::Error + Send + Sync>)
            })
            .await;
        Ok(JsValue::NULL)
    })
}

/// Send a chat message via the Rust service; resolves with the
/// server-assigned sequence number. The message is also delivered
/// to the JS `on_chat_message` callback (the server excludes the
/// sender from its notification broadcast, so the sender learns of
/// its own message here, from the response).
#[wasm_bindgen]
pub fn send_chat_message(author: &str, text: &str) -> Promise {
    let author = author.to_owned();
    let text = text.to_owned();
    with_static_client_async(move |client| async move {
        let message = SendChatMessage::call(&*client, (author, text))
            .await
            .map_err(|err| format!("{err:?}"))?;
        on_chat_message(
            message.seq,
            &message.author,
            &message.text,
            message.sent_at_ms as f64,
            message.server_utc_offset_minutes,
        );
        Ok(message.seq)
    })
}

/// Fetch recent history and deliver each message to the JS
/// `on_chat_message` callback, oldest first. Called by the glue
/// after every (re)connect.
#[wasm_bindgen]
pub fn fetch_recent_messages(limit: u32) -> Promise {
    with_static_client_async(move |client| async move {
        let messages = GetRecentMessages::call(&*client, limit)
            .await
            .map_err(|err| format!("{err:?}"))?;
        for message in &messages {
            on_chat_message(
                message.seq,
                &message.author,
                &message.text,
                message.sent_at_ms as f64,
                message.server_utc_offset_minutes,
            );
        }
        Ok(JsValue::NULL)
    })
}

/// Ask the service to generate a username for a tab that has no
/// saved author name yet; resolves with e.g. "brave-otter-7".
#[wasm_bindgen]
pub fn generate_username() -> Promise {
    with_static_client_async(move |client| async move {
        let name = GenerateUsername::call(&*client, ())
            .await
            .map_err(|err| format!("{err:?}"))?;
        Ok(JsValue::from_str(&name))
    })
}

/// Report typing state to the service, which relays it to everyone
/// else as a TypingChanged call. Fire-and-forget from the glue.
#[wasm_bindgen]
pub fn set_typing(author: &str, typing: bool) -> Promise {
    let author = author.to_owned();
    with_static_client_async(move |client| async move {
        SetTyping::call(&*client, TypingNotice { author, typing })
            .await
            .map_err(|err| format!("{err:?}"))?;
        Ok(JsValue::NULL)
    })
}
