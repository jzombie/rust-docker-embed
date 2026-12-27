#![doc = include_str!("../README.md")]
//! Shared Muxio service contract for this example: an event-driven
//! chat room, using plain RPC in both directions (no streaming).
//!
//! Both sides of the wire depend on this crate: the native binary
//! registers the handlers, and the WASM client (running in the
//! browser) calls them. Because the method IDs, inputs, and outputs
//! come from one definition, a mismatch between client and server
//! is a compile-time error, not a runtime surprise.
//!
//! The API:
//! - [`SendChatMessage`]: client -> server, prebuffered RPC. The
//!   server stamps the message with the next sequence number, stores
//!   it in its in-memory history, notifies every *other* connected
//!   client, and returns the sequence number to the sender.
//! - [`ChatMessageNotification`]: server -> client, prebuffered
//!   RPC. This is the live-events half: when a message arrives, the
//!   server calls this method on every other connection, and the
//!   client's registered handler surfaces it to the UI. (Server-
//!   initiated calls are a first-class Muxio pattern; the sync
//!   server in the binary implements the caller interface too.)
//! - [`GetRecentMessages`]: client -> server, prebuffered RPC.
//!   On (re)connect the client fetches recent history with this, so
//!   a late joiner (or a reconnected one) sees what it missed.
//! - [`GenerateUsername`]: client -> server, prebuffered RPC. A tab
//!   with no saved author name asks the service to invent one
//!   (`brave-otter-7`); the service increments a counter per call so
//!   generated names don't repeat within a process lifetime.
//!
//! Serialization is `bitcode`: Muxio is schemaless and lets you
//! pick; the framed transport (stream IDs, chunking, correlation)
//! is Muxio's job.

use docker_embed_extras::bitcode;
use docker_embed_extras::bitcode::{Decode, Encode};
use docker_embed_extras::muxio_rpc_service::rpc_method_id;
use std::io;

// Re-exported for convenience, mirroring the upstream examples.
pub use docker_embed_extras::muxio_rpc_service::prebuffered::RpcMethodPrebuffered;

/// One chat message, as stored by the server and pushed to clients.
/// `sent_at_ms` is stamped by the server (Unix epoch milliseconds)
/// at send time, together with `server_utc_offset_minutes` (the
/// server's UTC offset at send time). Clients render the
/// *server-local* wall-clock time from those two fields, so every
/// client shows the same timestamp regardless of its own timezone.
#[derive(Encode, Decode, Clone, PartialEq, Debug)]
pub struct ChatMessage {
    pub seq: u32,
    pub author: String,
    pub text: String,
    pub sent_at_ms: i64,
    pub server_utc_offset_minutes: i32,
}

#[derive(Encode, Decode, PartialEq, Debug)]
struct SendRequestParams {
    author: String,
    text: String,
}

#[derive(Encode, Decode, PartialEq, Debug)]
struct SendResponseParams {
    message: ChatMessage,
}

/// Send a chat message; the response is the full stamped message
/// (sequence number and server timestamp included). Every *other*
/// client gets the same message immediately via a
/// [`ChatMessageNotification`] call.
pub struct SendChatMessage;

impl RpcMethodPrebuffered for SendChatMessage {
    const METHOD_ID: u64 = rpc_method_id!("hello.chat.send_message");

    type Input = (String, String);
    type Output = ChatMessage;

    fn encode_request((author, text): Self::Input) -> Result<Vec<u8>, io::Error> {
        Ok(bitcode::encode(&SendRequestParams { author, text }))
    }

