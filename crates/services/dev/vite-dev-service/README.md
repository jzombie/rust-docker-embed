# docker-embed-vite-dev-service

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

Live-reload development for Vite apps embedded with
`docker-embed`: in debug builds, run the Vite dev server in
Docker and proxy to it; in release builds, serve the embedded
app. The build profile alone picks the mode.

```sh
cargo run                # debug:  Vite dev server in Docker, hot reload
cargo run --release      # release: embedded app, no Docker at runtime
```

## How it works

Your binary calls `start()` in debug builds. The crate builds
your Dockerfile's `build` stage, runs `npm run dev` in a
container with your frontend folder bind-mounted over `/app`
(so edits show up immediately, no rebuild), and waits until Vite
answers. Your binary then proxies HTTP and the HMR WebSocket to
it, on its own public port, with your own routes (say `/rpc`)
handled locally. Dropping the returned handle stops the
container; no separately started Vite and no Compose file are
involved, and no host Node.js is needed in either mode.

The convention it expects is deliberately small: Dockerfile at
`<manifest_dir>/embedded-app/Dockerfile`, a `build` stage with the
app in `/app`, Vite on port 5173 inside
the container (`DEFAULT_DEV_PORT`); on the host Docker
publishes it on a reserved internal loopback port. Your
runner's bound endpoints (feature `net` on `docker-embed`)
supply the public port: the first bound endpoint is where
HMR points back, and an endpoint bound for the dev inner
(`-p 5174:5173`) is proxied straight to Vite, so users can
reach the dev server directly in debug builds.

## Use it

```rust,no_run
use docker_embed_vite_dev_service::{start, ViteDevConfig};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The runner's bound endpoints (your `-p`/`--listen`
    // flags, bound before this call). `container` is the
    // frontend dir, bind-mounted at /app.
    let endpoints = docker_embed_shared::endpoints::bind_mappings(&[
        docker_embed_shared::endpoints::EndpointMapping::parse_publish("0:web")?,
    ])?;
    let web = docker_embed_shared::endpoints::ExposedEndpoint::named(3000, "web");
    let _dev = start(&ViteDevConfig::new(
        env!("CARGO_PKG_NAME"),
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
        std::path::Path::new("embedded-app"),
        &endpoints,
        &web,
    ))?;
    Ok(())
}
```

Then serve [`docker-embed-tiny-http-service`](../../embedded/tiny-http-service/README.md)'s
proxy fallback to `127.0.0.1:_dev.dev_port()` under your own routes. The
[Vite examples](../../../../examples/vite-react/README.md) are complete
working versions; this crate owns only the container lifecycle,
all HTTP serving stays with tiny-http-service.

## License

`docker-embed-vite-dev-service` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
