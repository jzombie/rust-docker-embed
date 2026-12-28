use std::path::Path;

use docker_embed::endpoints::BoundEndpoints;
use docker_embed_vite_dev_service::ViteDevServer;

/// Bring the Dockerized Vite dev server up (debug builds only),
/// handing it the runner's bound endpoints (the public port
/// derives from them). It lives until the returned handle drops
/// (which removes the container); Ctrl-C goes to the whole
/// foreground process group, container included.
pub(crate) fn start_dev_server(
    endpoints: &BoundEndpoints,
) -> Result<Option<ViteDevServer>, String> {
    if !cfg!(debug_assertions) {
        return Ok(None);
    }

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut config = docker_embed_vite_dev_service::ViteDevConfig::new(
        env!("CARGO_PKG_NAME"),
        manifest_dir,
        Path::new("embedded-app/frontend"),
        endpoints,
    );
    // The contract and extras crates sit outside the Docker
    // context; the WASM stage reads the workspace root as the
    // `rust` build context, resolved relative to this manifest.
    config.build_context = Some(("rust", Path::new("../..")));
    // Generated WASM glue lives in the image at /wasm; copy it
    // into a tmpfs at src/wasm (the bind-mounted host tree has
    // no generated files, and tmpfs refreshes on every start).
    config.tmpfs = &["/app/src/wasm"];
    config.prepare = Some("cp -a /wasm/. /app/src/wasm/");
    docker_embed_vite_dev_service::start(&config).map(Some)
}
