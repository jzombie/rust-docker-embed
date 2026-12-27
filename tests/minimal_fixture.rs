//! End-to-end test: build the `examples/minimal` fixture through
//! the real `docker_embed!` macro and verify the exported tree is
//! embedded, including that editing a context file invalidates
//! the OxDock fingerprint and rebuilds.
//!
//! The fixture is copied to a tempdir and run there, so the
//! in-tree example is never mutated. Only the copy's manifest
//! needs fixing (next to its rewrite below): workspace
//! inheritance and the workspace-root `[patch]` do not apply
//! outside the workspace. The cargo target dir stays the
//! fixture's own, reusing dependency builds. Skips cleanly when
//! no Docker daemon answers `docker info`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn docker_daemon_available() -> bool {
    Command::new("docker")
        .args(["info", "--format", "{{.ServerVersion}}"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn toml_path(path: &Path) -> String {
    let escaped = path
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Recursively copy `src` to `dst`; at the top level (`depth == 0`),
/// skip build outputs.
fn copy_tree(src: &Path, dst: &Path, depth: usize) {
    fs::create_dir_all(dst).expect("create staged dir");
    for entry in fs::read_dir(src).expect("read fixture dir") {
        let entry = entry.expect("fixture dir entry");
        if depth == 0
            && [
                "target",
                docker_embed::DEFAULT_OUT_DIR,
                docker_embed::SCRATCH_DIR,
            ]
            .contains(&entry.file_name().to_string_lossy().as_ref())
        {
            continue;
        }
        let target = dst.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target, depth + 1);
        } else {
            fs::copy(entry.path(), &target).expect("copy fixture file");
        }
    }
}

fn run_fixture(crate_dir: &Path, target_dir: &Path) -> String {
    let output = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--manifest-path"])
        .arg(crate_dir.join("Cargo.toml"))
        // Staged crate lives in a tempdir; reuse the fixture's
        // target dir so dependency builds are not repeated.
        .env("CARGO_TARGET_DIR", target_dir)
        .current_dir(crate_dir)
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

#[test]
fn minimal_fixture_rebuilds_when_context_file_changes() {
    if !docker_daemon_available() {
        eprintln!("skipping docker-embed e2e: no reachable Docker daemon");
        return;
    }

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture = root.join("examples/minimal");
    let temp = docker_embed_extras::tempfile::tempdir().expect("create tempdir");
    let staged = temp.path().join("fixture");
    copy_tree(&fixture, &staged, 0);

    // Standalone manifest for the copy: spell out the inherited
    // version/edition and the docker-embed path dep, add an
    // empty `[workspace]` (own root), and redeclare the root
    // manifest's oxdock patch when there is one.
    let root_manifest = fs::read_to_string(root.join("Cargo.toml")).expect("read root manifest");
    let edition = root_manifest
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("edition =")
                .map(|value| value.trim().trim_matches('"').to_string())
        })
        .expect("root manifest edition");
    let mut manifest = fs::read_to_string(staged.join("Cargo.toml"))
        .expect("read staged manifest")
        .replace(
            "version.workspace = true",
            &format!("version = \"{}\"", env!("CARGO_PKG_VERSION")),
        )
        .replace(
            "edition.workspace = true",
            &format!("edition = \"{edition}\""),
        )
        .replace(
            "docker-embed.workspace = true",
            &format!("docker-embed = {{ path = {} }}", toml_path(&root)),
        );
    manifest.push_str("\n[workspace]\n");
    if let Some(line) = root_manifest
        .lines()
        .find(|line| line.contains("oxdock") && line.contains("path"))
        && let Some(raw) = line.split('"').nth(1)
        && root.join(raw).is_dir()
    {
        manifest.push_str(&format!(
            "\n[patch.crates-io]\noxdock = {{ path = {} }}\n",
            toml_path(&root.join(raw))
        ));
    }
    fs::write(staged.join("Cargo.toml"), manifest).expect("write staged manifest");

    let target_dir = fixture.join("target");
    let first = run_fixture(&staged, &target_dir);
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

    // Edit inside the staged context: fingerprint must rebuild
    // instead of serving the stale embedded copy.
    let hello_path = staged.join("container/hello.txt");
    fs::write(&hello_path, "hello from docker ROUND TWO\n").expect("rewrite hello.txt");
    let second = run_fixture(&staged, &target_dir);
    assert!(
        second.contains("hello from docker ROUND TWO"),
        "edited context file must invalidate and re-embed:\n{second}"
    );
    // Tempdir drops here; the in-tree fixture was never written.
}
