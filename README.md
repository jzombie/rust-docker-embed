# Rust Docker Embed

<div align="center">
  <img src="assets/hero-animation.svg" alt="Rust, Docker, React, Vite, and Python logos, plus anything else a Dockerfile produces" width="672">
</div>

**Docker in development, one binary without Docker at runtime.**

`docker-embed` builds your assets in Docker during `cargo build`
and embeds them inside your Rust executable.
[Optional service crates](crates/services/) handle serving,
proxying, RPC, and embedded Python.

1. **Docker in development:** `cargo run` can run dev containers
   (such as Vite serving React, with HMR reloading during
   development) while you edit; `cargo build` runs
   `docker build` during macro expansion and blocks until it
   finishes.
2. **Ship a binary without Docker:** Release executables carry
   the embedded bytes directly: end users need no Docker,
   Node.js, Python, or extra files on disk. Downstream crate
   builds can skip Docker too if you ship
   `container-artifacts/` (see [Publishing](docs/publishing.md)).

<div align="center">
  <img src="assets/how-it-works.svg" alt="Architecture: your crate's Dockerfile builds in Docker during cargo build, artifacts are embedded into a single Rust executable, and optional service crates serve them at runtime with no Docker required" width="760">
</div>

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.

**Contents:**

- [Quick start: embed something in three files](#quick-start-embed-something-in-three-files)
- [Serve it over HTTP (optional)](#serve-it-over-http-optional)
- [Dev mode vs release mode](#dev-mode-vs-release-mode)
- [Examples](#examples)
- [Service crates](#service-crates)
- [Reference](#reference)
- [Cleaning up](#cleaning-up)
- [Good to know](#good-to-know)
- [Tests](#tests)
- [Contributing](#contributing)
- [License](#license)

## Quick start: embed something in three files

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
docker-embed = "0.2.1-alpha"

[build-dependencies]
docker-embed = "0.2.1-alpha"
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

# sub/data.txt: generic docker artifact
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

## Dev mode vs release mode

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

## Examples

| Folder | What it shows | Run it |
|---|---|---|
| [`examples/minimal/`](examples/minimal/README.md) | The smallest embed: two text files | `cargo run -p docker-embed-minimal-example` |
| [`examples/vite-react/`](examples/vite-react/README.md) | A React app built in Docker, served from the binary; debug builds get a live dev server with hot reload | `cargo run -p docker-embed-vite-react-example` |
| [`examples/chat/`](examples/chat/README.md) | A chat app: React frontend talking to the Rust in the same binary over RPC | `cargo run -p docker-embed-chat-example` |
| [`examples/python/`](examples/python/README.md) | A Python app whose interpreter *and* script are embedded; runs with no host Python | `cargo run -p docker-embed-python-example` |

## Service crates

Add whichever you need as a plain dependency:

| Crate | Purpose | Used by |
|---|---|---|
| [`docker-embed-tiny-http-service`](crates/services/embedded/tiny-http-service/README.md) | Serve embedded files over HTTP | the examples above, and your own binaries |
| [`docker-embed-python-interpreter-service`](crates/services/embedded/python-interpreter-service/README.md) | Extract and run an embedded Python interpreter | `examples/python` |
| [`docker-embed-muxio-ws-service`](crates/services/embedded/muxio-ws-service/README.md) | Muxio RPC over a WebSocket, with live notifications | `examples/chat` |
| [`docker-embed-vite-dev-service`](crates/services/dev/vite-dev-service/README.md) | Runs a Vite dev server in Docker for debug builds | the Vite examples |

Vite examples behave differently per profile, with no flags to
remember: **debug builds** (`cargo run`) proxy to a Vite dev
server running in Docker, so edits reload live; **release builds**
(`cargo run --release`) serve the embedded app and need neither
Docker nor Node at runtime.

## Reference

- [How rebuilding works](docs/rebuilding.md): fingerprints, when
  Docker is skipped, and the last-stage rule for your Dockerfile.
- [Options](docs/options.md): every `docker_embed!` field.
- [Publishing a crate that uses this](docs/publishing.md): ship
  the staged `container-artifacts/` tree so downstream builds
  need no Docker.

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
- Under the hood, a small build-script library (OxDock 0.62.0-alpha) runs the
  `docker build`, stages the files, and generates the accessor
  struct. You never need to read or write OxDock code to use this
  crate.

## Tests

```sh
cargo test --workspace # unit tests (e2e fixture is ignored locally; CI runs it on Linux)
```

## Contributing

Internal layout: [`crates/macros/`](crates/macros/README.md) is
the proc-macro implementation, and [`crates/extras/`](crates/extras/README.md)
pins every third-party dependency behind opt-in features. You
rarely depend on either directly.

## License

`docker-embed` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
