# docker-embed-chat-example-service-definition

> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

The shared chat RPC contract for the
[chat example](../README.md): the list of methods the browser and
the Rust binary call on each other, with their request/response
types, serialized with bitcode.

Both sides depend on this one crate: the binary registers the
handlers, the WASM client in the browser makes the calls. That
way a mismatch between the two sides is a compile error here,
not a runtime surprise after deploying. Messages flow both ways:
the browser sends chat messages and asks for history, and the
server pushes new messages to every other connected browser.

This crate is an internal piece of the example (it publishes
alongside the example's other crates so the example can publish,
too). You would
write an equivalent crate of your own for a real app: same
shape, your methods. See the
[chat README](../README.md#how-the-pieces-fit-together) for how
it connects to the rest.

## License

`docker-embed-chat-example-service-definition` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
