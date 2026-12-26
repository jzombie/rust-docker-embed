# docker-embed-tiny-http-service

A tiny std-only HTTP server for assets embedded by
[`docker-embed`](../../), extracted from the `examples/vite-react`
showcase so any embedded tree can be served without vendoring a
server into every binary.

```sh
cargo add docker-embed-tiny-http-service   # once published; path dep for now
```

```rust
use docker_embed_tiny_http_service::{ServeConfig, serve};

docker_embed::docker_embed! {
    name: Assets,
    context: "container",
}
docker_embed_tiny_http_service::impl_embedded_assets!(Assets);

fn main() {
    let config = ServeConfig {
        host: "127.0.0.1".to_string(),
        port: 3000,
        prefix: "container/dist".to_string(), // <context>/<dest>
    };
    serve::<Assets>(&config).unwrap();
}
```

What you get: one thread per connection, correct
`Content-Type`/`Content-Length`, `ETag`/`If-None-Match` from each
asset's OxDock SHA-256, immutable caching for hashed `assets/`
files, `no-cache` otherwise, SPA fallback to `index.html` for
extensionless paths, and traversal rejection. No dependencies, no
async runtime. `print_assets::<Assets>()` lists the embedded files
for a `--list` flag.

Outgrow it? Swap `serve` for axum/actix — the assets still come
from the same generated `Assets::get`.
