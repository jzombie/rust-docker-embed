# docker-embed

**Any Dockerfile, built at compile time, embedded in your Rust binary.**

`docker-embed` extracts a proven pipeline: Docker builds the
artifact, OxDock fingerprints/stages it, the bytes ship inside
the binary, and it works for *generic* Dockerfiles, not just
one Vite/React frontend.

OxDock is still the backend. `docker_embed!` is a thin proc-macro
that validates your parameters and generates one
`oxdock_embed!` invocation (as a literal DSL script). OxDock does
all the real work at compile time: running the script, fingerprinting
the context tree, staging the snapshot to `prebuilt/`, and generating
the `get`/`iter` accessor backed by `include_bytes!`. No OxDock code
runs in the shipped binary; no container is left running.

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

Pair it with a one-line `build.rs` so Cargo notices non-Rust inputs:

```rust
fn main() {
    docker_embed::watch("container");
}
```

## The Dockerfile contract

`docker build --output type=local,dest=…` exports the **target
stage's entire filesystem**. Your Dockerfile must therefore end in a
pure export stage (or pass `target:` naming one):

```dockerfile
FROM scratch AS export
COPY --from=build /app/dist/ /
```

Anything copied into that stage is what gets embedded, and
nothing else. This works for any artifact-producing build: a Vite/Hugo
static site, a Go binary plus assets, generated WASM, protobuf
output, a single `FROM scratch` file copy (see
`examples/minimal/`).

## Fields

All fields are optional except `context:`. Fields may appear in any
order; duplicates and unknown fields are compile errors.

| Field | Default | Meaning |
|---|---|---|
| `name` | `Assets` | Generated embedded-assets struct |
| `context` | (required) | Manifest-relative Docker build context directory |
| `out_dir` | `"prebuilt"` | OxDock staging directory, manifest-relative |
| `dockerfile` | `"Dockerfile"` | Path relative to `context` |
| `dest` | `"dist"` | Single-segment export dir under `context`; Docker writes `<context>/<dest>/` on the host, assets are keyed `<dest>/…` in the binary |
| `tag` | `{{ env:CARGO_PKG_NAME }}-docker-embed-<name>` | Image tag for the build |
| `target` | Dockerfile's last stage | `docker build --target` |
| `platform` | host default | `docker build --platform` |
| `build_args` | `[]` | `--build-arg` values, in order; `{{ env:NAME }}` templates expand |
| `docker_args` | `[]` | Verbatim extra `docker build` argv (escape hatch: `--pull`, `--network=none`, `--secret …`) |
| `inherit_env` | `[CARGO_PKG_NAME]` always first | Host env vars OxDock inherits for `{{ env:NAME }}` templates; deduplicated |
| `assert_contains` | none | `(file, needle)` or list of pairs `[("a", "x"), ("b", "y")]`; fail the compile unless each `<dest>/<file>` contains its `needle` |

Paths are manifest-relative, forward-slash only, and may not contain
`..` segments. `dest` must be one segment. Validation failures are
macro compile errors pointing at the offending literal.

## How it works

The generated OxDock script:

1. Probes for `docker` on the host `PATH` (`IS_EXEC`) and fails the
   compile with an install hint when missing. The daemon must be
   running; `docker build` errors surface as compile errors.
2. Deletes the previous export directory, **only** when it carries
   the `.docker-embed-export` sentinel marker written after every
   successful build. A `dest` that points at a real source directory
   refuses to be deleted instead of `rm -rf`-ing your sources.
3. Runs `docker build --output type=local,dest=<context>/<dest>`
   against the real checkout. No `docker run`/`cp`, nothing left
   running.
4. Copies only the artifact tree into the OxDock snapshot under
   `<dest>/…` keys, strips the sentinel back out, and runs
   the optional `assert_contains` check.

### Caching and the fingerprint

