# docker-embed-tiny-http-service

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

Serve files embedded by [`docker-embed`](../../../../) over HTTP, in
one call.

Embed your files, register the generated type, serve it:

```rust,ignore
use docker_embed_tiny_http_service::serve;

docker_embed::docker_embed! {
    name: Assets,
    context: "container",
}
docker_embed_tiny_http_service::register_assets!(Assets);

fn main() {
    serve::<Assets>("127.0.0.1", 3000, "dist").unwrap();
}
```

That's a working static-file server for your embedded tree:
correct content types, cache headers, and single-page-app
fallback, with no async boilerplate in your `main` (this crate
runs its own tokio runtime under the hood, on top of axum).

## What you get

- Correct `Content-Type` and `Content-Length` for every file.
- `ETag`/`If-None-Match` revalidation from each file's hash, so
  browsers re-download only when content actually changed.
- Long-lived caching for hashed asset files (the kind Vite emits
  under `assets/`), `no-cache` for everything else.
- SPA fallback: unknown extensionless paths serve `index.html`.
- Path traversal is rejected; requests can't escape the embedded
  tree.

Listing what's inside the tree is your binary's own job, via the
generated accessor's `iter`/`get`.

## Advanced bits

- **Your own routes first.** `serve` is a shortcut. For custom
  endpoints (an RPC WebSocket, say), compose the router pieces
  yourself: serve your routes merged with `assets_router`, and
  explicit routes win over the asset fallback. The
  [chat example](../../../../examples/chat/README.md) shows this.
- **Dev-mode proxy.** With the `proxy` feature, `proxy_router`
  forwards everything to a dev server (HTTP and the HMR
  WebSocket included), which is how the Vite examples give you
  live reload in debug builds. See
  [`docker-embed-vite-dev-service`](../../dev/vite-dev-service/README.md).
- **Outgrow it?** Drop down to axum directly with your own
  handler; the files still come from the same generated `get`.

## License

`docker-embed-tiny-http-service` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
