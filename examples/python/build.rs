fn main() {
    docker_embed::watch("embedded-app");
    // Materialize container-python/Dockerfile from the
    // interpreter service and publish OXDOCK_PYTHON_TRIPLE
    // for the Py313 declaration in src/main.rs.
    docker_embed_python_interpreter_service::prepare_python_container()
        .expect("prepare container-python context");
}
