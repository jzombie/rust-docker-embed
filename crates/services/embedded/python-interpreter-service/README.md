# docker-embed-python-interpreter-service

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

An embedded Python interpreter for your Rust binary.

This crate embeds the interpreter itself: at compile time its
container downloads a standalone CPython build
([python-build-standalone](https://github.com/astral-sh/python-build-standalone))
for your platform and embeds it. At runtime, `instantiate()`
unpacks that tree into a temp folder (deleted when the handle is
dropped) and you spawn Python from it like any other program. No
host Python is needed, and no container runs at runtime.

Your app code stays yours: this crate contains no application
code at all. See [`examples/python/`](../../../../examples/python/README.md)
for a complete runnable version.

## Use it

```rust,no_run
use docker_embed_python_interpreter_service::PythonInterpreter;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Unpack the embedded interpreter (prints extraction progress).
    let python = PythonInterpreter::instantiate()?;

    // Your script and its arguments (see below).
    let script_path = python.root().join("app.py");
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Run one script to completion.
    let _output = python.run(&script_path, &args)?;

    // Or spawn a long-lived process and watch its output.
    let _child = python.spawn(&script_path, &args)?;
    Ok(())
}
```

`python.root()` is the temp folder holding the interpreter tree;
write your script there (the example writes its embedded
`app.py` next to the interpreter) and pass its path to
`run`/`spawn`. Arguments after `--` in your own CLI are forwarded
to the script as-is.

## Good to know

- The interpreter version is pinned in this crate's
  `src/lib.rs` (see the example README's "Switching Python
  versions"). Per-triple builds are staged under
  `container-artifacts/<triple>/`, so cross-compiling for
  Windows/macOS/Linux from one machine works.
- Extraction takes a few seconds on first run per process (it
  unpacks ~3,600 files) and prints progress to stderr while it
  goes. That cost is paid by every run: there is no on-disk
  cache, by design.
- Shipping this crate to crates.io needs the staged
  `container-artifacts/<triple>` trees force-included like other
  embeds (see the main README's publishing section); the
  tarball is too large for a plain git commit workflow.

## License

`docker-embed-python-interpreter-service` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
