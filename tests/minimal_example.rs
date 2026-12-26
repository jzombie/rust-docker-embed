//! End-to-end test: build the `examples/minimal` fixture (a generic
//! scratch Dockerfile) through the real `docker_embed!` macro and
//! verify the exported tree is embedded, including that editing a
//! file inside the multi-segment Docker context invalidates the
//! OxDock fingerprint and rebuilds.
//!
//! Skips cleanly when no Docker daemon answers `docker info`, since
//! the macro (correctly) fails compilation without one. The fixture
//! build also compiles the OxDock macro stack, so the first run can
//! take a minute; subsequent runs reuse the fixture's own `target/`
//! and OxDock's `prebuilt/` staging.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/minimal")
}

fn docker_daemon_available() -> bool {
    Command::new("docker")
        .args(["info", "--format", "{{.ServerVersion}}"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn run_fixture() -> String {
    let manifest = fixture_dir().join("Cargo.toml");
    let output = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--manifest-path"])
        .arg(&manifest)
        // The fixture is a (non-default) member of this workspace;
        // give the nested cargo its own target dir so it never waits
        // on the parent test run's build-directory lock.
        .env("CARGO_TARGET_DIR", fixture_dir().join("target"))
        .current_dir(fixture_dir())
        .output()
        .expect("spawn cargo run for minimal fixture");
    assert!(
        output.status.success(),
        "minimal fixture failed to build/run\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Restores a fixture file on drop, including panic paths, so the
/// invalidation round-trip below never leaves the example dirty.
struct RestoreOnDrop {
    path: PathBuf,
    original: Vec<u8>,
}

impl Drop for RestoreOnDrop {
    fn drop(&mut self) {
        let _ = fs::write(&self.path, &self.original);
    }
}

#[test]
fn minimal_example_embeds_and_invalidates() {
    if !docker_daemon_available() {
        eprintln!("skipping docker-embed e2e: no reachable Docker daemon");
        return;
    }

    let hello_path = fixture_dir().join("assets/my-container/hello.txt");
    let original = fs::read(&hello_path).expect("read fixture hello.txt");
    let _guard = RestoreOnDrop {
        path: hello_path.clone(),
        original: original.clone(),
    };

    let first = run_fixture();
    assert!(
        first.contains("hello from docker (embedded at compile time)"),
        "first run should embed hello.txt:\n{first}"
    );
    assert!(
        first.contains("generic docker artifact"),
        "first run should embed sub/data.txt:\n{first}"
    );
    assert!(
        first.contains("dist/hello.txt"),
        "asset keys should be <dest>/…:\n{first}"
    );

    // Edit inside the (multi-segment, hyphenated) context: the
    // build.rs directory watch (plus macro dep-info references)
    // re-run the expansion and the OxDock fingerprint must rebuild
    // the image instead of serving the stale embedded copy.
    fs::write(&hello_path, "hello from docker ROUND TWO\n").expect("rewrite hello.txt");
    let second = run_fixture();
    assert!(
        second.contains("hello from docker ROUND TWO"),
        "edited context file must invalidate and re-embed:\n{second}"
    );

    // Guard drops here and restores the original fixture content;
    // the next build (whenever it runs) will fingerprint-detect the
    // restoration and rebuild back to the original text.
}
