fn main() {
    docker_embed::watch("container");
    // The embedded interpreter must match the host triple this
    // crate is compiled for, so the docker_embed! invocation in
    // src/main.rs can pass it to the container build as
    // PYTHON_TRIPLE (python-build-standalone asset naming uses
    // the same triples for the supported targets).
    let target = std::env::var("TARGET").expect("TARGET is set by cargo for build scripts");
    match target.as_str() {
        "x86_64-apple-darwin"
        | "aarch64-apple-darwin"
        | "x86_64-unknown-linux-gnu"
        | "aarch64-unknown-linux-gnu"
        | "x86_64-unknown-linux-musl"
        | "aarch64-unknown-linux-musl"
        | "x86_64-pc-windows-msvc"
        | "aarch64-pc-windows-msvc" => {
            println!("cargo:rustc-env=OXDOCK_PYTHON_TRIPLE={target}");
        }
        other => panic!(
            "docker-embed-python-example embeds python-build-standalone distributions \
             and supports x86_64/aarch64 on macOS, Linux (gnu/musl), and Windows \
             MSVC only; got target triple {other}"
        ),
    }
}
