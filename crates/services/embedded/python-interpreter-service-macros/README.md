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
[`docker-embed-python-interpreter-service`](https://docs.rs/docker-embed-python-interpreter-service),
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
    exclude: ["**/tests", "**/__pycache__", "torch/include"],
    test_packages: ["pytest==9.2.0"],
    test_exclude: ["**/__pycache__"],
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
- `exclude` (optional): explicit list of bundled things
  to leave out of the tree, applied literally in the
  container as site-packages-relative glob patterns. One
  rule for every entry: patterns anchor at site-packages,
  so `pip` is top-level only and `torch/include` that
  exact path, while `**` as a whole segment matches at
  any depth (`**/tests`). `*`, `?`, and `[...]` work as
  in standard globs, so metadata directories can be named
  by shape (`pip-*.dist-info`) instead of exact versions.
  Nothing is inferred: list only what nothing imports at
  runtime. Omitted, it defaults to
  `["**/tests", "**/test", "**/__pycache__"]`; an
  explicit list replaces that default exactly (`[]`
  disables exclusions). Exclude entry order and
  duplicates do not affect the staging slot. See the
  [service crate docs](https://docs.rs/docker-embed-python-interpreter-service).
- `test_packages` (optional): extra requirement strings
  bundled only into the test variant (see below). Same
  rules as `packages`; appended to them, never replacing.
- `test_exclude` (optional): exclusion list for the test
  variant only, replacing the release `exclude` list
  exactly (`[]` disables exclusions there). Same glob
  rules as `exclude`. Omitted, the test variant inherits
  the release exclusions.
- `sha256` (optional): the CPython download hash, checked
  in the container before unpacking. One hex string for
  single-triple builds, or a per-triple map when
  cross-compiling.

When `test_packages` is non-empty or `test_exclude` is
present, the expansion declares two variants: the test
variant for `cfg(any(test, debug_assertions))` builds
(test harnesses and debug binaries) and the release
variant for everything else. Only the active branch
expands, so only its staging slot is built; the variant
marker in the test slot digest keeps the slots distinct
even when the effective lists match. The typical use is
bundling tests directories and a test runner such as
pytest for `cargo test` while release binaries stay slim.

The expansion declares against the `container-python`
context that `prepare_python_container` materializes, and
stages under
`container-artifacts/python-<name>-<version>-<build>[-<digest>]/<triple>/`
(the digest suffix appears when `packages` is non-empty
or the effective `exclude` list is non-empty; omitted
`exclude` defaults to the `**/tests`, `**/test`, and
`**/__pycache__` globs so it counts too, while explicit
`exclude: []` with no
packages keeps the unsuffixed slot),
with the triple published by your `build.rs`. See the
[python example](https://github.com/jzombie/rust-docker-embed/blob/main/examples/python/README.md) for
a complete declaration in a running binary.

## License

`docker-embed-python-interpreter-service-macros` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
