# docker-embed

**Build a Dockerfile during `cargo build` and embed the result in
your Rust binary.**

If you already have a Dockerfile that produces a static site, a WASM
module, a program with asset files, or any other file tree, this crate
runs that build while Rust compiles and bakes the output into your
binary as static data. At runtime your program needs no Docker, no
Node, and no files from disk: the bytes are inside the executable.

Add the crate to your `Cargo.toml` in both sections (the macro is
used from your code, and `watch` below is called from your build
script):

```toml
[dependencies]
docker-embed = "0.1.0-alpha"

[build-dependencies]
docker-embed = "0.1.0-alpha"
```

Then invoke the macro in your code:

```rust
use docker_embed::docker_embed;

docker_embed! {
    name: SiteAssets,
    context: "container",
    out_dir: "prebuilt",
    build_args: ["VERSION={{ env:CARGO_PKG_VERSION }}"],
    inherit_env: [CARGO_PKG_VERSION],
    assert_contains: [("index.html", "<div id=\"root\">"), ("robots.txt", "User-agent")],
}

// Keys are `<dest>/…` paths inside the binary.
let index = SiteAssets::get("dist/index.html").unwrap();
```

Cargo only rebuilds Rust code when Rust inputs change, and your
Docker context is not a Rust input, so without help Cargo would keep
using the stale embedded files after you edit frontend sources. Put
a `build.rs` file in your crate root (the directory containing
`Cargo.toml`, next to `src/`) with this one line:

```rust
fn main() {
    docker_embed::watch("container");
}
```

`watch` emits a `cargo:rerun-if-changed` directive for the context
directory, which is why `docker-embed` must also be a
build-dependency above. If your crate already has a `build.rs`, add
the `watch` call inside its `main` instead of creating a new file.
Editing anything under `container/` then re-runs your build script
and the macro expansion, which checks the stored fingerprint and
skips Docker itself if nothing relevant changed. This file is
needed only because the context lives outside your Rust sources: a
proc macro cannot emit `rerun-if-changed` directives itself (Cargo
honours those only from build scripts), and when a whole OxDock
script is inline in a `.rs` file, as in OxDock's own inline
examples, no build script is needed because editing the script
already recompiles the crate.

## What is OxDock?

OxDock is a separate Rust library for build-time scripting. A small
script DSL runs inside a proc macro while Rust compiles. The script
can run host commands (here, `docker build`), copy files into a
staging directory, and OxDock then generates a Rust accessor type
whose `get`/`iter` methods return the staged files from static
tables in your binary, each with the SHA-256 recorded when it was
staged.

`docker-embed` writes that script for you from simple parameters,
and adds safety checks (see below). You never need to read or write
OxDock code to use this crate, and nothing OxDock does runs at
program runtime: no container is started or left running.

## The Dockerfile contract

`docker build --output type=local,dest=…` exports the **target
stage's entire filesystem** to a directory on the host. Your
Dockerfile must therefore end with a stage that contains exactly the
files you want embedded (or pass `target:` naming such a stage):

```dockerfile
FROM scratch AS export
COPY --from=build /app/dist/ /
```

Anything in that stage gets embedded; nothing else does. This works
for any build that produces files: a Vite or Hugo site, a Go binary
plus assets, generated WASM, protobuf output, or a single file copy
with `FROM scratch` (see `examples/minimal/`).

## Fields

All fields are optional except `context:`. Fields may appear in any
order; duplicates and unknown fields are compile errors.

| Field | Default | Meaning |
|---|---|---|
| `name` | `Assets` | Generated embedded-assets struct |
| `context` | (required) | Manifest-relative Docker build context directory |
| `out_dir` | `"prebuilt"` | Staging directory for the exported tree and its fingerprint hash, manifest-relative |
| `dockerfile` | `"Dockerfile"` | Path relative to `context` |
| `dest` | `"dist"` | Single-segment export directory name; Docker writes `.docker-embed/<dest>/` at the crate root (outside `context`), and assets are keyed `<dest>/…` in the binary |
| `tag` | `<package>-docker-embed-<name>` | Image tag for the build (package name baked in at expansion) |
| `target` | Dockerfile's last stage | `docker build --target` |
| `platform` | host default | `docker build --platform` |
| `build_args` | `[]` | `--build-arg` values, in order; `{{ env:NAME }}` templates expand |
| `docker_args` | `[]` | Verbatim extra `docker build` argv (escape hatch: `--pull`, `--network=none`, `--secret …`) |
| `inherit_env` | `[]` | Host env vars made available to `{{ env:NAME }}` templates; deduplicated, in listed order |
| `assert_contains` | none | `(file, needle)` or list of pairs `[("a", "x"), ("b", "y")]`; fail the compile unless each `<dest>/<file>` contains its `needle` |

