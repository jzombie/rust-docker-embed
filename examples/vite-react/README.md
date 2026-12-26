# vite-react example

<p align="center">
  <img src="assets/react-logo.svg" width="120" height="120" alt="Animated React logo" />
</p>

A barebones Create React App-style React app in TypeScript, built
with Vite inside Docker at `cargo build` time (`npm run build` runs
`tsc --noEmit` first), embedded into a Rust binary by
`docker-embed`, and served in that same binary by the
`docker-embed-tiny-http-service` crate (axum underneath).

```sh
cargo run -p docker-embed-vite-react-example            # debug: Vite dev server in Docker, HMR on 127.0.0.1:3000
cargo run -p docker-embed-vite-react-example --release  # release: embedded app on 127.0.0.1:3000
cargo run -p docker-embed-vite-react-example -- --port 8080
```

Needs a running Docker daemon to build (first build pulls
`node:22-alpine` and runs `npm ci` inside the container; subsequent
builds reuse Docker's layer cache and OxDock's fingerprint). The
release binary needs neither Docker nor Node.js at runtime; debug
builds additionally run the Vite dev server directly in a Docker
container (no host Node.js either).

Layout:

```
container/            everything container-related
├── Dockerfile        node build stage + scratch export stage
├── package.json      react + vite (plugin-react) + typescript + web-vitals
├── tsconfig.json
├── vite.config.ts
├── index.html        Vite entry page (CRA-style <head>)
├── public/           favicon, logos, manifest.json, robots.txt
└── src/
    ├── App.tsx       the CRA default page ("Learn React")
    ├── App.css       spinning-logo / dark-header styles
    ├── main.tsx      ReactDOM.createRoot entry point
    ├── index.css     base body styles
    ├── logo.svg      React logo
    ├── reportWebVitals.ts
    └── vite-env.d.ts
src/main.rs           docker_embed! (release) + clap CLI + serve(); debug builds use tiny-http-service's proxy fallback instead
../../services/embedded/tiny-http-service  the HTTP service crate (`docker-embed-tiny-http-service`, axum underneath)
../../services/dev/vite-dev-service        the debug-build Vite dev server service (`docker-embed-vite-dev-service`)
build.rs              docker_embed::watch("container")
```

Edit or add anything under `container/` and `cargo run` again: the
build script watches the directory, Cargo re-runs the expansion,
and the fingerprint re-runs the Docker build when inputs changed.

## Development mode (debug builds)

`cargo run` embeds nothing and runs no Docker build at compile
time. Instead the binary builds and runs the Vite dev server
directly in Docker via `docker-embed-vite-dev-service` (the
Dockerfile's `build` stage, live `container/` sources
bind-mounted over `/app`, an anonymous `node_modules` volume),
then serves `docker-embed-tiny-http-service`'s proxy fallback on
its own port, HMR WebSocket included. Edits under `container/`
hot-reload with no restart, no `cargo build`, and no host Node.js;
Ctrl-C stops both. `--dev-port` overrides the host port the dev
server is published on.

Release builds (`cargo run --release`) are unchanged: the
embedded production app, no Docker at runtime.
