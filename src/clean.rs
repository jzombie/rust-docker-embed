//! Remove docker-embed's regenerable on-disk trees.
//!
//! # What gets removed
//!
//! - Every directory named `.docker-embed` found under the roots:
//!   the per-build scratch export Docker writes into.
//! - Every directory named `container-artifacts` found under the
//!   roots: the default staging tree embedded from.
//! - Every directory named `target` found under the roots: cargo
//!   build output, the bulk of what a sweep reclaims.
//! - With `CleanOptions::images`: every Docker image whose
//!   repository contains `-docker-embed-`, the shape of the
//!   default `tag` (`<package>-docker-embed-<name>`); custom tags
//!   are left alone.
//!
//! # What is never touched
//!
//! - `.git/` subtrees: the walk prunes them, so VCS internals
//!   are never scanned (or mistaken for build output).
//! - Anything reachable only through a symlink: links are not
//!   followed during the walk, and a matched symlink itself is
//!   unlinked rather than emptied through.
//! - Files and directories with any other name.

use docker_embed_shared::{DEFAULT_OUT_DIR, IMAGE_TAG_MARKER, SCRATCH_DIR};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Subtrees the walk never descends into.
const PRUNED_DIR_NAMES: [&str; 1] = [".git"];

/// Cargo build-output directory, removed like the staging trees.
/// Cargo reserves this name for build output, the same
/// convention `cargo clean` relies on.
const TARGET_DIR_NAME: &str = "target";

/// Directory names [`clean`] removes wherever they appear; the
/// docker-embed names are defined once in `docker-embed-shared`.
const REMOVED_DIR_NAMES: [&str; 3] = [SCRATCH_DIR, DEFAULT_OUT_DIR, TARGET_DIR_NAME];

/// Options for [`clean`].
#[derive(Clone, Debug, Default)]
pub struct CleanOptions {
    /// Roots to search recursively.
    ///
    /// An empty list means the current directory.
    pub roots: Vec<PathBuf>,
    /// Report matches without removing anything.
    pub dry_run: bool,
    /// Also remove docker-embed build images (see module docs).
    pub images: bool,
}

/// Outcome of a [`clean`] run.
///
/// - In a dry run, `removed_dirs` and `removed_images` list what
///   would have been removed.
/// - Failures are collected in `errors` and the run continues, so
///   one bad path never blocks the rest of the sweep.
#[derive(Clone, Debug, Default)]
pub struct CleanReport {
    /// Directories (or same-named files) removed.
    pub removed_dirs: Vec<PathBuf>,
    /// Image references (`repository:tag`) removed.
    pub removed_images: Vec<String>,
    /// Human-readable failure lines, one per failure.
    pub errors: Vec<String>,
}

/// Remove every scratch/staging tree under `options.roots`, and
/// optionally the docker-embed build images.
pub fn clean(options: &CleanOptions) -> CleanReport {
    let mut report = CleanReport::default();
    for root in effective_roots(&options.roots) {
        let mut matches = Vec::new();
        collect_matches(&root, 0, &mut matches, &mut report.errors);
        matches.sort();
        for dir in matches {
            if options.dry_run {
                report.removed_dirs.push(dir);
            } else {
                match remove_path(&dir) {
                    Ok(()) => report.removed_dirs.push(dir),
                    Err(error) => report
                        .errors
                        .push(format!("failed to remove {}: {error}", dir.display())),
                }
            }
        }
    }
    if options.images {
        clean_images(options.dry_run, &mut report);
    }
    report
}

/// Roots actually searched: the caller's list, or `.` when empty.
fn effective_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    if roots.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        roots.to_vec()
    }
}

/// Append every `.docker-embed` / `container-artifacts` entry at
/// or below `path` to `matches`.
///
/// - A matched entry is recorded and never descended into.
/// - Pruned names and symlinks are never descended into.
/// - Entries are visited in name order so runs are deterministic.
fn collect_matches(
    path: &Path,
    depth: usize,
    matches: &mut Vec<PathBuf>,
    errors: &mut Vec<String>,
) {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => {
            errors.push(format!("failed to stat {}: {error}", path.display()));
            return;
        }
    };
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    if name
        .as_deref()
        .is_some_and(|name| REMOVED_DIR_NAMES.contains(&name))
    {
        matches.push(path.to_path_buf());
        return;
    }
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return;
    }
    if depth > 0
        && name
            .as_deref()
            .is_some_and(|name| PRUNED_DIR_NAMES.contains(&name))
    {
        return;
    }
    let mut entries: Vec<PathBuf> = match fs::read_dir(path) {
        Ok(entries) => entries
            .filter_map(|entry| match entry {
                Ok(entry) => Some(entry.path()),
                Err(error) => {
                    errors.push(format!("failed to read {}: {error}", path.display()));
                    None
                }
            })
            .collect(),
        Err(error) => {
            errors.push(format!("failed to read {}: {error}", path.display()));
            return;
        }
    };
    entries.sort();
    for entry in entries {
        collect_matches(&entry, depth + 1, matches, errors);
    }
}

/// Remove one matched path.
///
/// - Real directories go away recursively.
/// - Symlinks and plain files are unlinked, never followed.
fn remove_path(path: &Path) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        fs::remove_file(path)
    } else {
        fs::remove_dir_all(path)
    }
}

/// List docker-embed build images via `docker images`.
///
/// Fails when the `docker` CLI is missing or the daemon does not
/// answer; dir cleaning is unaffected either way.
fn list_docker_embed_images() -> Result<Vec<String>, String> {
    let output = Command::new("docker")
        .args(["images", "--format", "{{.Repository}}:{{.Tag}}"])
        .output()
        .map_err(|error| format!("failed to run `docker images`: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "`docker images` failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|reference| is_docker_embed_image(reference))
        .map(str::to_string)
        .collect())
}

