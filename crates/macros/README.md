# docker-embed-macros

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

The proc-macro implementation behind `docker_embed!`.

**You never depend on this crate directly.** The
[`docker-embed`](../../README.md) facade re-exports the macro, and
that is the only supported entry point:

```rust,ignore
use docker_embed::docker_embed;

docker_embed! {
    name: Assets,
    context: "embedded-app",
}
```

What it does, in one paragraph: at compile time it reads your
Dockerfile, asks OxDock to run a small build script (`docker
build` with a local export, then copy the exported tree into the
staging folder), fingerprints the context so unchanged inputs
skip Docker, and generates the `Assets` struct whose `get`/`iter`
methods return the embedded files. See the
[main README](../../README.md) for the user-facing story and the
full field list.

## License

`docker-embed-macros` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
