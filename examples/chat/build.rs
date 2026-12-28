fn main() {
    // Watch the whole Docker context directory so edits and
    // brand-new files alike re-run rustc (and thus the
    // docker_embed! expansion, which fingerprint-checks via OxDock).
    docker_embed::watch("embedded-app");
}
