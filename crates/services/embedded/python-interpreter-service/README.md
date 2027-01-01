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
choice. Declare it with `embed_python!` in your own crate
(your `build.rs` materializes the canonical container file
via `prepare_python_container`), and hand the asset struct
type to `instantiate`. Declare a second asset alongside
the first to embed two versions in one binary.

Your app code stays yours: this crate contains no application
code at all. See [`examples/python/`](https://github.com/jzombie/rust-docker-embed/blob/main/examples/python/README.md)
for a complete runnable version.

## Use it

```rust,ignore
use docker_embed_python_interpreter_service::{PythonInterpreter, embed_python};

// Your chosen Python version, baked in at compile time.
// Your build.rs calls prepare_python_container() from this
// crate to materialize container-python/Dockerfile and
// publish OXDOCK_PYTHON_TRIPLE (see the example).
embed_python! {
    name: Py313,
    version: "<version>",
    build: "<build>",
    packages: ["flask==3.1.0", "requests[socks]==2.32.3"],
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
to the script as-is. When a script needs configuration, prefer
`run_with_env`/`spawn_with_env` over argv for anything sensitive:
their `env` entries land in the child process environment only,
never in the host process environment or the script's argv.

## Adding Python packages

Third-party wheels bundle at compile time through the
`packages` list of your `embed_python!` declaration: standard
requirement strings, resolved for the declaration's target
triple and unpacked into the embedded tree's site-packages.
Runtime needs no package manager, no virtualenv, and no
`PYTHONPATH` plumbing; scripts just import the packages.

```rust,ignore
use docker_embed_python_interpreter_service::embed_python;

embed_python! {
    name: Py313,
    version: "<version>",
    build: "<build>",
    packages: ["flask==3.1.0", "requests[socks]==2.32.3"],
}
```

- Resolution is binary-wheel only (`--only-binary :all:`): a
  package with no wheel for the target triple fails the build
  instead of bundling a wrong-platform artifact.
- Each declaration carries its own list and its own
  staging slot, so two embeds in one crate can ship
  different package sets.
- Entries are comma-joined for the container build arg:
  use pins or single bounds (a comma-AND specifier like
  `>=1,<2` would split on the join).
- Deep customization (system libraries, source builds) still
  uses your own container directory: check it in beside your
  crate, watch it with `docker_embed::watch` from `build.rs`,
  and publish the triple with `publish_python_triple` (see the
  crate docs).

### Leaving bundled weight out (`exclude`)

Wheels ship more than runtime needs: test suites, C++
headers, `__pycache__`, and all of it inflates the embedded
tarball. The optional `exclude` field is your explicit list
of things *not* to keep from the bundle, applied literally
in the container; nothing is inferred:

```rust,ignore
embed_python! {
    name: Py313,
    version: "<version>",
    build: "<build>",
    packages: ["mteb==2.28.22", "openai==2.54.0"],
    exclude: ["**/tests", "**/test", "**/__pycache__", "torch/include", "pip", "pip-*.dist-info"],
}
```

- Every entry is a site-packages-relative glob pattern,
  pruned in the container by the pinned OxDock binary
  (bootstrapped for every build, checksum-verified
  against the release `SHA256SUMS`, to run the whole
  setup script). One rule: patterns anchor at
  site-packages, so `pip` removes only the top-level
  package and `torch/include` only that path, while `**`
  as a whole segment matches at any depth (`**/tests`
  removes every `tests` directory or file). `*`, `?`,
  and `[...]` work as in standard globs, so metadata
  directories can be named by shape (`pip-*.dist-info`)
  instead of exact versions.
- Patterns are validated at macro-expansion time (no
  leading `/`, no `.` or `..` segments, no commas or
  whitespace, `**` only as a whole segment, balanced
  `[...]` classes) and ride one comma-joined build arg
  (`PYTHON_EXCLUDE`). No `./` sigil and no split
  directory/path lists: depth is spelled with `**` or
  left out. A pattern crossing a symlink aborts the
  build instead of deleting through it, via OxDock's
  guarded workspace.
- The staging-slot digest covers `exclude` as well as
  `packages`, so declarations differing only in
  exclusions stage in disjoint slots. Exclude entry
  order and duplicates are canonicalized away first.
- List only what nothing imports at runtime: the macro
  cannot know whether some package reads its own test data
  at runtime. This is configuration, not detection.
- Omitted entirely, `exclude` defaults to
  `["**/tests", "**/test", "**/__pycache__"]`. An
  explicit list
  replaces that default exactly: repeat the defaults if
  you want them alongside your own entries, or pass
  `exclude: []` to disable exclusions altogether.
- The macros crate also declares a test variant
  (`test_packages` / `test_exclude`): extra packages and
  a replacement exclusion list for
  `cfg(any(test, debug_assertions))` builds, so
  `cargo test` can run bundled tests while release
  binaries stay slim. See the macros crate docs.

## Good to know

- The version pair is the `version` / `build` fields of
  your declaration (the example's `Py313` in
  `examples/python/src/main.rs` currently embeds
  3.13.18 from build
  20261215). Change the pair there and
  rebuild; keep it on a supported CPython from a current
  python-build-standalone release.
- Pin the download with the optional `sha256` field: one
  64-hex-digit string for single-triple builds, or a
  per-triple map (`sha256: { "<triple>": "<hex>", ... }`)
  when cross-compiling, since every triple's archive
  hashes differently. The container verifies the
  download against its triple's entry before unpacking.
- Per-triple builds are staged under your crate's
  `container-artifacts/python-<name>-<version>-<build>[-<digest>]/<triple>/`,
  with `<name>` the lowercased asset name, so
  cross-compiling for Windows/macOS/Linux from one
  machine works and same-version declarations with different
  package sets (or different `exclude` lists) stay in
  disjoint slots. Keep
  every declaration's staging slot disjoint from the
  others (for example an `app` slot beside the
  `python-...` slot): embeds gather recursively, so a
  nested slot is swept into its parent declaration.
  Each `instantiate` call unpacks a fresh, isolated tree.
- Extraction takes a few seconds on first run per process (it
  unpacks ~3,600 files) and prints progress to stderr while it
  goes. That cost is paid by every run: there is no on-disk
  cache, by design.
- Shipping a crate that declares a Python asset to crates.io
  needs its staged tree
  (`container-artifacts/python-<name>-<version>-<build>[-<digest>]/<triple>`,
  with `<name>` the lowercased asset name) force-included
  like other embeds (see the main README's publishing
  section); the tarball is too large for a plain git commit
  workflow.

## License

`docker-embed-python-interpreter-service` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
