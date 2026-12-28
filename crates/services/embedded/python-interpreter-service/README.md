# docker-embed-python-interpreter-service

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

An embedded Python interpreter for your Rust binary.

This crate is the runtime half: it unpacks an embedded CPython
tarball into a temp folder (deleted when the handle is dropped)
and spawns Python from it like any other program. No host Python
is needed, and no container runs at runtime.

Which Python version gets compiled into your binary is your
choice. Declare a `docker_embed!` asset in your own crate
against the `container/Dockerfile` this crate ships (your
`build.rs` materializes it via `prepare_python_container`),
with your chosen version/build as Docker build args, and hand
the asset struct type to `instantiate`. Declare a second asset alongside
the first to embed two versions in one binary.

Your app code stays yours: this crate contains no application
code at all. See [`examples/python/`](../../../../examples/python/README.md)
for a complete runnable version.

## Use it

```rust,ignore
use docker_embed::docker_embed;
use docker_embed_python_interpreter_service::PythonInterpreter;

// Your chosen Python version, baked in at compile time.
// Your build.rs calls prepare_python_container() from this
// crate to materialize container-python/Dockerfile and
// publish OXDOCK_PYTHON_TRIPLE (see the example).
docker_embed! {
    name: Py313,
    context: "container-python",
    dest: "dist",
    out_dir: "container-artifacts/python-<version>-<build>/{{ env:OXDOCK_PYTHON_TRIPLE }}",
    build_args: [
        "PYTHON_VERSION=<version>",
        "PYTHON_BUILD=<build>",
        "PYTHON_TRIPLE={{ env:OXDOCK_PYTHON_TRIPLE }}",
    ],
    inherit_env: [OXDOCK_PYTHON_TRIPLE],
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let python = PythonInterpreter::instantiate::<Py313>()?;

    // Your script and its arguments (see below).
    let script_path = python.root().join("app.py");
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Run one script to completion.
    let _output = python.run(&script_path, &args)?;
    Ok(())
}
```

`python.root()` is the temp folder holding the interpreter tree;
write your script there (the example writes its embedded
`app.py` next to the interpreter) and pass its path to
`run`/`spawn`. Arguments after `--` in your own CLI are forwarded
to the script as-is.

## Good to know

- The version pair is the `PYTHON_VERSION` / `PYTHON_BUILD`
  build args of your declaration (the example's `Py313` in
  `examples/python/src/main.rs` currently embeds
  3.13.18 from build
  20261215). Change the pair there and
  rebuild; keep it on a supported CPython from a current
  python-build-standalone release.
- Per-triple builds are staged under your crate's
  `container-artifacts/python-<version>-<build>/<triple>/`,
  so cross-compiling for Windows/macOS/Linux from one
  machine works. Keep every declaration's staging slot
  disjoint from the others (for example an `app` slot
  beside the `python-...` slot): embeds gather
  recursively, so a nested slot is swept into its parent
  declaration. Each `instantiate` call unpacks a fresh,
  isolated tree.
- Extraction takes a few seconds on first run per process (it
  unpacks ~3,600 files) and prints progress to stderr while it
  goes. That cost is paid by every run: there is no on-disk
  cache, by design.
- Shipping a crate that declares a Python asset to crates.io
  needs its staged `container-artifacts/python-<version>-<build>/<triple>`
  tree force-included like other embeds (see the main README's
  publishing section); the tarball is too large for a plain
  git commit workflow.

## License

`docker-embed-python-interpreter-service` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
