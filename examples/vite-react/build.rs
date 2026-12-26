fn main() {
    // Re-run rustc (and thus the docker_embed! expansion, which
    // fingerprint-checks via OxDock) when anything in the Docker
    // context changes.
    docker_embed::watch("container");
}