/// Whether an image reference carries the docker-embed marker.
fn is_docker_embed_image(reference: &str) -> bool {
    reference.contains(IMAGE_TAG_MARKER)
}

/// Remove every listed docker-embed image (or only report them,
/// in a dry run). Failures are collected, never fatal mid-sweep.
fn clean_images(dry_run: bool, report: &mut CleanReport) {
    let images = match list_docker_embed_images() {
        Ok(images) => images,
        Err(error) => {
            report.errors.push(error);
            return;
        }
    };
    for image in images {
        if dry_run {
            report.removed_images.push(image);
            continue;
        }
        match Command::new("docker").args(["rmi", &image]).output() {
            Ok(output) if output.status.success() => report.removed_images.push(image),
            Ok(output) => report.errors.push(format!(
                "`docker rmi {image}` failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )),
            Err(error) => report
                .errors
                .push(format!("failed to run `docker rmi {image}`: {error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Create `path` (and parents) with `contents` inside.
    fn place(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("has a parent")).expect("create dirs");
        fs::write(&path, contents).expect("write file");
    }

    /// Options rooted at `root` with dirs-only cleaning.
    fn options_for(root: &Path) -> CleanOptions {
        CleanOptions {
            roots: vec![root.to_path_buf()],
            dry_run: false,
            images: false,
        }
    }

    #[test]
    fn removes_scratch_staging_and_target_trees_but_prunes_git() {
        let temp = docker_embed_extras::tempfile::tempdir().expect("create tempdir");
        place(temp.path(), "crate-a/.docker-embed/dist/index.html", "x");
        place(temp.path(), "crate-a/container-artifacts/index.html", "x");
        place(temp.path(), "crate-b/.docker-embed/dist/app.js", "x");
        place(
            temp.path(),
            "crate-a/target/debug/build/output.bin",
            "build output",
        );
        place(
            temp.path(),
            "crate-a/.git/container-artifacts/keep.txt",
            "keep",
        );
        place(temp.path(), "crate-a/container/Dockerfile", "FROM scratch");

        let report = clean(&options_for(temp.path()));

        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(report.removed_dirs.len(), 4, "{:?}", report.removed_dirs);
        assert!(!temp.path().join("crate-a/.docker-embed").exists());
        assert!(!temp.path().join("crate-a/container-artifacts").exists());
        assert!(!temp.path().join("crate-b/.docker-embed").exists());
        assert!(!temp.path().join("crate-a/target").exists());
        // The pruned `.git` subtree and everything else survive.
        assert!(
            temp.path()
                .join("crate-a/.git/container-artifacts/keep.txt")
                .exists()
        );
        assert!(temp.path().join("crate-a/container/Dockerfile").exists());
    }

    #[test]
    fn dry_run_reports_matches_without_removing() {
        let temp = docker_embed_extras::tempfile::tempdir().expect("create tempdir");
        place(temp.path(), "crate/.docker-embed/dist/index.html", "x");

        let mut options = options_for(temp.path());
        options.dry_run = true;
        let report = clean(&options);

        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(report.removed_dirs.len(), 1);
        assert!(
            temp.path()
                .join("crate/.docker-embed/dist/index.html")
                .exists()
        );
    }

    #[test]
    fn root_naming_a_removed_dir_is_itself_removed() {
        let temp = docker_embed_extras::tempfile::tempdir().expect("create tempdir");
        place(temp.path(), "container-artifacts/index.html", "x");

        let report = clean(&options_for(&temp.path().join("container-artifacts")));

        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(report.removed_dirs.len(), 1);
        assert!(!temp.path().join("container-artifacts").exists());
    }

    #[test]
    fn same_named_regular_file_is_unlinked() {
        let temp = docker_embed_extras::tempfile::tempdir().expect("create tempdir");
        place(temp.path(), "crate/container-artifacts", "not a dir");

        let report = clean(&options_for(temp.path()));

        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(report.removed_dirs.len(), 1);
        assert!(!temp.path().join("crate/container-artifacts").exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directories_are_not_followed() {
        let temp = docker_embed_extras::tempfile::tempdir().expect("create tempdir");
        let outside = temp.path().join("outside");
        place(&outside, ".docker-embed/dist/index.html", "x");
        place(temp.path(), "crate/src/main.rs", "fn main() {}");
        std::os::unix::fs::symlink(&outside, temp.path().join("crate/link-to-outside"))
            .expect("create symlink");

        // Scan only the crate: `outside` is reachable from there
        // solely through the symlink, which must not be followed.
        let report = clean(&options_for(&temp.path().join("crate")));

        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert!(report.removed_dirs.is_empty(), "{:?}", report.removed_dirs);
        assert!(outside.join(".docker-embed/dist/index.html").exists());
        assert!(temp.path().join("crate/link-to-outside").is_symlink());
    }

    #[test]
    fn empty_roots_mean_current_directory() {
        assert_eq!(effective_roots(&[]), vec![PathBuf::from(".")]);
        assert_eq!(
            effective_roots(&[PathBuf::from("somewhere")]),
            vec![PathBuf::from("somewhere")]
        );
    }

    #[test]
    fn image_matching_uses_the_default_tag_marker() {
        assert!(is_docker_embed_image(
            "docker-embed-docker-embed-assets:latest"
        ));
        assert!(is_docker_embed_image("my-app-docker-embed-assets:latest"));
        assert!(!is_docker_embed_image("rust:1.85"));
        assert!(!is_docker_embed_image("vite-react-dev-frontend:latest"));
        assert!(!is_docker_embed_image("docker-embed:latest"));
    }
}