Paths are manifest-relative, forward-slash only, and may not contain
`..` segments. `dest` must be one segment. Validation failures are
macro compile errors pointing at the offending literal.

## How your build runs

At compile time, the generated script:

1. Checks that the `docker` CLI is on the host `PATH`, and fails the
   compile with an install hint if it is not. The Docker daemon must
   be running; `docker build` errors surface as compile errors.
2. Deletes the previous export directory, **only** when it carries
   the `.docker-embed-export` marker file written after every
   successful build. If `dest` pointed at a real source directory,
   deletion is refused instead of erasing your sources.
3. Runs `docker build --output type=local,dest=.docker-embed/<dest>`
   against your real checkout. There is no `docker run` and no
   `docker cp`.
4. Copies only the exported tree into the staging directory
   (`prebuilt/` by default) under `<dest>/…` keys, removes the
   marker copy, and runs the optional `assert_contains` check. The
   generated accessor then embeds those staged files.

### Caching: when Docker re-runs

Before running anything, OxDock computes a fingerprint: a hash of
the generated script plus the contents of every file in your build
context. The hash is stored in `prebuilt/.oxdock_hash`. If a
rebuild finds the same fingerprint and the staged files still
present, Docker is skipped entirely and the staged files are reused.
Editing any file in the context changes the fingerprint and re-runs
the Docker build. Force a rebuild at any time with:

```sh
OXDOCK_EMBED_FORCE_REBUILD=1 cargo build
```

Consequences worth knowing:

- **The export lives outside the context.** Docker writes to
  `.docker-embed/<dest>/` at the crate root, never inside your
  `context`, so the tree being fingerprinted is pure inputs.
  Gitignore `.docker-embed/` (build output, regenerated on rebuild).
- **Keep host-side clutter out of the context.** A `node_modules/`
  or `target/` directory inside `context` changes the fingerprint
  whenever it changes. Note that `.dockerignore` only trims what is
  sent to Docker; it does not exclude paths from the fingerprint.
- **The `build.rs` watch matters.** Without `docker_embed::watch(...)`,
  Cargo considers the crate unchanged after frontend-only edits and
  never re-runs the macro.
- **Publishing.** People building your crate from the registry may
  have no Docker daemon, and their source tree may be read-only, so
  a published crate must ship the staged `prebuilt/` tree (with its
  `.oxdock_hash`) in its package. Downstream builds then validate
  the fingerprint and embed the staged files without running Docker.
  To ship it, build your crate first so `prebuilt/` exists on disk,
  then either commit `prebuilt/` to version control or force-include
  it via `include` patterns in your `Cargo.toml` (the vite example
  here does the latter while gitignoring `prebuilt/` locally).
  Publishing from a fresh clone that has never built would package
  nothing for those patterns and fail verification. Crates that are
  never published can simply gitignore `prebuilt/` and
  `.docker-embed/` and regenerate them locally.

## What this crate deliberately does not do

- **Run containers at runtime.** Nothing here starts containers
  after compile time. Extracting files from arbitrary prebuilt
  images (as opposed to building a Dockerfile's export stage) is
  also out of scope.
- **Provide a dev server.** Live-reload proxies, HMR forwarding, and
  `docker compose` setups remain your application's job.
- **Serve the files.** This crate embeds bytes and gives you
  `get`/`iter`. For the common case, this workspace also contains
  `docker-embed-tiny-http-service` (`services/tiny-http-service/`),
  a small HTTP server crate (built on axum) that serves an embedded
  tree behind a synchronous `serve(host, port, prefix)` call, with
  content types, ETag revalidation, immutable caching for hashed
  asset files, and SPA fallback. The lookup trait it needs
  (`EmbeddedAssets`) lives in the shared
  `docker-embed-service-traits` crate (`services/service-traits/`)
  so other servers can reuse the same accessor types.

## Examples in this repo

Both examples are workspace members but not default members
(building either runs `docker build`), so build them by package
name:

```sh
# Vite + React app, built in Docker and served from the binary
cargo run -p docker-embed-vite-react-example
cargo run -p docker-embed-vite-react-example -- --port 8080

# Minimal scratch-Dockerfile fixture
cargo run -p docker-embed-minimal-example
```

## Tests

```sh
cargo test            # unit tests + e2e fixture (skips without Docker)
```

The e2e test builds `examples/minimal/` (a `FROM scratch` Dockerfile
under a multi-segment, hyphenated context, `assets/my-container`)
through the real macro, then edits a file inside the context and
asserts the fingerprint invalidates and the new bytes are embedded.
It needs a running Docker daemon and skips cleanly without one.

## Status

0.1.0-alpha, pre-release, not yet published to crates.io. Built on
`oxdock = "0.58.0-alpha"`, whose version this crate tracks. License
is to be set before publishing (the sibling OxDock crates use
Apache-2.0).
