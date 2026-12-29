# docker-embed-python-interpreter-service-macros

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

The `embed_python!` proc macro: it declares an embedded
CPython asset over `docker_embed!`.

You normally use it through the re-export in
[`docker-embed-python-interpreter-service`](../python-interpreter-service/README.md),
which is the runtime half of the pair. This crate is the
compile-time half, published separately because proc macros
ship as their own crate.

## The declaration

```rust,ignore
embed_python! {
    name: Py313,
    version: "<version>",
    build: "<build>",
    packages: ["flask==3.1.0"],
    sha256: { "x86_64-unknown-linux-gnu": "<hex>" },
}
```

- `name` (required): the asset struct to generate.
- `version` and `build` (required): the CPython version and
  the python-build-standalone build date.
- `packages` (optional): requirement strings, bundled as
  wheels at build time. Entries are strict single
  requirements (pins or single bounds); the macro rejects
  anything else at expansion time.
- `sha256` (optional): the CPython download hash, checked
  in the container before unpacking. One hex string for
  single-triple builds, or a per-triple map when
  cross-compiling.

The expansion declares against the `container-python`
context that `prepare_python_container` materializes, and
stages under
`container-artifacts/python-<name>-<version>-<build>[-<packages-digest>]/<triple>/`,
with the triple published by your `build.rs`. See the
[python example](../../../../examples/python/README.md) for
a complete declaration in a running binary.

## License

`docker-embed-python-interpreter-service-macros` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
