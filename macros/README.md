# docker-embed-macros

The proc-macro implementation behind `docker_embed!`.

**You never depend on this crate directly.** The
[`docker-embed`](../README.md) facade re-exports the macro, and
that is the only supported entry point:

```rust,no_run
use docker_embed::docker_embed;

docker_embed! {
    name: Assets,
    context: "container",
}
```

What it does, in one paragraph: at compile time it reads your
Dockerfile, asks OxDock to run a small build script (`docker
build` with a local export, then copy the exported tree into the
staging folder), fingerprints the context so unchanged inputs
skip Docker, and generates the `Assets` struct whose `get`/`iter`
methods return the embedded files. See the
[main README](../README.md) for the user-facing story and the
full field list.