OxDock fingerprints the script plus its statically discoverable
inputs. The generated `COPY` source is templated on the dest
segment (`<context>/{{ $DEST_SEGMENT }}`) so the fingerprint walker
tracks the literal `<context>/` head, so editing *anything* in the
context (Dockerfile, sources, lockfiles) re-runs the Docker build,
while an unchanged tree reuses `prebuilt/` and skips Docker
entirely. Force a rebuild any time with:

```sh
OXDOCK_EMBED_FORCE_REBUILD=1 cargo build
```

Consequences worth knowing:

- **`dest` lives inside `context`:** that's what makes the literal
  head work. Add it to your `.dockerignore` (it's a build output,
  never an input) and to `.gitignore`.
- **Host-side build clutter churns the fingerprint.** A host
  `node_modules/` or `target/` inside the context changes the tree
  hash on every build; keep those out of the context (Docker-only
  toolchains do this naturally).
- **One settling rebuild:** the fingerprint is computed *before* the
  script runs, over a tree whose `dest/` still holds the previous
  export. After the first-ever build (or any build that changes
  `dest/` contents), the next build rebuilds once more, then goes
  cache-clean. This is inherited from the example pipeline's design.
- **`build.rs` watch matters:** without `docker_embed::watch(...)`,
  Cargo calls the crate "fresh" after frontend-only edits and never
  re-expands the macro.
- **Publishing:** if you publish a crate that uses this macro,
  downstream builds from the registry need the staged `prebuilt/`
  tree (with its `.oxdock_hash`) vendored in your package; that
  is the standard OxDock publishing story. Binary/application crates can
  simply gitignore `prebuilt/` and `dest/` and regenerate locally.

## Deliberate non-goals

- **Runtime container management:** nothing here runs containers at
  runtime. Extracting files from arbitrary *prebuilt images* (as
  opposed to building a Dockerfile's export stage) is also out of
  scope for now; the export-stage contract is the v1 surface.
- **Dev servers / compose:** live-reload proxies, HMR forwarding,
  and `docker compose` lifecycles stay application territory.
- **Serving:** `docker-embed` embeds bytes and hands you
  `get`/`iter` (each asset carries its OxDock SHA-256 metadata).
  For the common case, the extracted `docker-embed-tiny-http-service`
  crate in this workspace (`services/tiny-http-service/`) provides
  a tiny HTTP service over that accessor, powered by axum
  underneath (content types, ETag revalidation, immutable
  hashed-asset caching, SPA fallback), behind a synchronous
  `serve` API. The accessor trait itself (`EmbeddedAssets`) lives
  in the shared `docker-embed-service-traits` crate
  (`services/service-traits/`) so other services can reuse it.
  Anything beyond that remains your server's job.

## Examples

Both examples are workspace members but **not** default members
(building either runs `docker build`), so run them by package name:

```sh
# Barebones Vite + React app, served by docker-embed-tiny-http-service
# in the binary (the "show it working" demo):
cargo run -p docker-embed-vite-react-example
cargo run -p docker-embed-vite-react-example -- --port 8080

# Minimal scratch-Dockerfile fixture (also the e2e test fixture):
cargo run -p docker-embed-minimal-example
```

## Tests

```sh
cargo test            # unit tests + e2e fixture (skips without Docker)
```

The e2e test builds `examples/minimal/` (a `FROM scratch`
Dockerfile under a multi-segment, hyphenated context,
`assets/my-container`) through the real macro, then edits a file
inside the context and asserts the fingerprint invalidates and the
new bytes are embedded. It needs a running Docker daemon and skips
cleanly without one; the first run also compiles the OxDock macro
stack.

## Status

0.1.0-alpha, pre-release. All workspace crates inherit this version
from `[workspace.package]` in the root `Cargo.toml`; bump it there
only. Dependencies likewise live once in `[workspace.dependencies]`.
The crate pins `oxdock = "0.58.0-alpha"` (macros-only) and bumps in
lockstep with it. License is
TBD before any publish (sibling OxDock crates use Apache-2.0).
Not yet committed anywhere; left open for review.
