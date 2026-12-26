# Python example

A small stdlib HTTP app (`container/app.py`) run by a CPython
interpreter embedded in the binary with `docker_embed!`. The
example's container fetches a [python-build-standalone]
distribution for the host triple at compile time and repacks
it as one tarball beside the app script; at runtime the
host-side `docker-embed-python-interpreter-service` extracts
the tarball to a temp tree and spawns the interpreter
natively. No container runs at runtime, on macOS, Linux, or
Windows hosts alike.

[python-build-standalone]: https://github.com/astral-sh/python-build-standalone

## Run

```sh
cargo run -p docker-embed-python-example
curl http://127.0.0.1:5000/
# {"service": "embedded-python", "message": "hello from the embedded Python app"}
```

The first build needs Docker (it builds `container/Dockerfile`,
which downloads the Python distribution from GitHub releases);
later builds reuse the staged `container-artifacts/` tree
while its fingerprint matches the container inputs. Script
arguments after `--` are forwarded to the Python app.

## Switching Python versions

The CPython distribution is the `PYTHON_VERSION` /
`PYTHON_BUILD` build-arg pair in the `docker_embed!`
invocation in `src/main.rs` (currently 3.13.18 from build
20261215), with the triple taken from the host target via
`build.rs`. Change the version pair there and rebuild; keep
it on a supported CPython from a current
python-build-standalone release.

## Layout

- `container/Dockerfile`: fetches the standalone distribution
  for the host triple, repacks it as `python.tar.gz`, and its
  `scratch` export stage ships the tarball plus `app.py`.
- `src/main.rs`: embeds both files, instantiates the
  interpreter via the service, writes `app.py` next to it,
  runs it, and forwards the exit code.
- `services/embedded/python-interpreter-service/`
  (`docker-embed-python-interpreter-service`): host-side
  extraction and spawning of a caller-embedded install
  tarball. It contains no container and no interpreter of its
  own; apps needing packages (for example Flask) layer a
  site-packages tree via `PYTHONPATH`, or embed a fuller tree
  in the same format.
