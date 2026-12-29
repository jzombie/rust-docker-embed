# docker-embed-shared

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

The shared names every docker-embed crate agrees on, defined
in one place.

You normally meet this crate indirectly, through
[`docker-embed`](../../), `docker-embed-macros`, or a service
crate. Depend on it directly only when your own macro or
build script needs the same names.

## What you get

- `SCRATCH_DIR` (`.docker-embed`): where `docker build`
  exports each crate's stage, outside the Docker context.
- `DEFAULT_OUT_DIR` (`container-artifacts`): the staging
  directory the exported tree lands in, and the
  `docker_embed!` default for `out_dir:`.
- `MARKER_FILE`: sentinel written into a scratch export
  after a successful build, stripped before embedding.
- `IMAGE_TAG_MARKER`: substring every default image tag
  carries.
- `scratch_dir_for_out_dir`: the scratch slot for a staging
  directory with a nested tail, so per-triple payloads never
  share one slot.
- The `endpoints` module: runner endpoint mapping
  (Docker-style `-p`/`--listen` parsing, std-only socket
  binding, forwarding to spawned children). The facade and
  the service crates share it so none of them pull a
  networking stack just to assign ports.

## Why a separate crate

A proc-macro crate cannot export constants to its callers,
and the facade crate cannot be a dependency of the macro
crate. The definitions both sides need therefore live here,
and docs, templates, and `docker_embed!` invocations spell
the same values out.

## License

`docker-embed-shared` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
