# docker-embed

**Build a Dockerfile during `cargo build` and embed the result in
your Rust binary.**

If you already have a Dockerfile that produces a static site, a WASM
module, a program with asset files, or any other file tree, this crate
runs that build while Rust compiles and bakes the output into your
binary as static data. At runtime your program needs no Docker, no
Node, and no files from disk: the bytes are inside the executable.

Add the crate to your `Cargo.toml`:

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
    out_dir: ".test-prebuilt",
    build_args: ["VERSION={{ env:CARGO_PKG_VERSION }}"],
    inherit_env: [CARGO_PKG_VERSION],
    assert_contains: [("index.html", "<div id=\"root\">"), ("robots.txt", "User-agent")],
}

// Keys are `<dest>/…` paths inside the binary.
let index = SiteAssets::get("dist/index.html").unwrap();
# let _ = std::fs::remove_dir_all(".test-prebuilt");
# let _ = std::fs::remove_dir_all(".docker-embed");
```

Changing a file in the Docker context rebuilds Docker
automatically. Two mechanisms cooperate: the macro emits a
dependency reference to each tracked context file (the same
dep-info mechanism `include_bytes!` uses), so editing an existing
file under `container/` recompiles the crate even with no
`build.rs`; and a one-line `build.rs` in your crate root (the
directory containing `Cargo.toml`) watches the whole context
directory, so brand-new files are caught too:

```rust
fn main() {
    docker_embed::watch("container");
}
```

Either way the crate recompiles, the stored fingerprint mismatches,
Docker re-runs, and the new output is embedded. Without the
`build.rs`, a brand-new file added on its own (nothing else
changed) is missed until the next recompile for another reason,
because Cargo only watches files listed when the macro last ran;
files over 32 MiB and `node_modules/`, `target/`, `.git/`, and
staging directories are likewise only fingerprinted, not tracked,
whenever the expansion runs.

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
| `context` | (required) | Manifest-relative Docker build context directory; `"."` is the crate root |
| `out_dir` | `"container-artifacts"` | Staging directory for the exported tree and its fingerprint hash, manifest-relative |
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
   (`container-artifacts/` by default) under `<dest>/…` keys, removes the
   marker copy, and runs the optional `assert_contains` check. The
   generated accessor then embeds those staged files.

### Caching: when Docker re-runs

Before running anything, OxDock computes a fingerprint: a hash of
the generated script plus the contents of every file in your build
context. The hash is stored in `container-artifacts/.oxdock_hash`. If a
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
- **Nested package directories are excluded.** A directory under
  the context holding a `Cargo.toml` (a nested crate) is left out
  of the fingerprint, matching cargo packaging, which excludes
  nested crates from the published package: the packaged tree
  therefore validates downstream. Editing files inside a nested
  crate does not by itself re-run the Docker build; force one
  with `OXDOCK_EMBED_FORCE_REBUILD=1` when it matters. The
  fingerprint anchors are derived from the Dockerfile's own
  COPY sources, expanded over the context tree minus entries
  your `.gitignore`/`.dockerignore` excludes and nested package
  directories, so the anchored set is the shipped input set in
  both trees.
- **Context changes are tracked two ways.** The macro emits
  dep-info references to tracked context files (edits re-run the
  expansion even with no `build.rs`), and the one-line `build.rs`
  watch above additionally catches brand-new files by watching the
  whole directory. (Size cap and exclusions as noted above.)
- **Publishing.** People building your crate from the registry may
  have no Docker daemon, and their source tree may be read-only, so
  a published crate must ship the staged `container-artifacts/` tree (with its
  `.oxdock_hash`) in its package. Downstream builds then validate
  the fingerprint and embed the staged files without running Docker.
  To ship it, build your crate first so `container-artifacts/` exists on disk,
  and force-include it via `include` patterns (the examples here do).
  Publishing
  itself never needs to build the container source: with the tree
  committed and its fingerprint current, the expansion validates the
  hash and embeds the staged files directly, and
  `cargo publish --no-verify` skips even the verification compile of
  the packaged crate, uploading the committed tree as-is. If instead
  you already have the built tree from elsewhere (say a prebuilt
  interpreter you do not want in version control), gitignore
  `container-artifacts/`, keep the `include` patterns, generate the
  tree locally once, and publish with
  `cargo publish --allow-dirty --no-verify`: the tree uploads
  uncommitted and nothing builds at publish time. The tradeoff is
  that the published version then exists only on the registry; a
  fresh clone regenerates the tree with Docker on first build.
  Committing is required for a plain `cargo publish` with default
  settings: Cargo refuses to package shipped files that are not
  committed (unless `--allow-dirty` is passed), and a fresh clone
  would not contain a gitignored `container-artifacts/` at all. Commit
  rebuilds in their own commit, separate from source changes, so
  generated blobs never bury source diffs in review. Crates that
  are never published can simply gitignore `container-artifacts/` and
  `.docker-embed/` and regenerate them locally.

## What this crate deliberately does not do

- **Run containers at runtime.** Nothing here starts containers
  after compile time. Extracting files from arbitrary prebuilt
  images (as opposed to building a Dockerfile's export stage) is
  also out of scope.
- **Provide a dev server.** Live-reload proxies and HMR forwarding
  remain your application's job (this workspace's service layer
  provides the pieces: `docker-embed-tiny-http-service`'s generic
  proxy fallback and `docker-embed-vite-dev-service`, which builds
  and runs a Vite dev server in Docker directly for debug builds).
- **Serve the files.** This crate embeds bytes and gives you
  `get`/`iter`. For the common case, this workspace also contains
  `docker-embed-tiny-http-service` (`services/embedded/tiny-http-service/`),
  a small HTTP server crate (built on axum) that serves an embedded
  tree behind a synchronous `serve(host, port, prefix)` call, with
  content types, ETag revalidation, immutable caching for hashed
  asset files, and SPA fallback (its `EmbeddedAssets` lookup trait
  is the surface `docker_embed!`-generated accessor types
  register against, via `register_assets!`). For debug
  builds of Vite apps, `docker-embed-vite-dev-service`
  (`services/dev/vite-dev-service/`) builds and runs the Vite dev
  server in Docker directly; callers proxy to it with
  tiny-http-service's proxy fallback (HMR included), so the same
  binary serves embedded assets in release and live sources in
  debug. The service crates' third-party dependencies all derive
  from the `docker-embed-extras` crate (`extras/`), a base crate
  that re-exports them behind opt-in features (`tiny-http`,
  `proxy`, `vite-dev`, `muxio-ws`, `muxio-rpc-service`,
  `muxio-wasm`, `cli`, `chrono`, `open`): `::axum`, `::tokio`,
  `::mime_guess`, and `::percent_encoding` with tiny-http;
  `::reqwest`, `::tokio_tungstenite`, and `::futures_util` with
  proxy; `::futures_executor`, `::futures_util`, and the Muxio
  crates with muxio-ws; `::oxdock` with vite-dev;
  `::muxio_rpc_service` and `::bitcode` with muxio-rpc-service
  and `::muxio_wasm_rpc_client`, `::js_sys`, `::wasm_bindgen`, and
  `::wasm_bindgen_futures` with muxio-wasm (the crates a shared
  contract and WASM client use, so a Muxio bump edits only
  `extras/Cargo.toml`); and `::clap`, `::chrono`, `::open` under
  their own features. The services depend on extras for
  those crates (so tiny-http-service's `proxy` feature is just
  `docker-embed-extras/proxy`), and consuming binaries take their
  axum/tokio/clap/etc. types from extras the same way, so no
  crate but extras declares those dependencies; the core
  `docker-embed` crate stays free of them.

## Examples in this repo

All examples are workspace members but not default members
(building them runs `docker build`; debug builds of the Vite
examples are the exception: they embed nothing and proxy to the
Vite dev server in Docker instead, with HMR), so build them by
package name:

```sh
# Vite + React app, built in Docker and served from the binary.
# Debug builds proxy to the Vite dev server in Docker (HMR);
# release builds serve the embedded app.
cargo run -p docker-embed-vite-react-example
cargo run -p docker-embed-vite-react-example --release
cargo run -p docker-embed-vite-react-example -- --port 8080

# Chat app: frontend talks Muxio RPC to the Rust service in the same
# binary. Debug builds proxy to the Vite dev server in Docker
# (live reload, /rpc stays local); release builds serve the
# embedded app.
cargo run -p docker-embed-chat-example
cargo run -p docker-embed-chat-example --release

# Minimal scratch-Dockerfile fixture
cargo run -p docker-embed-minimal-example
```

## Tests

```sh
cargo test            # unit tests + e2e fixture (skips without Docker)
```

The e2e test builds `examples/minimal/` (a `FROM scratch` Dockerfile
in its `container/` context) through the real macro, then edits a
file inside the context and asserts the fingerprint invalidates
and the new bytes are embedded.
It needs a running Docker daemon and skips cleanly without one.

## Status

0.1.0-alpha, pre-release, not yet published to crates.io. Built on
`oxdock = "0.58.0-alpha"`, whose version this crate tracks. License
is to be set before publishing (the sibling OxDock crates use
Apache-2.0).
