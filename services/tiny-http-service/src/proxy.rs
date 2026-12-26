//! Reverse-proxy fallback router.
//!
//! [`proxy_router`] forwards every request it receives to an upstream
//! HTTP/WebSocket server: plain requests stream through reqwest and
//! WebSocket upgrades are relayed message-by-message. Merge it under
//! explicit routes (or use it as the whole app) for the classic
//! debug-build setup where the binary keeps its own routes (for
//! example `/rpc`) and proxies everything else to a dev server such
//! as Vite, HMR WebSocket included.

use std::sync::Arc;

use axum::{
    Router,
    extract::{FromRequestParts, State, WebSocketUpgrade, ws::WebSocket},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt};

/// Build a fallback router that proxies all traffic to
/// `http://upstream_host:upstream_port` (and `ws://` for upgrades).
pub fn proxy_router(upstream_host: &str, upstream_port: u16) -> Router {
    Router::new()
        .fallback(proxy_fallback)
        .with_state(Arc::new(ProxyState {
            upstream_host: upstream_host.to_string(),
            upstream_port,
            client: reqwest::Client::new(),
        }))
}

struct ProxyState {
    upstream_host: String,
    upstream_port: u16,
    client: reqwest::Client,
}

async fn proxy_fallback(
    State(state): State<Arc<ProxyState>>,
    req: axum::extract::Request,
) -> Response {
    let (mut parts, body) = req.into_parts();
    if is_websocket_upgrade(&parts.headers) {
        let path_and_query = parts
            .uri
            .path_and_query()
            .map(|pq| pq.as_str().to_string())
            .unwrap_or_else(|| "/".to_string());
        return match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
            Ok(ws) => {
                let upstream_host = state.upstream_host.clone();
                let upstream_port = state.upstream_port;
                ws.on_upgrade(move |socket| async move {
                    relay_websocket(socket, upstream_host, upstream_port, path_and_query).await;
                })
                .into_response()
            }
            Err(rejection) => rejection.into_response(),
        };
    }

    let path_and_query = parts
        .uri
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let url = format!(
        "http://{}:{}{path_and_query}",
        state.upstream_host, state.upstream_port
    );
    let mut builder = state.client.request(parts.method.clone(), &url);
    for (name, value) in parts.headers.iter() {
        // Hop-by-hop / framing headers are rebuilt by reqwest from the
        // actual request it sends.
        let n = name.as_str();
        if n == header::HOST.as_str()
            || n == header::CONNECTION.as_str()
            || n == header::CONTENT_LENGTH.as_str()
            || n == header::TRANSFER_ENCODING.as_str()
            || n == header::TE.as_str()
            || n == header::TRAILER.as_str()
            || n == header::UPGRADE.as_str()
            || n == "keep-alive"
            || n == "proxy-authorization"
            || n == "proxy-authenticate"
        {
            continue;
        }
        builder = builder.header(name.clone(), value.clone());
    }
    let bytes = match axum::body::to_bytes(body, 64 * 1024 * 1024).await {
        Ok(bytes) => bytes,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("request body error: {err}\n"),
            )
                .into_response();
        }
    };
    match builder.body(bytes).send().await {
        Ok(resp) => {
            let status = resp.status();
            let mut response = axum::response::Response::builder().status(status);
            for (name, value) in resp.headers().iter() {
                let n = name.as_str();
                if n == header::CONNECTION.as_str()
                    || n == header::TRANSFER_ENCODING.as_str()
                    || n == header::CONTENT_LENGTH.as_str()
                {
                    continue;
                }
                response = response.header(name.clone(), value.clone());
            }
            match response.body(axum::body::Body::from_stream(resp.bytes_stream())) {
                Ok(response) => response,
                Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{err}\n")).into_response(),
            }
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            format!(
                "upstream is not reachable at {}:{} ({err})\n",
                state.upstream_host, state.upstream_port
            ),
        )
            .into_response(),
    }
}

/// Relay an upgraded browser WebSocket to the upstream WebSocket at
/// the same path, message by message, until either side closes.
async fn relay_websocket(
    browser: WebSocket,
    upstream_host: String,
    upstream_port: u16,
    path_and_query: String,
) {
    use tokio_tungstenite::tungstenite::Message as UpMessage;

    let url = format!("ws://{upstream_host}:{upstream_port}{path_and_query}");
    let Ok((upstream, _response)) = tokio_tungstenite::connect_async(&url).await else {
        eprintln!("warning: proxy could not reach upstream WebSocket at {url}");
        return;
    };
    let (mut up_tx, mut up_rx) = upstream.split();
    let (mut down_tx, mut down_rx) = browser.split();

    let browser_to_upstream = async {
        while let Some(Ok(message)) = down_rx.next().await {
            let up = match message {
                axum::extract::ws::Message::Text(text) => UpMessage::Text(text.to_string().into()),
                axum::extract::ws::Message::Binary(bytes) => UpMessage::Binary(bytes),
                axum::extract::ws::Message::Ping(bytes) => UpMessage::Ping(bytes),
                axum::extract::ws::Message::Pong(bytes) => UpMessage::Pong(bytes),
                axum::extract::ws::Message::Close(_) => {
                    let _ = up_tx.send(UpMessage::Close(None)).await;
                    break;
                }
            };
            if up_tx.send(up).await.is_err() {
                break;
            }
        }
    };
    let upstream_to_browser = async {
        while let Some(Ok(message)) = up_rx.next().await {
            let down = match message {
                UpMessage::Text(text) => axum::extract::ws::Message::Text(text.to_string().into()),
                UpMessage::Binary(bytes) => axum::extract::ws::Message::Binary(bytes),
                UpMessage::Ping(bytes) => axum::extract::ws::Message::Ping(bytes),
                UpMessage::Pong(bytes) => axum::extract::ws::Message::Pong(bytes),
                UpMessage::Close(_) => {
                    let _ = down_tx.send(axum::extract::ws::Message::Close(None)).await;
                    break;
                }
                UpMessage::Frame(frame) => {
                    axum::extract::ws::Message::Binary(frame.into_payload().into())
                }
            };
            if down_tx.send(down).await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        _ = browser_to_upstream => {}
        _ = upstream_to_browser => {}
    }
}

fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
    let has_token = |name: &str, token: &str| {
        headers
            .get_all(name)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|v| {
                v.split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case(token))
            })
    };
    has_token(header::CONNECTION.as_str(), "upgrade")
        && has_token(header::UPGRADE.as_str(), "websocket")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_upgrade_detection() {
        let mut headers = HeaderMap::new();
        assert!(!is_websocket_upgrade(&headers));
        headers.insert(header::CONNECTION, "Upgrade".parse().unwrap());
        assert!(!is_websocket_upgrade(&headers));
        headers.insert(header::UPGRADE, "websocket".parse().unwrap());
        assert!(is_websocket_upgrade(&headers));
        headers.insert(header::CONNECTION, "keep-alive".parse().unwrap());
        assert!(!is_websocket_upgrade(&headers));
    }
}
