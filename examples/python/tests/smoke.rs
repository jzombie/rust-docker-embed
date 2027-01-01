//! Shipped-binary smoke test for the python example.
//!
//! Runs as a normal workspace test (the CI test matrix
//! picks it up with no workflow changes): spawn the built
//! binary through an OxDock DSL program on an ephemeral
//! mapped port, read its endpoint line, and assert live
//! HTTP answers from the embedded Python app. Any other
//! example binary can smoke the same way with its own
//! `tests/smoke.rs`.
//!
//! Lifecycle stays in OxDock: `oxdock_spawn!` owns the
//! spawn and its captured output, and dropping the guard
//! kills and reaps the whole run through the spawn handle
//! (the same pattern the example binary's own server
//! guard uses for the Python app it spawns).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use oxdock::{GuardedPath, SpawnedExec, oxdock_spawn};

/// Kills and reaps the spawned binary run on drop (early
/// return or panic), through the OxDock spawn handle.
struct BinaryGuard(SpawnedExec);

impl Drop for BinaryGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_binary() -> BinaryGuard {
    let root =
        GuardedPath::new_root_from_str(env!("CARGO_MANIFEST_DIR")).expect("manifest guard root");
    let script_args = vec![format!(
        "--bin={}",
        env!("CARGO_BIN_EXE_docker-embed-python-example")
    )];
    let server = oxdock_spawn!(&root, args: script_args, {
        IMPORT [STD];
        TYPE STRINGS = LIST<STRING>;
        TYPE FLAGS = MAP<bin: STRING>;
        TYPE PARSED = MAP<flags: FLAGS, positionals?: STRINGS>;
        WORKSPACE LOCAL;

        LET $parsed: PARSED = PARSE_ARGS(ARGV());
        LET $flags: FLAGS = $parsed.flags;
        RUN ["{{ $flags.bin }}", "-p", "0:web"];
    })
    .expect("spawn example binary");
    BinaryGuard(server)
}

fn mapped_port(line: &str) -> Option<u16> {
    let start = line.find("127.0.0.1:")? + "127.0.0.1:".len();
    let digits: String = line[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn wait_for_mapped_port(server: &mut SpawnedExec) -> u16 {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(code) = server.try_wait() {
            panic!(
                "example binary exited ({code}) before printing a mapped endpoint: {}",
                server.stderr_string().unwrap_or_default()
            );
        }
        let stdout = server.stdout_string().unwrap_or_default();
        for line in stdout.lines() {
            if line.contains("mapped")
                && let Some(port) = mapped_port(line)
            {
                return port;
            }
        }
        assert!(
            Instant::now() < deadline,
            "example binary never printed a mapped endpoint: {stdout}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn http_get(port: u16, path: &str) -> Option<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .ok()?;
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    Some(response)
}

#[test]
fn example_binary_serves_embedded_app_over_mapped_endpoint() {
    let mut binary = spawn_binary();
    let port = wait_for_mapped_port(&mut binary.0);

    // The mapped line prints only after the proxy starts,
    // but poll anyway: the app behind it may still be
    // answering its first requests.
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut last = String::new();
    loop {
        if let Some(body) = http_get(port, "/healthz") {
            if body.contains("\"ok\":true") {
                break;
            }
            last = body;
        }
        assert!(
            Instant::now() < deadline,
            "example app never answered /healthz with orjson output (last: {last})"
        );
        std::thread::sleep(Duration::from_millis(250));
    }

    let root = http_get(port, "/").expect("GET / reaches the embedded app");
    assert!(
        root.contains("hello from the embedded Python app"),
        "root response is not the embedded app greeting: {root}"
    );
}
