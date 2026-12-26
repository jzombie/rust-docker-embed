fn main() {
    // Cargo only re-runs rustc when a tracked input changes, and the
    // Docker context is not a rustc input. Watching it makes any edit
    // inside the context re-run this build script and, with it, the
    // crate compilation — at which point OxDock's fingerprint decides
    // whether Docker itself needs to re-run.
    docker_embed::watch("assets/my-container");
}
