use std::path::Path;

use docker_embed_vite_dev_service::ViteDevServer;

use crate::cli::Opts;

/// Bring the Dockerized Vite dev server up (debug builds only).
/// It lives until the returned handle drops (which removes the
/// container); Ctrl-C goes to the whole foreground process group,
/// container included.
pub(crate) fn start_dev_server(opts: &Opts) -> Result<Option<ViteDevServer>, String> {
    if !cfg!(debug_assertions) {
        return Ok(None);
    }

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut config = docker_embed_vite_dev_service::ViteDevConfig::new(
        env!("CARGO_PKG_NAME"),
        manifest_dir,
        Path::new("container/frontend"),
        opts.port,
        opts.dev_port,
    );
    // The contract crate sits outside the Docker context but
    // inside this package's directory; the WASM stage reads the
    // package directory as the `rust` build context, resolved
    // relative to this manifest.
    config.build_context = Some(("rust", Path::new(".")));
    // Generated WASM glue lives in the image at /wasm; copy it
    // into a tmpfs at src/wasm (the bind-mounted host tree has
    // no generated files, and tmpfs refreshes on every start).
    config.tmpfs = &["/app/src/wasm"];
    config.prepare = Some("cp -a /wasm/. /app/src/wasm/");
    docker_embed_vite_dev_service::start(&config).map(Some)
}
