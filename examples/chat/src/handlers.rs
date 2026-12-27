use std::sync::Arc;

use docker_embed_chat_example_service_definition::{
    ChatMessageNotification, GenerateUsername, GetRecentMessages, RpcMethodPrebuffered,
    SendChatMessage, SetTyping, TypingChanged,
};
use docker_embed_extras::axum::{extract::WebSocketUpgrade, response::IntoResponse};
use docker_embed_extras::muxio_rpc_service_endpoint::RpcServiceEndpoint;
use docker_embed_muxio_ws_service::{MuxioWsService, SelfHandle};

use crate::{state, usernames};

pub(crate) const RPC_PATH: &str = "/rpc";

/// Handle one Muxio RPC connection: upgrade the WebSocket, then
/// bridge it to a sync Muxio server running on a blocking thread
/// (the bridge, channel adapters, and connection registry live in
/// `docker-embed-muxio-ws-service`).
pub(crate) async fn rpc_websocket(ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(|socket| async move {
        muxio_service()
            .handle_socket(socket, register_chat_handlers)
            .await;
    })
}

/// The process-wide Muxio bridge service: one connection registry
/// shared by every `/rpc` socket, so handlers can notify all other
/// connected clients.
fn muxio_service() -> Arc<MuxioWsService> {
    static SERVICE: std::sync::OnceLock<Arc<MuxioWsService>> = std::sync::OnceLock::new();
    SERVICE
        .get_or_init(|| Arc::new(MuxioWsService::new()))
        .clone()
}

/// Register the chat handlers on one connection's endpoint. The
/// bridge service calls this before the sync server starts
/// routing; handlers keep only chat state here and delegate
/// notifications to the service.
fn register_chat_handlers(
    endpoint: &Arc<RpcServiceEndpoint<()>>,
    self_handle: &SelfHandle,
) -> Result<(), String> {
    docker_embed_muxio_ws_service::register(endpoint, SendChatMessage::METHOD_ID, {
        let self_handle = Arc::clone(self_handle);
        move |request_bytes, _ctx| {
            let self_handle = Arc::clone(&self_handle);
            async move {
                type BoxError = Box<dyn std::error::Error + Send + Sync>;
                let (author, text) = SendChatMessage::decode_request(&request_bytes)
                    .map_err(|err| -> BoxError { Box::new(err) })?;
                let message = state::shared().append(author, text);
                muxio_service()
                    .notify_others::<ChatMessageNotification>(
                        "chat message",
                        message.clone(),
                        &self_handle,
                    )
                    .await;
                SendChatMessage::encode_response(message)
                    .map_err(|err| -> BoxError { Box::new(err) })
            }
        }
    })
    .map_err(|err| format!("could not register Muxio handler: {err}"))?;

    docker_embed_muxio_ws_service::register(
        endpoint,
        GetRecentMessages::METHOD_ID,
        |request_bytes, _ctx| async move {
            type BoxError = Box<dyn std::error::Error + Send + Sync>;
            let limit = GetRecentMessages::decode_request(&request_bytes)
                .map_err(|err| -> BoxError { Box::new(err) })?;
            let recent = state::shared().recent(limit);
            GetRecentMessages::encode_response(recent).map_err(|err| -> BoxError { Box::new(err) })
        },
    )
    .map_err(|err| format!("could not register Muxio history handler: {err}"))?;

    // Typing presence is a stateless relay: forward each notice
    // to everyone else as a TypingChanged call. Receivers expire
    // notices locally (rpc.ts), so no server-side typing state
    // can go stale when a tab closes mid-type.
    docker_embed_muxio_ws_service::register(endpoint, SetTyping::METHOD_ID, {
        let self_handle = Arc::clone(self_handle);
        move |request_bytes, _ctx| {
            let self_handle = Arc::clone(&self_handle);
            async move {
                type BoxError = Box<dyn std::error::Error + Send + Sync>;
                let notice = SetTyping::decode_request(&request_bytes)
                    .map_err(|err| -> BoxError { Box::new(err) })?;
                muxio_service()
                    .notify_others::<TypingChanged>("typing notice", notice, &self_handle)
                    .await;
                SetTyping::encode_response(true).map_err(|err| -> BoxError { Box::new(err) })
            }
        }
    })
    .map_err(|err| format!("could not register Muxio typing handler: {err}"))?;

    // Username generation service: a tab with no saved author
    // name asks for one; the per-process counter in
    // `usernames::generate_username` keeps names unique while we run.
    docker_embed_muxio_ws_service::register(
        endpoint,
        GenerateUsername::METHOD_ID,
        |request_bytes, _ctx| async move {
            type BoxError = Box<dyn std::error::Error + Send + Sync>;
            GenerateUsername::decode_request(&request_bytes)
                .map_err(|err| -> BoxError { Box::new(err) })?;
            GenerateUsername::encode_response(usernames::generate_username())
                .map_err(|err| -> BoxError { Box::new(err) })
        },
    )
    .map_err(|err| format!("could not register Muxio username handler: {err}"))?;

    Ok(())
}