    fn decode_request(request_bytes: &[u8]) -> Result<Self::Input, io::Error> {
        let params = bitcode::decode::<SendRequestParams>(request_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok((params.author, params.text))
    }

    fn encode_response(message: Self::Output) -> Result<Vec<u8>, io::Error> {
        Ok(bitcode::encode(&SendResponseParams { message }))
    }

    fn decode_response(response_bytes: &[u8]) -> Result<Self::Output, io::Error> {
        let params = bitcode::decode::<SendResponseParams>(response_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(params.message)
    }
}

/// Server -> client notification: a new chat message exists. The
/// client registers a handler for this method at startup; the
/// server calls it on every connection except the sender's.
pub struct ChatMessageNotification;

impl RpcMethodPrebuffered for ChatMessageNotification {
    const METHOD_ID: u64 = rpc_method_id!("hello.chat.message_notification");

    type Input = ChatMessage;
    type Output = bool;

    fn encode_request(message: Self::Input) -> Result<Vec<u8>, io::Error> {
        Ok(bitcode::encode(&message))
    }

    fn decode_request(request_bytes: &[u8]) -> Result<Self::Input, io::Error> {
        bitcode::decode::<ChatMessage>(request_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn encode_response(ack: Self::Output) -> Result<Vec<u8>, io::Error> {
        Ok(bitcode::encode(&NotificationResponseParams { ack }))
    }

    fn decode_response(response_bytes: &[u8]) -> Result<Self::Output, io::Error> {
        let params = bitcode::decode::<NotificationResponseParams>(response_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(params.ack)
    }
}

#[derive(Encode, Decode, PartialEq, Debug)]
struct NotificationResponseParams {
    ack: bool,
}

/// Ask the service to generate a username (e.g. `brave-otter-7`).
/// The client calls this once per tab when it has no saved author
/// name; the service is the single source of generated names.
pub struct GenerateUsername;

impl RpcMethodPrebuffered for GenerateUsername {
    const METHOD_ID: u64 = rpc_method_id!("hello.chat.generate_username");

    type Input = ();
    type Output = String;

    fn encode_request((): Self::Input) -> Result<Vec<u8>, io::Error> {
        Ok(bitcode::encode(&()))
    }

    fn decode_request(request_bytes: &[u8]) -> Result<Self::Input, io::Error> {
        bitcode::decode::<()>(request_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn encode_response(name: Self::Output) -> Result<Vec<u8>, io::Error> {
        Ok(bitcode::encode(&name))
    }

    fn decode_response(response_bytes: &[u8]) -> Result<Self::Output, io::Error> {
        bitcode::decode::<String>(response_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

/// Fetch up to `limit` most recent messages, oldest first.
pub struct GetRecentMessages;

impl RpcMethodPrebuffered for GetRecentMessages {
    const METHOD_ID: u64 = rpc_method_id!("hello.chat.get_recent_messages");

    type Input = u32;
    type Output = Vec<ChatMessage>;

    fn encode_request(limit: Self::Input) -> Result<Vec<u8>, io::Error> {
        Ok(bitcode::encode(&RecentRequestParams { limit }))
    }

    fn decode_request(request_bytes: &[u8]) -> Result<Self::Input, io::Error> {
        let params = bitcode::decode::<RecentRequestParams>(request_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(params.limit)
    }

    fn encode_response(messages: Self::Output) -> Result<Vec<u8>, io::Error> {
        Ok(bitcode::encode(&RecentResponseParams { messages }))
    }

    fn decode_response(response_bytes: &[u8]) -> Result<Self::Output, io::Error> {
        let params = bitcode::decode::<RecentResponseParams>(response_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(params.messages)
    }
}

/// Ephemeral typing presence: "author is/isn't typing right now".
/// Relayed to every other client, never stored in history.
#[derive(Encode, Decode, Clone, PartialEq, Debug)]
pub struct TypingNotice {
    pub author: String,
    pub typing: bool,
}

/// Client -> server: report typing state. The server relays it to
/// everyone else as a [`TypingChanged`] call and acks. Clients
/// re-send `typing: true` periodically while composing and let
/// receivers expire stale notices, so a closed tab can't leave a
/// stuck "typing…" behind.
pub struct SetTyping;

impl RpcMethodPrebuffered for SetTyping {
    const METHOD_ID: u64 = rpc_method_id!("hello.chat.set_typing");

    type Input = TypingNotice;
    type Output = bool;

    fn encode_request(notice: Self::Input) -> Result<Vec<u8>, io::Error> {
        Ok(bitcode::encode(&notice))
    }

    fn decode_request(request_bytes: &[u8]) -> Result<Self::Input, io::Error> {
        bitcode::decode::<TypingNotice>(request_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn encode_response(ack: Self::Output) -> Result<Vec<u8>, io::Error> {
        Ok(bitcode::encode(&NotificationResponseParams { ack }))
    }

    fn decode_response(response_bytes: &[u8]) -> Result<Self::Output, io::Error> {
        let params = bitcode::decode::<NotificationResponseParams>(response_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(params.ack)
    }
}

/// Server -> client notification: someone's typing state changed.
pub struct TypingChanged;

impl RpcMethodPrebuffered for TypingChanged {
    const METHOD_ID: u64 = rpc_method_id!("hello.chat.typing_changed");

    type Input = TypingNotice;
    type Output = bool;

    fn encode_request(notice: Self::Input) -> Result<Vec<u8>, io::Error> {
        Ok(bitcode::encode(&notice))
    }

    fn decode_request(request_bytes: &[u8]) -> Result<Self::Input, io::Error> {
        bitcode::decode::<TypingNotice>(request_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn encode_response(ack: Self::Output) -> Result<Vec<u8>, io::Error> {
        Ok(bitcode::encode(&NotificationResponseParams { ack }))
    }

    fn decode_response(response_bytes: &[u8]) -> Result<Self::Output, io::Error> {
        let params = bitcode::decode::<NotificationResponseParams>(response_bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(params.ack)
    }
}

#[derive(Encode, Decode, PartialEq, Debug)]
struct RecentRequestParams {
    limit: u32,
}

#[derive(Encode, Decode, PartialEq, Debug)]
struct RecentResponseParams {
    messages: Vec<ChatMessage>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(seq: u32) -> ChatMessage {
        ChatMessage {
            seq,
            author: "alice".to_string(),
            text: "hello rpc".to_string(),
            sent_at_ms: 1_700_000_000_000,
            server_utc_offset_minutes: -360,
        }
    }

    #[test]
    fn notification_payload_round_trips() {
        let bytes = ChatMessageNotification::encode_request(sample(41)).unwrap();
        assert_eq!(
            ChatMessageNotification::decode_request(&bytes).unwrap(),
            sample(41)
        );
        let ack = ChatMessageNotification::encode_response(true).unwrap();
        assert!(ChatMessageNotification::decode_response(&ack).unwrap());
    }

    #[test]
    fn recent_messages_round_trip() {
        let bytes = GetRecentMessages::encode_request(2).unwrap();
        assert_eq!(GetRecentMessages::decode_request(&bytes).unwrap(), 2);
        let messages = vec![sample(1), sample(2)];
        let encoded = GetRecentMessages::encode_response(messages.clone()).unwrap();
        assert_eq!(
            GetRecentMessages::decode_response(&encoded).unwrap(),
            messages
        );
    }

    #[test]
    fn typing_notice_round_trips() {
        let notice = TypingNotice {
            author: "bob".to_string(),
            typing: true,
        };
        let bytes = SetTyping::encode_request(notice.clone()).unwrap();
        assert_eq!(SetTyping::decode_request(&bytes).unwrap(), notice);
        let bytes = TypingChanged::encode_request(notice.clone()).unwrap();
        assert_eq!(TypingChanged::decode_request(&bytes).unwrap(), notice);
        let ack = TypingChanged::encode_response(true).unwrap();
        assert!(TypingChanged::decode_response(&ack).unwrap());
    }

    #[test]
    fn generated_username_round_trips() {
        let bytes = GenerateUsername::encode_request(()).unwrap();
        assert_eq!(GenerateUsername::decode_request(&bytes).unwrap(), ());
        let encoded = GenerateUsername::encode_response("brave-otter-7".to_string()).unwrap();
        assert_eq!(
            GenerateUsername::decode_response(&encoded).unwrap(),
            "brave-otter-7"
        );
    }

    #[test]
    fn method_ids_differ() {
        let ids = [
            SendChatMessage::METHOD_ID,
            ChatMessageNotification::METHOD_ID,
            GetRecentMessages::METHOD_ID,
            SetTyping::METHOD_ID,
            TypingChanged::METHOD_ID,
            GenerateUsername::METHOD_ID,
        ];
        for (i, a) in ids.iter().enumerate() {
            for b in &ids[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }
}
