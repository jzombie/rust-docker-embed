# docker-embed-python-example

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

A small stdlib HTTP app (`container/app.py`) run by a CPython
interpreter embedded in the binary by
`docker-embed-python-interpreter-service`. This example embeds
only the app script; the service owns the interpreter: its
container fetches a [python-build-standalone] distribution for
the host triple at compile time, and at runtime the service
extracts the embedded tarball to a temp tree and spawns the
interpreter natively. No container runs at runtime, on macOS,
Linux, or Windows hosts alike.

[python-build-standalone]: https://github.com/astral-sh/python-build-standalone

## Run

```sh
cargo run -p docker-embed-python-example
curl http://127.0.0.1:5000/
# {"service": "embedded-python", "message": "hello from the embedded Python app"}
```

The first build needs Docker (the service's container downloads
the Python distribution from GitHub releases; this example's
container just exports `app.py`); later builds reuse the staged
`container-artifacts/` trees while their fingerprints match the
container inputs. Script arguments after `--` are forwarded to
the Python app.

## Switching Python versions

The CPython distribution is the `PYTHON_VERSION` /
`PYTHON_BUILD` build-arg pair in the `docker_embed!` invocation
in the service's `src/lib.rs` (currently 3.13.18 from build
20261215), with the triple taken from the host target via the
service's `build.rs`. Change the version pair there and
rebuild; keep it on a supported CPython from a current
python-build-standalone release.

## Layout

- `container/Dockerfile`: exports `app.py` alone.
- `src/main.rs`: embeds `app.py`, instantiates the service's
  interpreter, writes `app.py` next to it, runs it, and forwards
  the exit code.
- `crates/services/embedded/python-interpreter-service/`
  (`docker-embed-python-interpreter-service`): owns the
  interpreter — its container fetches and embeds the
  distribution, and the crate extracts and spawns it on the
  host. It contains no app code. Apps needing packages (for
  example Flask) layer a site-packages tree via `PYTHONPATH`,
  or change the service's container to pip-install into the
  embedded tree.

## License

`docker-embed-python-example` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
