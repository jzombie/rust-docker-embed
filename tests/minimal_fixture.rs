//! End-to-end test: build the `examples/minimal` fixture through
//! the real `docker_embed!` macro and verify the exported tree is
//! embedded, including that editing a context file invalidates
//! the OxDock fingerprint and rebuilds.
//!
//! The fixture is copied to a tempdir and run there, so the
//! in-tree example is never mutated. Only the copy's manifest
//! needs fixing (next to its rewrite below): workspace
//! inheritance does not apply outside the workspace. The cargo
//! target dir stays the fixture's own, reusing dependency
//! builds. Requires a Linux Docker daemon answering
//! `docker info`; ignored by default so plain `cargo test`
//! succeeds on non-Linux/Dockerless machines (CI passes
//! `--include-ignored` on Linux only).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use docker_embed_extras::toml_edit::{DocumentMut, Item, Table, Value};

/// True only when a Linux Docker daemon answers `docker info`;
/// a Windows-containers daemon cannot build the Linux fixture.
fn docker_daemon_available() -> bool {
    let output = Command::new("docker")
        .args(["info", "--format", "{{.OSType}}"])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).trim() == "linux"
        }
        _ => false,
    }
}

/// Whether `item` is the boolean `true` value.
fn workspace_true(item: Option<&Item>) -> bool {
    match item {
        Some(Item::Value(value)) => value.as_bool() == Some(true),
        _ => false,
    }
}

/// Whether `item` is or contains `{ workspace = true }`, written
/// either as an inline table or with dotted keys.
fn has_workspace_ref(item: &Item) -> bool {
    match item {
        Item::Table(table) => {
            workspace_true(table.get("workspace"))
                || table.iter().any(|(_, value)| has_workspace_ref(value))
        }
        Item::ArrayOfTables(tables) => tables
            .iter()
            .any(|table| table.iter().any(|(_, value)| has_workspace_ref(value))),
        Item::Value(value) => value_has_workspace_ref(value),
        Item::None => false,
    }
}

fn value_has_workspace_ref(value: &Value) -> bool {
    match value {
        Value::InlineTable(table) => {
            table.get("workspace").and_then(Value::as_bool) == Some(true)
                || table
                    .iter()
                    .any(|(_, value)| value_has_workspace_ref(value))
        }
        Value::Array(array) => array.iter().any(value_has_workspace_ref),
        _ => false,
    }
}

/// Absolutize relative `path` patch entries against `root`.
///
/// The staged copy lives in a tempdir, so a root-relative path
/// (e.g. `../oxdock-rs/oxdock`) would point nowhere from there.
/// Entries whose target directory is absent are dropped, so a
/// checkout without the sibling falls back to the registry
/// version instead of failing to resolve.
fn absolutize_patch_paths(patch: &mut Item, root: &Path) {
    let Some(sources) = patch.as_table_mut() else {
        return;
    };
    for (_, source) in sources.iter_mut() {
        let Some(deps) = source.as_table_mut() else {
            continue;
        };
        let mut missing: Vec<String> = Vec::new();
        for (name, dep) in deps.iter_mut() {
            let raw_path = match dep {
                Item::Value(Value::InlineTable(table)) => {
                    table.get("path").and_then(Value::as_str).map(str::to_owned)
                }
                Item::Table(table) => table.get("path").and_then(Item::as_str).map(str::to_owned),
                _ => None,
            };
            let Some(raw_path) = raw_path else {
                continue;
            };
            let absolute = root.join(&raw_path);
            if !absolute.is_dir() {
                missing.push(name.to_owned());
                continue;
            }
            let absolute = absolute.to_string_lossy().into_owned();
            match dep {
                Item::Value(Value::InlineTable(table)) => {
                    table.insert("path", absolute.into());
                }
                Item::Table(table) => {
                    table.insert("path", docker_embed_extras::toml_edit::value(absolute));
                }
                _ => {}
            }
        }
        for name in missing {
            deps.remove(&name);
        }
    }
}

