# docker-embed-muxio-ws-service

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

[Muxio](https://github.com/jzombie/rust-muxio) RPC over a WebSocket, for talking from a browser (or any
WebSocket client) to Rust code running in the same binary.

You bring the RPC contract and the handler functions; this crate
handles the plumbing in between: bytes over the socket become a
sync Muxio server per connection, and the server's replies
become socket messages again. It also keeps a registry of live
connections so a handler can push a notification to every
*other* connected client (the chat example broadcasts each new
message this way).

You usually reach it through
[`examples/chat/`](../../../../examples/chat/README.md), which is the
complete working version. The shape of a handler registration is:

```rust,no_run
use std::sync::Arc;

use docker_embed_extras::axum::extract::ws::WebSocket;
use docker_embed_extras::muxio_rpc_service_endpoint::RpcServiceEndpoint;
use docker_embed_muxio_ws_service::{MuxioWsService, SelfHandle};

static SERVICE: std::sync::OnceLock<Arc<MuxioWsService>> = std::sync::OnceLock::new();

// Registers your handlers on the fresh endpoint before routing
// starts. (The chat example's register_chat_handlers is the
// worked version; each handler is one `register` call giving a
// method id and an async closure over the request bytes.)
fn register_my_handlers(
    _endpoint: &Arc<RpcServiceEndpoint<()>>,
    _self_handle: &SelfHandle,
) -> Result<(), String> {
    Ok(())
}

async fn handle(socket: WebSocket) {
    // Per WebSocket connection, bridge it to a fresh sync server.
    SERVICE
        .get_or_init(|| Arc::new(MuxioWsService::new()))
        .handle_socket(socket, register_my_handlers)
        .await;
}
```

Notifications: a handler captures the `SelfHandle` it is given
and calls
`notify_others::<MyNotification>("label", message, &self_handle).await`
to reach every connected client except the sender's own.

Dependencies (axum, tokio, the Muxio crates) come from
[`docker-embed-extras`](../../../../crates/extras/README.md) behind its
`muxio-ws` feature, so services never pin them individually.

## License

`docker-embed-muxio-ws-service` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
