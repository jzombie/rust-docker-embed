# vite-react example

A barebones Vite + React app (plain JavaScript, no TypeScript) built
inside Docker at `cargo build` time, embedded into a Rust binary by
`docker-embed`, and served by a tiny std-only web server in that
same binary.

```sh
cargo run -p docker-embed-vite-react-example            # serves on 127.0.0.1:3000
cargo run -p docker-embed-vite-react-example -- --port 8080
cargo run -p docker-embed-vite-react-example -- --list  # list embedded files, no server
```

Needs a running Docker daemon for the build only (first build pulls
`node:22-alpine` and runs `npm ci` inside the container; subsequent
builds reuse Docker's layer cache and OxDock's fingerprint). The
resulting binary needs neither Docker nor Node.js at runtime.

Layout:

```
container/            everything container-related
├── Dockerfile        node build stage + scratch export stage
├── package.json      react + vite (plugin-react)
├── vite.config.js
├── index.html
└── src/main.jsx      the whole app: a counter button
src/main.rs           docker_embed! invocation + clap CLI + serve() call
../../services/tiny-http-service  the tiny std-only server crate (`docker-embed-tiny-http-service`), extracted for reuse
build.rs              docker_embed::watch("container")
```

Edit anything under `container/` and `cargo run` again: the
`build.rs` watch re-runs the expansion and OxDock's fingerprint
re-runs the Docker build. For day-to-day frontend work you'd run
Vite's own dev server in Docker instead — see `--dev` mode in
`rust-docker-inject-example` — but for a barebones proof that any
Dockerfile's export stage can ship inside a Rust binary, this is
the whole story.
