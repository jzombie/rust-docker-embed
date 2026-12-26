# vite-react example

<p align="center">
  <img src="assets/react-logo.svg" width="120" height="120" alt="Animated React logo" />
</p>

A barebones Create React App-style React app (plain JavaScript, no
TypeScript) built with Vite inside Docker at `cargo build` time,
embedded into a Rust binary by
`docker-embed`, and served in that same binary by the
`docker-embed-tiny-http-service` crate (axum underneath).

```sh
cargo run -p docker-embed-vite-react-example            # serves on 127.0.0.1:3000
cargo run -p docker-embed-vite-react-example -- --port 8080
```

Needs a running Docker daemon for the build only (first build pulls
`node:22-alpine` and runs `npm ci` inside the container; subsequent
builds reuse Docker's layer cache and OxDock's fingerprint). The
resulting binary needs neither Docker nor Node.js at runtime.

Layout:

```
container/            everything container-related
├── Dockerfile        node build stage + scratch export stage
├── package.json      react + vite (plugin-react) + web-vitals
├── vite.config.js
├── index.html        Vite entry page (CRA-style <head>)
├── public/           favicon, logos, manifest.json, robots.txt
└── src/
    ├── App.jsx       the CRA default page ("Learn React")
    ├── App.css       spinning-logo / dark-header styles
    ├── index.jsx     ReactDOM.createRoot entry point
    ├── index.css     base body styles
    ├── logo.svg      React logo
    └── reportWebVitals.js
src/main.rs           docker_embed! invocation + clap CLI + serve() call
../../services/tiny-http-service  the HTTP service crate (`docker-embed-tiny-http-service`, axum underneath)
build.rs              docker_embed::watch("container")
```

Edit anything under `container/` and `cargo run` again: the
`build.rs` watch re-runs the expansion and OxDock's fingerprint
re-runs the Docker build. For day-to-day frontend work you'd run
Vite's own dev server in Docker instead — see `--dev` mode in
`rust-docker-inject-example` — but for a barebones proof that any
Dockerfile's export stage can ship inside a Rust binary, this is
the whole story.
