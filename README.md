# docker-embed

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.

**Embed what Docker builds in your Cargo toolchain: build-time
Docker steps produce frontend, Python, or polyglot assets, embedded
into one Rust binary wired to embedded services. No Docker,
Node.js, or Python installs for end users.**

`docker-embed` runs a Dockerfile build during `cargo build` and
embeds the files it produces in your executable: a website, a
WASM module, a script, a folder of assets, anything your
Dockerfile produces. At runtime your program needs no Docker, no
Node, and no files on disk: the bytes are inside the binary.

The concept is simple: Docker builds your assets, and Rust
handles servicing them. [Optional service crates](crates/services/)
already cover the common jobs (serve over HTTP, run an
embedded Python interpreter, live-reload dev proxy, RPC over a
WebSocket); you add whichever you need as a plain dependency.

> [!NOTE]
> **Requirements & trade-offs:** building needs a running Docker
> daemon, and the macro runs `docker build` while rustc expands,
> so long builds block compilation.
>
> Downstream users of a published crate need no Docker if you
> ship the staged `container-artifacts/` tree (see
> [Publishing](#publishing-a-crate-that-uses-this)).
>
> At runtime, nothing needs Docker: release binaries serve
> embedded bytes natively.

## Docker in your Cargo build chain

`cargo build` drives Docker, in two modes:

- **Dev mode (`cargo run`)**: Docker *runs* your app in a
  container while you develop. The
  [Vite example](examples/vite-react/README.md) is the model:
  `docker run` serves the Vite dev server with HMR, so edits
  reload live in your browser.
- **Release mode (`cargo build --release`)**: Docker *builds*
  your assets at compile time and embeds them into the binary,
  producing a single self-contained executable. Publish that
  binary as-is: no Docker, no Node, and no asset files to ship
  alongside it.

## Embed something in three files

Your crate needs a container folder holding the Dockerfile and
everything it builds from:

```dockerfile
FROM scratch
COPY index.html /index.html
COPY robots.txt /robots.txt
```

(This workspace's `readme/embedded-app/` is exactly that.) Add the
crate to your `Cargo.toml`:

```toml
[dependencies]
docker-embed = "0.1.0-alpha"

[build-dependencies]
docker-embed = "0.1.0-alpha"
```

Then invoke the macro once in your code:

```rust
use docker_embed::docker_embed;

docker_embed! {
    name: SiteAssets,
    context: "readme/embedded-app",
    out_dir: ".test-prebuilt",
    build_args: ["VERSION={{ env:CARGO_PKG_VERSION }}"],
    inherit_env: [CARGO_PKG_VERSION],
    assert_contains: [("index.html", "<div id=\"root\">"), ("robots.txt", "User-agent")],
}

// Keys are `<dest>/…` paths inside the binary.
let index = SiteAssets::get("dist/index.html").unwrap();
```

Finally, add a one-line `build.rs` so brand-new files in
the container folder are noticed too (edits to existing files are caught
even without it):

```rust
# #[allow(clippy::needless_doctest_main)]
fn main() {
    docker_embed::watch("readme/embedded-app");
}
```

That is the whole trick. `cargo build` now runs Docker, embeds
the exported files, and `SiteAssets::get("dist/index.html")`
hands you the bytes. The smallest runnable version lives in
[`examples/minimal/`](examples/minimal/README.md):

```sh
cargo run -p docker-embed-minimal-example
# embedded: dist/hello.txt
# embedded: dist/sub/data.txt
# hello.txt: hello from docker (embedded at compile time)
```

## Serve it over HTTP (optional)

Embedding gets you the bytes; serving them is three lines with
the companion crate [`docker-embed-tiny-http-service`](crates/services/embedded/tiny-http-service/README.md):

```rust,ignore
docker_embed::docker_embed! { name: Assets, context: "embedded-app" }

fn main() {
    docker_embed_tiny_http_service::serve::<Assets>("127.0.0.1", 3000, "dist").unwrap();
}
```

You get correct content types, cache headers, and single-page-app
fallback for free. See [its README](crates/services/embedded/tiny-http-service/README.md) for details.

## How rebuilding works

- **First build** (or after deleting `container-artifacts/`):
  Docker runs. This is the only time Docker is required.
- **Later builds**: if nothing in `embedded-app/` changed, Docker is
  skipped and the already-built files are embedded as-is.
- **Edit a file in `embedded-app/`** and rebuild: Docker runs again
  and the new output is embedded. No manual steps.
- Force a rebuild any time with
  `OXDOCK_EMBED_FORCE_REBUILD=1 cargo build`.

One rule for your Dockerfile: `docker-embed` embeds the **last
stage's whole filesystem** (it builds with
`docker build --output type=local`). So end with a stage holding
exactly the files you want, usually a `scratch` export stage:

```dockerfile
FROM scratch AS export
COPY --from=build /app/dist/ /
```

Anything in that stage ends up in your binary; nothing else does.

## Options

All fields are optional except `context:`. Unknown or duplicated
fields are compile errors.

| Field | Default | Meaning |
|---|---|---|
| `name` | `Assets` | Name of the generated embedded-assets struct |
| `context` | (required) | Folder holding your Dockerfile; `"."` is the crate root |
| `out_dir` | `"container-artifacts"` | Where built files are staged on disk between builds |
| `dockerfile` | `"Dockerfile"` | Dockerfile path, relative to `context` |
| `dest` | `"dist"` | Asset keys start with `<dest>/…`, e.g. `dist/index.html` |
| `tag` | auto | Image tag for the build |
| `target` | last stage | Build a named stage instead |
| `platform` | host default | `--platform` value |
| `build_args` | `[]` | `--build-arg` values; `{{ env:NAME }}` templates expand |
| `docker_args` | `[]` | Extra verbatim `docker build` arguments |
| `inherit_env` | `[]` | Host env vars available to `{{ env:NAME }}` templates |
| `assert_contains` | none | Fail the compile unless a file contains the given text |

## Examples and helper crates

| Folder | What it shows | Run it |
|---|---|---|
| [`examples/minimal/`](examples/minimal/README.md) | The smallest embed: two text files | `cargo run -p docker-embed-minimal-example` |
| [`examples/vite-react/`](examples/vite-react/README.md) | A React app built in Docker, served from the binary; debug builds get a live dev server with hot reload | `cargo run -p docker-embed-vite-react-example` |
| [`examples/chat/`](examples/chat/README.md) | A chat app: React frontend talking to the Rust in the same binary over RPC | `cargo run -p docker-embed-chat-example` |
| [`examples/python/`](examples/python/README.md) | A Python app whose interpreter *and* script are embedded; runs with no host Python | `cargo run -p docker-embed-python-example` |
| [`crates/services/embedded/tiny-http-service/`](crates/services/embedded/tiny-http-service/README.md) | Serve embedded files over HTTP | crate, used by the examples above |
| [`crates/services/embedded/python-interpreter-service/`](crates/services/embedded/python-interpreter-service/README.md) | Extract and run an embedded Python interpreter | crate, used by `examples/python` |
| [`crates/services/embedded/muxio-ws-service/`](crates/services/embedded/muxio-ws-service/README.md) | Muxio RPC over a WebSocket, with live notifications | crate, used by `examples/chat` |
| [`crates/services/dev/vite-dev-service/`](crates/services/dev/vite-dev-service/README.md) | Runs a Vite dev server in Docker for debug builds | crate, used by the Vite examples |
| [`crates/extras/`](crates/extras/README.md) | Where all third-party dependencies are pinned, behind opt-in features | crate, mostly internal |
| [`crates/macros/`](crates/macros/README.md) | The proc-macro implementation | crate, internal |

Vite examples behave differently per profile, with no flags to
remember: **debug builds** (`cargo run`) proxy to a Vite dev
server running in Docker, so edits reload live; **release builds**
(`cargo run --release`) serve the embedded app and need neither
Docker nor Node at runtime.

## Publishing a crate that uses this

People building your crate downstream may have no Docker, so a
published crate ships the staged `container-artifacts/` tree and
downstream builds embed it without running Docker. Build once
locally so the tree exists, force-include it with `include`
patterns in your `Cargo.toml`, then publish. Two supported flows:

- **Committed tree**: commit `container-artifacts/` and publish
  normally (add `--no-verify` to skip the rebuild check).
- **Uncommitted tree**: gitignore `container-artifacts/`, keep the
  `include` patterns, and publish with
  `cargo publish --allow-dirty --no-verify`. Nothing builds at
  publish time; a fresh clone regenerates the tree with Docker on
  first build.

> [!NOTE]
> Only if `container-artifacts/` is shipped (force-included
> above) does the downloaded package build on another machine
> without Docker, and then only as long as the container inputs
> are unchanged: the fingerprint matches the shipped staged
> tree. Changing those inputs breaks the match, and Docker runs
> again.

Crates that are never published can simply gitignore both
`container-artifacts/` and `.docker-embed/` and regenerate them
locally.

## Cleaning up

Builds leave regenerable trees per crate on disk: the scratch
export (`.docker-embed/`), the staging tree
(`container-artifacts/`), and cargo's `target/` build output.
The `docker-embed` binary removes them all (the `cli` feature,
on by default, builds it):

```sh
docker-embed clean              # search the current directory tree
docker-embed clean examples services
docker-embed clean --dry-run    # report only, remove nothing
docker-embed clean --images     # also remove build images
```

Details:

- The search is recursive from each given path (default `.`);
  `.git/` subtrees are pruned, and symlinks are never followed.
  Removing `target/` is the same sweep `cargo clean` does,
  applied per crate instead of per workspace.
- `--images` removes images whose repository contains
  `-docker-embed-` (the default `tag` shape). Custom tags are
  left alone; remove those with `docker rmi`.
- Without the binary, the same sweep runs from Rust as
  `docker_embed::clean::clean(&options)`.

## Good to know

- Nothing here runs containers at runtime: embedding happens
  entirely at compile time, and no container is left running.
- Keep clutter out of `embedded-app/`: a host-side `node_modules/`
  or `target/` folder there counts as changed input and re-runs
  Docker. Generated/export folders live outside the context
  (`.docker-embed/`) for this reason; gitignore them.
- Under the hood, a small build-script library (OxDock 0.60.0-alpha) runs the
  `docker build`, stages the files, and generates the accessor
  struct. You never need to read or write OxDock code to use this
  crate.

## Tests

```sh
cargo test            # unit tests + e2e fixture (skips without Docker)
```

## License

`docker-embed` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
