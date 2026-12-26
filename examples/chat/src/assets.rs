// Release builds embed the frontend: docker_embed! runs Docker at
// compile time (context "container", default dest "dist") and
// generates SiteAssets. Debug builds skip the macro entirely (no
// Docker build at compile time) and proxy to the Vite dev server
// instead; see `crate::dev`.
#[cfg(not(debug_assertions))]
docker_embed::docker_embed! {
    name: SiteAssets,
    context: "container",
    out_dir: "container-artifacts",
    // The sibling contract crate (./chat-service-definition)
    // and the extras crate sit outside the context; supply the
    // workspace root as the additional build context the WASM
    // stage's `COPY --from=rust` reads.
    docker_args: ["--build-context", "rust=../.."],
    assert_contains: ("index.html", "<div id=\"root\">"),
}

// Register SiteAssets as the asset service's source (release only:
// debug builds have no embedded tree to serve).
#[cfg(not(debug_assertions))]
docker_embed_tiny_http_service::register_assets!(SiteAssets);

#[allow(dead_code)] // used by the release-only embedded-asset tests
pub(crate) const INDEX_KEY: &str = "dist/index.html";

#[cfg(not(debug_assertions))]
pub(crate) fn print_embedded_files() {
    let mut total = 0usize;
    for name in SiteAssets::iter() {
        let len = SiteAssets::get(&name).map(|f| f.data.len()).unwrap_or(0);
        total += len;
        println!("  {len:>9}  {name}");
    }
    println!("embedded: {total} bytes total");
}

#[cfg(debug_assertions)]
pub(crate) fn print_embedded_files() {
    println!(
        "dev (debug) build: nothing is embedded; the Vite dev server \
         in Docker is proxied instead"
    );
    println!("rebuild with --release to embed and list the production assets");
}

#[cfg(test)]
mod tests {
    #[cfg(not(debug_assertions))]
    use super::*;

    #[cfg(not(debug_assertions))]
    #[test]
    fn index_html_is_embedded() {
        let index = SiteAssets::get(INDEX_KEY).expect("dist/index.html must be embedded");
        let html = String::from_utf8_lossy(&index.data);
        assert!(
            html.contains("<div id=\"root\">"),
            "index.html should contain the React mount point"
        );
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn every_asset_referenced_by_index_is_embedded() {
        let index = SiteAssets::get(INDEX_KEY).expect("index.html must be embedded");
        let html = String::from_utf8_lossy(&index.data);
        // Vite emits src="./assets/index-<hash>.js" style references
        // (relative base, see container/frontend/vite.config.ts).
        let mut checked = 0;
        for reference in html.match_indices("./") {
            let rest = &html[reference.0 + 2..];
            let end = rest.find('"').expect("closing quote after reference");
            let referenced = &rest[..end];
            if referenced.is_empty() {
                continue;
            }
            let key = format!("dist/{referenced}");
            assert!(
                SiteAssets::get(&key).is_some(),
                "index.html references {referenced}, but {key} is not embedded"
            );
            checked += 1;
        }
        assert!(checked > 0, "expected at least one asset reference");
    }
}
