# docker-embed-vite-react-example

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

A React + TypeScript app, built inside Docker and served from a
single Rust binary. No Node.js needed on your machine, in either
mode.

```sh
cargo run -p docker-embed-vite-react-example            # debug: live dev server, hot reload
cargo run -p docker-embed-vite-react-example --release  # release: embedded app
cargo run -p docker-embed-vite-react-example -- -p 8080:3000
```

Open http://127.0.0.1:3000 either way.

## The two modes

- **Debug** (`cargo run`): nothing is embedded. Your binary
  builds and starts the Vite dev server directly in a Docker
  container (your `embedded-app/` sources mounted in, so edits
  reload in the browser instantly, hot-reload included), then
  proxies to it on port 3000. Ctrl-C stops everything.
- **Release** (`cargo run --release`): Docker builds the app at
  compile time (`npm run build`, type-check first) and the
  result is embedded in the binary. At runtime it needs neither
  Docker nor Node.

First builds need Docker running and network access (base image
plus `npm ci`); later builds reuse caches, and rebuilds only
re-run when files under `embedded-app/` changed.

## Layout

```
embedded-app/        the app: Dockerfile, Vite/React sources, public/
src/main.rs       embeds the app (release) / proxies to the dev server (debug)
build.rs          watches embedded-app/ so edits trigger rebuilds
```

The serving and dev-container pieces are shared crates, so this
example stays small: [`docker-embed-tiny-http-service`](../../crates/services/embedded/tiny-http-service/README.md)
serves and proxies, [`docker-embed-vite-dev-service`](../../crates/services/dev/vite-dev-service/README.md)
runs the dev container. Port flags are the shared
`-p`/`--listen` interface (`docker_embed::endpoints`):
with none, the binary binds 127.0.0.1:3000. In debug mode
the dev container is published on a reserved internal
port behind that public port (no flag).

## License

`docker-embed-vite-react-example` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
