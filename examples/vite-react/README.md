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
cargo run -p docker-embed-vite-react-example            # serves the embedded app on 127.0.0.1:3000
cargo run -p docker-embed-vite-react-example -- --port 8080
```

Needs a running Docker daemon to build (first build pulls
`node:22-alpine` and runs `npm ci` inside the container; subsequent
builds reuse Docker's layer cache and OxDock's fingerprint). The
binary needs neither Docker nor Node.js at runtime.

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
src/main.rs           docker_embed! invocation + clap CLI + serve() call
../../services/tiny-http-service  the HTTP service crate (`docker-embed-tiny-http-service`, axum underneath)
build.rs              docker_embed::watch("container")
```

Edit or add anything under `container/` and `cargo run` again: the
build script watches the directory, Cargo re-runs the expansion,
and the fingerprint re-runs the Docker build when inputs changed.

No dev mode here, deliberately: this example only proves the
embedding. For day-to-day frontend work, run Vite's own dev
server in Docker instead.
