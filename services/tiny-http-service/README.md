# docker-embed-tiny-http-service

A tiny HTTP service for assets embedded by
[`docker-embed`](../../), powered by axum underneath: this crate
owns only the embedded-assets semantics (prefix resolution,
traversal rejection, SPA fallback, ETag/cache policy) while axum
handles HTTP transport. Extracted from the `examples/vite-react`
showcase so any embedded tree can be served without vendoring
resolution logic into every binary.

```sh
cargo add docker-embed-tiny-http-service   # once published; path dep for now
```

```rust
use docker_embed_tiny_http_service::serve;

docker_embed::docker_embed! {
    name: Assets,
    context: "container",
}
docker_embed_tiny_http_service::register_assets!(Assets);

fn main() {
    serve::<Assets>("127.0.0.1", 3000, "container/dist").unwrap();
}
```

What you get: correct `Content-Type`/`Content-Length`,
`ETag`/`If-None-Match` from each asset's OxDock SHA-256, immutable
caching for hashed `assets/` files, `no-cache` otherwise, SPA
fallback to `index.html` for extensionless paths, and traversal
rejection — all served by axum, behind a synchronous `serve` API
(it builds its own tokio runtime, so callers stay in plain
`fn main()`). Listing or otherwise inventorying the embedded
tree is your binary's own concern via the generated accessor's
`iter`/`get`.

Outgrow it? Drop down to axum directly with your own handler —
the assets still come from the same generated `Assets::get`.
