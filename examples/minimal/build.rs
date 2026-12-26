fn main() {
    // Watch the whole Docker context directory so edits and
    // brand-new files alike re-run this build script and, with it,
    // the crate compilation, at which point the fingerprint decides
    // whether Docker itself needs to re-run.
    docker_embed::watch("assets/my-container");
}
