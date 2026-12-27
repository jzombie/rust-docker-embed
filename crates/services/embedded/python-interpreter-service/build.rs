fn main() {
    docker_embed::watch("container");
    // The embedded interpreter must match the host triple this
    // crate is compiled for, so the docker_embed! invocation in
    // src/lib.rs can pass it to the container build as
    // PYTHON_TRIPLE (python-build-standalone asset naming uses
    // the same triples for the supported targets).
    let target = std::env::var("TARGET").expect("TARGET is set by cargo for build scripts");
    // The triple exported here is the python-build-standalone
    // asset triple: mostly the target itself, except windows-gnu
    // (cross-compiled from other hosts, e.g. macOS) embeds the
    // windows-msvc distribution, which runs identically there.
    let triple = match target.as_str() {
        "x86_64-pc-windows-gnu" => "x86_64-pc-windows-msvc",
        "x86_64-apple-darwin"
        | "aarch64-apple-darwin"
        | "x86_64-unknown-linux-gnu"
        | "aarch64-unknown-linux-gnu"
        | "x86_64-unknown-linux-musl"
        | "aarch64-unknown-linux-musl"
        | "x86_64-pc-windows-msvc"
        | "aarch64-pc-windows-msvc" => target.as_str(),
        other => panic!(
            "docker-embed-python-interpreter-service embeds python-build-standalone distributions \
             and supports x86_64/aarch64 on macOS, Linux (gnu/musl), and Windows \
             (MSVC, plus x86_64 GNU cross-compiles) only; got target triple {other}"
        ),
    };
    println!("cargo:rustc-env=OXDOCK_PYTHON_TRIPLE={triple}");
}