/// Standalone manifest text for the staged fixture copy.
///
/// - Every inherited `[package]` key is replaced by the root
///   `[workspace.package]` value (`version` from this crate).
/// - The `docker-embed` dependencies become a path dependency
///   on the workspace root.
/// - The root `[patch]` table (when present) is copied over:
///   the standalone copy is its own workspace root, and Cargo
///   ignores patches in non-root manifests, so without the
///   copy an unpublished version pinned only by the root
///   `[patch.crates-io]` (e.g. `oxdock`) cannot resolve.
///   Relative `path` entries are absolutized against the root
///   (the copy lives in a tempdir) and dropped when the target
///   directory is absent.
/// - An empty `[workspace]` table makes the copy its own root.
fn standalone_manifest(staged: &str, root_manifest: &str, root: &Path) -> String {
    let root_doc: DocumentMut = root_manifest.parse().expect("root manifest parses");
    let mut doc: DocumentMut = staged.parse().expect("staged manifest parses");

    let keys: Vec<String> = doc["package"]
        .as_table()
        .map(|package| package.iter().map(|(key, _)| key.to_string()).collect())
        .unwrap_or_default();
    for key in keys {
        let inherited = match doc["package"].get(&key) {
            Some(Item::Value(Value::InlineTable(table))) => {
                table.get("workspace").and_then(Value::as_bool) == Some(true)
            }
            Some(Item::Table(table)) => workspace_true(table.get("workspace")),
            _ => false,
        };
        if !inherited {
            continue;
        }
        let package = doc["package"].as_table_mut().expect("package table");
        if key == "version" {
            package.insert(
                &key,
                docker_embed_extras::toml_edit::value(env!("CARGO_PKG_VERSION")),
            );
        } else {
            let item = root_doc["workspace"]["package"]
                .as_table()
                .and_then(|package| package.get(&key))
                .unwrap_or_else(|| panic!("missing [workspace.package.{key}] in root Cargo.toml"))
                .clone();
            package.insert(&key, item);
        }
    }

    for section in ["dependencies", "build-dependencies", "dev-dependencies"] {
        let Some(table) = doc.get_mut(section).and_then(Item::as_table_mut) else {
            continue;
        };
        let Some(dep) = table.get_mut("docker-embed") else {
            continue;
        };
        match dep {
            Item::Value(Value::InlineTable(dep)) => {
                dep.remove("workspace");
                dep.insert("path", root.to_string_lossy().into_owned().into());
            }
            Item::Table(dep) => {
                dep.remove("workspace");
                dep.insert(
                    "path",
                    docker_embed_extras::toml_edit::value(root.to_string_lossy().into_owned()),
                );
            }
            item => {
                let mut path_dep = docker_embed_extras::toml_edit::InlineTable::new();
                path_dep.insert("path", root.to_string_lossy().into_owned().into());
                *item = Item::Value(Value::InlineTable(path_dep));
            }
        }
    }

    if let Some(patch) = root_doc.get("patch").cloned() {
        let mut patch = patch;
        absolutize_patch_paths(&mut patch, root);
        doc["patch"] = patch;
    }
    doc["workspace"] = Item::Table(Table::new());
    let manifest = doc.to_string();
    assert!(
        !doc.as_table()
            .iter()
            .any(|(_, item)| has_workspace_ref(item)),
        "unexpanded workspace inheritance in staged manifest:\n{manifest}"
    );
    manifest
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
#[ignore = "requires Linux Docker daemon"]
fn minimal_fixture_rebuilds_when_context_file_changes() {
    assert!(
        docker_daemon_available(),
        "tests require a Linux Docker daemon answering `docker info`"
    );

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture = root.join("examples/minimal");
    let temp = docker_embed_extras::tempfile::tempdir().expect("create tempdir");
    let staged = temp.path().join("fixture");
    copy_tree(&fixture, &staged, 0);

    // Standalone manifest for the copy: spell out every inherited
    // `[package]` key and the docker-embed path dep, and add an
    // empty `[workspace]` (own root).
    let root_manifest = fs::read_to_string(root.join("Cargo.toml")).expect("read root manifest");
    let staged_manifest =
        fs::read_to_string(staged.join("Cargo.toml")).expect("read staged manifest");
    let manifest = standalone_manifest(&staged_manifest, &root_manifest, &root);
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
    let hello_path = staged.join("embedded-app/hello.txt");
    fs::write(&hello_path, "hello from docker ROUND TWO\n").expect("rewrite hello.txt");
    let second = run_fixture(&staged, &target_dir);
    assert!(
        second.contains("hello from docker ROUND TWO"),
        "edited context file must invalidate and re-embed:\n{second}"
    );
    // Tempdir drops here; the in-tree fixture was never written.
}
