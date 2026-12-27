# docker-embed-chat-wasm-client

> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

The browser-side half of the [chat example](../../README.md),
written in Rust and compiled to WebAssembly inside Docker: it
makes the RPC calls defined by
[chat-service-definition](../../chat-service-definition/README.md)
from the React frontend.

JavaScript owns the WebSocket; a small glue file
(`container/frontend/src/rpc.ts`) pumps bytes between the socket
and this module. Outgoing calls (send a message, fetch history)
are surfaced to TypeScript as Promises; incoming server
notifications (someone else's new message) are forwarded to a
JavaScript callback the glue provides.

This crate is never published on its own (`publish = false`): it
lives inside the Docker build context and is compiled by the
container from these local sources on the way to the embedded
frontend. See the [chat README](../../README.md) for the whole
picture.

## License

`docker-embed-chat-wasm-client` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
