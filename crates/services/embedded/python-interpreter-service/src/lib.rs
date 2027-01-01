#![doc = include_str!("../README.md")]
//! Embedded Python interpreter, instantiated on the host.
//!
//! This crate is the runtime half of the interpreter: it
//! extracts an embedded tarball to a fresh temp directory
//! and spawns it natively. Which Python version gets
//! compiled into a binary is the caller's decision: declare
//! it with [`embed_python`] in your own crate (name,
//! version, build, optional packages, exclude, test
//! variant fields, and sha256) and hand
//! the asset struct type to [`PythonInterpreter::instantiate`].
//! Third-party wheels bundle through the macro's
//! `packages` list (standard requirement strings, resolved
//! per target triple at build time).
//!
//! `exclude` leaves bundled weight out: entries are
//! site-packages-relative glob patterns anchored at
//! site-packages (`pip` is top-level only, `**/tests`
//! matches at any depth; `*`, `?`, and `[...]` work as
//! in standard globs). Omitted, `exclude` defaults to
//! `["**/tests", "**/test", "**/__pycache__"]`;
//! `exclude: []` disables it. Exclusions join
//! `packages` in the staging-slot digest
//! (`[-<digest>]` suffix).
//!
//! To customize the build steps beyond that, declare a
//! generic `docker_embed!` asset against your own container
//! directory instead and publish the triple with
//! [`publish_python_triple`]. Each call extracts
//! a fresh, isolated tree, and
//! [`PythonInterpreter::spawn`] / [`PythonInterpreter::run`]
//! execute scripts with it through OxDock DSL programs, with
//! `PYTHONHOME` pointing at the extracted tree. The DSL script
//! itself locates the interpreter inside the tree (`bin/python`,
//! then `bin/python3`, then `python.exe`) with `IS_FILE` probes.
//! Dropping the handle deletes the tree. No container runs at
//! runtime.
//!
//! The embedded tarball format is an install tree root (`bin/`,
//! `lib/`, `include/` on Unix; `python.exe`, `Lib/` on Windows),
//! as repacked from a python-build-standalone
//! `install_only_stripped` archive without its top-level
//! directory (symlink members unpack as links). Apps layer
//! their own site-packages on top via `PYTHONPATH`. The
//! extracted interpreter is a binary for its target platform:
//! run it on a matching host (same OS, libc, and CPU
//! architecture).
//!
//! [python-build-standalone]: https://github.com/astral-sh/python-build-standalone

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use docker_embed_extras::oxdock::oxdock_parser::{Arg, ScopeMarkers, Step, StepKind};
use docker_embed_extras::oxdock::{
    ExecOutput, GuardedPath, GuardedTempDir, command_path, oxdock, oxdock_spawn,
    spawn_steps_captured,
};

pub use docker_embed_extras::oxdock::SpawnedExec;

use docker_embed_extras::line_ending::LineEnding;

pub use docker_embed_python_interpreter_service_macros::embed_python;

/// Crate-wide constants (the supported-triples allowlist
/// among them): see the module for the full list.
pub mod constants;

pub use constants::SUPPORTED_PYTHON_TRIPLES;

use constants::{CONTAINER_DOCKERFILE, CONTAINER_SETUP_OXFILE};

#[cfg(test)]
use docker_embed_extras::{flate2, tar};

/// Prepare the caller's local Python Docker context and
/// asset-triple environment for a `docker_embed!`
/// declaration.
///
/// Call this from your `build.rs` (build-depending on this
/// crate). It:
/// - writes this crate's `embedded-app/Dockerfile` and
///   `embedded-app/setup.oxfile` to `container-python/` in
///   your crate root, rewriting only when the content
///   changed, removes any other entries there, and emits
///   the rerun directives that refresh them when they do;
/// - watches both `container-python/Dockerfile` (in-place
///   edits) and `container-python/` (new files) via
///   `docker_embed::watch`; Cargo's directory watch tracks
///   the directory entry, not in-place file edits, so the
///   file watch is what re-runs this script on edits;
/// - publishes `OXDOCK_PYTHON_TRIPLE` from `TARGET` for
///   `{{ env:OXDOCK_PYTHON_TRIPLE }}` templates (via
///   [`publish_python_triple`]).
///
/// The generated `container-python/Dockerfile` is managed
/// by this helper: edits there are overwritten on the next
/// build-script run. To customize the build steps, check
/// in your own embedded-app directory and call
/// `docker_embed::watch` on it plus
/// [`publish_python_triple`] instead.
///
/// Returns the prepared directory.
pub fn prepare_python_container() -> io::Result<PathBuf> {
    let manifest_dir = Path::new(
        &std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo"),
    )
    .to_path_buf();
    let dest_dir = manifest_dir.join("container-python");
    let dest = materialize_python_container(&dest_dir)?;
    docker_embed::watch(&dest);
    docker_embed::watch(&dest_dir);
    let _ = publish_python_triple();
    Ok(dest_dir)
}

/// Write the canonical Dockerfile and setup script into
/// `dest_dir` and remove every other entry there. Returns
/// the Dockerfile path. LF-normalized: the generated files
/// are fingerprint inputs, so a CRLF checkout (or a CRLF
/// file left by an older helper version) must not change
/// them away from the LF canonical content every
/// platform's staging was built or vendored with. The
/// managed context holds exactly these two files: stray
/// entries would pollute the Docker context fingerprint.
fn materialize_python_container(dest_dir: &Path) -> io::Result<PathBuf> {
    let dest = dest_dir.join("Dockerfile");
    let canonical: Vec<u8> = LineEnding::normalize(CONTAINER_DOCKERFILE).into_bytes();
    if fs::read(&dest).ok().as_deref() != Some(canonical.as_slice()) {
        fs::create_dir_all(dest_dir)?;
        fs::write(&dest, &canonical)?;
    }
    let setup_dest = dest_dir.join("setup.oxfile");
    let canonical_setup: Vec<u8> = LineEnding::normalize(CONTAINER_SETUP_OXFILE).into_bytes();
    if fs::read(&setup_dest).ok().as_deref() != Some(canonical_setup.as_slice()) {
        fs::create_dir_all(dest_dir)?;
        fs::write(&setup_dest, &canonical_setup)?;
    }
    if let Ok(entries) = fs::read_dir(dest_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name != "Dockerfile" && name != "setup.oxfile" {
                let path = entry.path();
                if path.is_dir() {
                    let _ = fs::remove_dir_all(&path);
                } else {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }
    Ok(dest)
}

/// Publish `OXDOCK_PYTHON_TRIPLE` for
/// `{{ env:OXDOCK_PYTHON_TRIPLE }}` templates and return
/// the published triple.
///
/// Call this from your `build.rs` (build-depending on this
/// crate) when you check in your own embedded-app directory
/// instead of using [`prepare_python_container`]'s managed
/// one: watch that directory with `docker_embed::watch`,
/// then publish the triple here. The triple is `TARGET`
/// itself, except windows-gnu targets map to the
/// windows-msvc asset triple.
pub fn publish_python_triple() -> String {
    let target = std::env::var("TARGET").expect("TARGET is set by cargo for build scripts");
    assert!(
        !target.is_empty(),
        "TARGET must be a non-empty target triple"
    );
    let triple = map_python_triple(&target);
    // Fail in `build.rs`, not late inside the container
    // `curl`, when no python-build-standalone asset exists
    // for the (mapped) triple.
    if let Err(err) = validate_python_triple(&triple, &target) {
        panic!("{err}");
    }
    println!("cargo:rustc-env=OXDOCK_PYTHON_TRIPLE={triple}");
    triple
}

/// Map a cargo `TARGET` triple to its
/// python-build-standalone asset triple: windows-gnu
/// targets use the windows-msvc asset; every other
/// target is its own asset triple.
fn map_python_triple(target: &str) -> String {
    match target.strip_suffix("-pc-windows-gnu") {
        Some(prefix) => format!("{prefix}-pc-windows-msvc"),
        None => target.to_string(),
    }
}

/// Check a mapped triple against the supported
/// allowlist, naming the original `TARGET` and the
/// supported set on failure.
fn validate_python_triple(triple: &str, target: &str) -> Result<(), String> {
    if SUPPORTED_PYTHON_TRIPLES.contains(&triple) {
        return Ok(());
    }
    Err(format!(
        "unsupported Python target triple `{triple}` (from TARGET `{target}`); \
         supported triples: {}",
        SUPPORTED_PYTHON_TRIPLES.join(", ")
    ))
}

/// An extracted Python interpreter tree in a temp directory, deleted
/// on drop. See the crate docs for the tarball format it expects.
pub struct PythonInterpreter {
    /// Staging temp directory holding the tarball and the extracted
    /// `tree/`; its drop deletes the whole staging tree.
    _staging: GuardedTempDir,
    /// The extracted install tree (`staging/tree`), for
    /// `PYTHONHOME` and script placement.
    root: PathBuf,
}

/// The not-yet-shown tail of a freshly read capture
/// snapshot, advancing `shown` to the snapshot's end.
/// `shown` offsets into the *previous* snapshot, whose
/// lossy decoding can shift once a multi-byte character
/// split across flushes resolves (replacement characters
/// are 3 bytes each, the true encoding may be shorter):
/// floor to a char boundary and realign on shrink instead
/// of slicing at a stale offset (which can panic).
fn fresh_tail<'a>(text: &'a str, shown: &mut usize) -> &'a str {
    if text.len() <= *shown {
        *shown = text.len();
        return "";
    }
    let start = text.floor_char_boundary(*shown);
    let tail = &text[start..];
    *shown = text.len();
    tail
}

impl PythonInterpreter {
    /// Instantiate directly from a caller's `docker_embed!`
    /// asset struct: take its embedded `python.tar.gz`
    /// and extract it exactly like [`Self::from_tarball`].
    /// The asset type in the call determines which compiled-in
    /// tarball is used, so declaring two asset structs embeds
    /// two versions side by side.
    pub fn instantiate<A: docker_embed::EmbeddedAssets>() -> io::Result<Self> {
        // `dest: "dist"` is the documented declaration shape,
        // but a declaration without `dest` exports the
        // tarball at the root; accept either spelling.
        let Some(tarball) =
            A::embedded_get("python.tar.gz").or_else(|| A::embedded_get("dist/python.tar.gz"))
        else {
            return Err(io::Error::other(
                "embedded Python tarball (python.tar.gz) is missing",
            ));
        };
        Self::from_tarball(&tarball)
    }

    /// Instantiate from gzipped tarball bytes: stage the bytes
    /// in a fresh temp directory and extract them there through
    /// an OxDock DSL program (`UNARCHIVE`, which meters
    /// expansion and fails closed on escaping paths and unsafe
    /// symlink targets). A failed extraction cleans up after
    /// itself. Only instantiate tarballs from trusted builds
    /// (for example your own `docker_embed!` declaration
    /// against this crate's `embedded-app/Dockerfile`, which
    /// repacks a python-build-standalone distribution without
    /// its top-level directory), and every call unpacks a
    /// fresh, isolated tree. Locating the interpreter
    /// executable in the tree happens in the DSL program at
    /// run/spawn time.
    pub fn from_tarball(tarball: &[u8]) -> io::Result<Self> {
        // GuardedTempDir owns staging creation and cleanup (on
        // error here, and on drop of the handle); only landing
        // the binary tarball bytes is plain fs, since DSL steps
        // and staged argv are text.
        let staging = GuardedPath::tempdir().map_err(io::Error::other)?;
        // `command_path`: plain spelling (no `\\?\` verbatim
        // prefix) for paths shown to users or handed to child
        // processes like `PYTHONHOME`; the guard itself keeps
        // its canonical root for containment.
        let staging_path = command_path(staging.as_guarded_path()).into_owned();
        fs::write(staging_path.join("python.tar.gz"), tarball)?;
        let root = staging.as_guarded_path().clone();
        // Spawned (not exec) so the DSL progress line can be
        // drained to stderr live: extraction writes thousands
        // of files and can take seconds on slow disks or under
        // real-time AV scanning, and must not read as a hang.
        let msg = format!(
            "extracting embedded Python interpreter ({:.1} MB) to {}...",
            tarball.len() as f64 / 1_000_000.0,
            staging_path.join("tree").display()
        );
        let mut extraction = oxdock_spawn!(&root, {
            IMPORT [STD];
            WORKSPACE LOCAL;
            ECHO_STDERR #msg;
            UNARCHIVE python.tar.gz tree;
        })
        .map_err(io::Error::other)?;
        use std::io::Write as _;
        let mut shown = 0usize;
        loop {
            if let Ok(text) = extraction.stderr_string() {
                let tail = fresh_tail(&text, &mut shown);
                if !tail.is_empty() {
                    eprint!("{tail}");
                    let _ = std::io::stderr().flush();
                }
            }
            if extraction.try_wait().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let mut output = extraction.wait();
        if let Ok(text) = output.stderr_string() {
            let tail = fresh_tail(&text, &mut shown);
            if !tail.is_empty() {
                eprint!("{tail}");
            }
        }
        if output.exit_code != 0 {
            let code = output.exit_code;
            let stderr = output.stderr_string().unwrap_or_default();
            return Err(io::Error::other(format!(
                "failed to extract the embedded Python tarball (exit {code}): {stderr}"
            )));
        }
        Ok(Self {
            root: staging_path.join("tree"),
            _staging: staging,
        })
    }

    /// The extraction directory (the interpreter's `PYTHONHOME`):
    /// write app scripts here or alongside site-packages.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Run `script` with the interpreter to completion (spawn +
    /// wait over the single DSL program in `spawn`): the script locates
    /// the interpreter in the tree, `PYTHONHOME` is the extracted
    /// tree (so the bundled stdlib resolves), user site-packages
    /// and bytecode writes are disabled, and `args` become the
    /// script's argv after `--`. Output is captured in the
    /// returned [`ExecOutput`]; nonzero script exits return
    /// `Ok` with the exit code set.
    pub fn run(&self, script: &Path, args: &[String]) -> Result<ExecOutput, String> {
        // One DSL program total (in `spawn_with_env` below);
        // blocking completion is spawn + wait, same captured output.
        self.run_with_env(script, args, &[])
    }

    /// Run `script` to completion like [`PythonInterpreter::run`],
    /// with `env` entries set in the child process environment
    /// only (plain `NAME`/`value` pairs). The host process
    /// environment is never mutated, and the values never appear
    /// in the script's argv.
    pub fn run_with_env(
        &self,
        script: &Path,
        args: &[String],
        env: &[(&str, &str)],
    ) -> Result<ExecOutput, String> {
        Ok(self.spawn_with_env(script, args, env)?.wait())
    }

    /// Spawn `script` with the interpreter as a long-lived OxDock
    /// DSL run, with the same interpreter
    /// location, env, and argv staging as
    /// [`PythonInterpreter::run`]. Poll the handle with
    /// `try_wait`, read live output via its capture accessors,
    /// and `kill` or drop it to terminate the script.
    pub fn spawn(&self, script: &Path, args: &[String]) -> Result<SpawnedExec, String> {
        self.spawn_with_env(script, args, &[])
    }

    /// Spawn `script` like [`PythonInterpreter::spawn`], with
    /// `env` entries set in the child process environment only:
    /// each entry becomes an `ENV` step spliced into the spawn
    /// DSL program just before its `RUN` step, so the host
    /// process environment is never mutated and the values never
    /// appear in any argv. Names must be non-empty and free of
    /// `=` and NUL; values must be free of NUL. `PYTHONHOME` is
    /// managed by the embedded runtime and is rejected. Values
    /// are template-escaped before splicing, so `{{ ... }}`
    /// sequences in a value stay literal.
    pub fn spawn_with_env(
        &self,
        script: &Path,
        args: &[String],
        env: &[(&str, &str)],
    ) -> Result<SpawnedExec, String> {
        for (name, value) in env {
            if name.is_empty() || name.contains('=') || name.contains('\0') {
                return Err(format!("invalid environment variable name {name:?}"));
            }
            if value.contains('\0') {
                return Err(format!(
                    "environment variable {name:?} value contains a NUL byte"
                ));
            }
            if name.eq_ignore_ascii_case("PYTHONHOME") {
                return Err(
                    "PYTHONHOME is managed by the embedded runtime and cannot be set via env"
                        .to_string(),
                );
            }
        }
        let root = self.guarded_root()?;
        // `oxdock!` emits bare `oxdock_parser::` paths; bring the
        // module into scope for the expansion, as `oxdock_exec!`
        // and `oxdock_spawn!` do internally.
        let mut steps = {
            use docker_embed_extras::oxdock::oxdock_parser;
            oxdock! {
            IMPORT [STD];
            TYPE STRINGS = LIST<STRING>;
            TYPE FLAGS = MAP<home: STRING, script: STRING>;
            TYPE PARSED = MAP<flags: FLAGS, positionals?: STRINGS>;

            // Local to our guarded_root at GuardedPath::tempdir()
            WORKSPACE LOCAL;

            LET $parsed: PARSED = PARSE_ARGS(ARGV());
            LET $flags: FLAGS = $parsed.flags;
            ENV PYTHONHOME={{ $flags.home }};
            ENV PYTHONNOUSERSITE=1;
            ENV PYTHONDONTWRITEBYTECODE=1;
            LET $python: STRING = PATH_JOIN($flags.home, "bin/python");
            IF !IS_FILE("bin/python") {
                IF IS_FILE("bin/python3") {
                    $python = PATH_JOIN($flags.home, "bin/python3");
                } ELSE {
                    $python = PATH_JOIN($flags.home, "python.exe");
                }
            };
            LET $tail: STRINGS = GET($parsed, "positionals", []);
            RUN ["{{ $python }}", "{{ $flags.script }}", $tail];
            }
        };
        if !env.is_empty() {
            // Splice one ENV step per entry immediately before the
            // RUN step, in caller order (later entries win).
            // Values ride as escaped template text: every `\` is
            // doubled and every `{{` becomes `\{{`, so caller
            // values reach the child byte-for-byte and never
            // expand. (Template lowering expands every string,
            // literal expressions included; escaping is the
            // only literal form.)
            let run_at = steps
                .iter()
                .position(|step| matches!(step.kind, StepKind::RunExec { .. } | StepKind::Run(_)))
                .ok_or_else(|| "spawn DSL lost its RUN step".to_string())?;
            for (offset, (name, value)) in env.iter().enumerate() {
                let escaped_value = (*value).replace('\\', "\\\\").replace("{{", "\\{{");
                steps.insert(
                    run_at + offset,
                    Step {
                        guard: None,
                        kind: StepKind::Env {
                            key: (*name).to_string(),
                            value: Arg::String(escaped_value, true),
                        },
                        scope: ScopeMarkers::NONE,
                        line: 0,
                        col: 0,
                    },
                );
            }
        }
        spawn_steps_captured(&root, steps, Some(self.script_args(script, args)))
            .map_err(|err| err.to_string())
    }

    fn guarded_root(&self) -> Result<GuardedPath, String> {
        let text = self.root.to_str().ok_or_else(|| {
            format!(
                "extracted Python tree is not valid UTF-8: {}",
                self.root.display()
            )
        })?;
        GuardedPath::new_root_from_str(text).map_err(|err| {
            format!(
                "invalid extracted Python tree {}: {err}",
                self.root.display()
            )
        })
    }

    fn script_args(&self, script: &Path, args: &[String]) -> Vec<String> {
        let mut staged = vec![
            format!("--home={}", self.root.display()),
            format!("--script={}", script.display()),
            "--".to_string(),
        ];
        staged.extend(args.iter().cloned());
        staged
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tarball_with(files: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        for (name, bytes) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            builder
                .append_data(&mut header, name, *bytes)
                .expect("append");
        }
        let encoder = builder.into_inner().expect("finish builder");
        encoder.finish().expect("finish gzip")
    }

    #[test]
    fn instantiate_extracts_and_drop_cleans_up() {
        let tarball = tarball_with(&[("bin/python", b"fake-python"), ("lib/app.py", b"pass")]);
        let interpreter = PythonInterpreter::from_tarball(&tarball).expect("instantiate");
        assert_eq!(
            fs::read(interpreter.root().join("bin/python")).expect("read python"),
            b"fake-python"
        );
        assert_eq!(
            fs::read(interpreter.root().join("lib/app.py")).expect("read app"),
            b"pass"
        );
        let root = interpreter.root().to_path_buf();
        drop(interpreter);
        assert!(!root.exists(), "temp tree must be deleted on drop");
    }

    #[cfg(unix)]
    #[test]
    fn run_locates_python3_when_bin_python_missing() {
        // The DSL probe order is bin/python, then bin/python3:
        // with only python3 present (as a shell-script stand-in),
        // the run must still reach it.
        let tarball = tarball_with(&[("bin/python3", b"#!/bin/sh\necho from-python3\n")]);
        let interpreter = PythonInterpreter::from_tarball(&tarball).expect("instantiate");
        let script = interpreter.root().join("app.py");
        fs::write(&script, b"").expect("write script");
        let mut output = interpreter.run(&script, &[]).expect("run");
        assert_eq!(output.exit_code, 0);
        assert!(
            output
                .stdout_string()
                .expect("stdout")
                .contains("from-python3")
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_executes_script_through_dsl() {
        // A stand-in interpreter shell script: proves the DSL
        // argv staging and captures stdout/exit code. The script
        // arg after `--` must reach it verbatim.
        let tarball = tarball_with(&[(
            "bin/python",
            b"#!/bin/sh\necho \"pyhome=$PYTHONHOME arg=$2\"\n",
        )]);
        let interpreter = PythonInterpreter::from_tarball(&tarball).expect("instantiate");
        let script = interpreter.root().join("app.py");
        fs::write(&script, b"").expect("write script");
        let mut output = interpreter
            .run(&script, &["--flag".to_string()])
            .expect("run");
        assert_eq!(output.exit_code, 0);
        let stdout = output.stdout_string().expect("stdout");
        assert!(
            stdout.contains(&format!("pyhome={}", interpreter.root().display())),
            "PYTHONHOME not staged: {stdout}"
        );
        assert!(stdout.contains("arg=--flag"), "argv not staged: {stdout}");
    }

    #[cfg(unix)]
    #[test]
    fn spawn_with_env_sets_child_env_without_argv_or_host_mutation() {
        let tarball =
            tarball_with(&[("bin/python", b"#!/bin/sh\necho \"key=$SOME_KEY arg=$2\"\n")]);
        let interpreter = PythonInterpreter::from_tarball(&tarball).expect("instantiate");
        let script = interpreter.root().join("app.py");
        fs::write(&script, b"").expect("write script");
        let mut output = interpreter
            .run_with_env(&script, &[], &[("SOME_KEY", "secret-value")])
            .expect("run with env");
        assert_eq!(output.exit_code, 0);
        let stdout = output.stdout_string().expect("stdout");
        assert!(
            stdout.contains("key=secret-value"),
            "child env not set: {stdout}"
        );
        assert!(
            !stdout.contains("arg=secret-value"),
            "env value leaked into argv: {stdout}"
        );
        assert!(
            std::env::var_os("SOME_KEY").is_none(),
            "host process env must not be mutated"
        );
        assert!(
            interpreter
                .spawn_with_env(&script, &[], &[("BAD=NAME", "x")])
                .is_err(),
            "invalid env name must be rejected"
        );
        for (name, value) in [("", "x"), ("A\0B", "x"), ("A", "x\0y")] {
            assert!(
                interpreter
                    .spawn_with_env(&script, &[], &[(name, value)])
                    .is_err(),
                "invalid env pair ({name:?}, {value:?}) must be rejected"
            );
        }
        let pyhome_err = interpreter
            .spawn_with_env(&script, &[], &[("PYTHONHOME", "/elsewhere")])
            .err()
            .expect("PYTHONHOME must be rejected");
        assert!(
            pyhome_err.contains("PYTHONHOME"),
            "rejection names PYTHONHOME: {pyhome_err}"
        );
        for reserved in ["pythonhome", "PythonHome"] {
            assert!(
                interpreter
                    .spawn_with_env(&script, &[], &[(reserved, "/elsewhere")])
                    .is_err(),
                "reserved name {reserved:?} must be rejected case-insensitively"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn spawn_with_env_keeps_template_like_values_literal() {
        // Template syntax, whitespace, and newlines in caller
        // values must reach the child byte-for-byte: values
        // are template-escaped before splicing, so nothing
        // expands `{{ ... }}` or reads the host environment.
        // Duplicate keys resolve last-wins, in caller order.
        let tarball = tarball_with(&[(
            "bin/python",
            b"#!/bin/sh\nprintf 'A=[%s] B=[%s] C=[%s] D=[%s] E=[%s] F=[%s] DUP=[%s]\\n' \"$TA\" \"$TB\" \"$TC\" \"$TD\" \"$TE\" \"$TF\" \"$DUP\"\n",
        )]);
        let interpreter = PythonInterpreter::from_tarball(&tarball).expect("instantiate");
        let script = interpreter.root().join("app.py");
        fs::write(&script, b"").expect("write script");
        let mut output = interpreter
            .run_with_env(
                &script,
                &[],
                &[
                    ("TA", "{{ $python }}"),
                    ("TB", "{{ env:PATH }}"),
                    ("TC", "{{ unclosed"),
                    ("TD", "  spaced\nvalue  "),
                    ("TE", ""),
                    ("TF", "C:\\path\\{{literal}}"),
                    ("DUP", "first"),
                    ("DUP", "second"),
                ],
            )
            .expect("run with env");
        assert_eq!(output.exit_code, 0);
        let stdout = output.stdout_string().expect("stdout");
        for expected in [
            "A=[{{ $python }}]",
            "B=[{{ env:PATH }}]",
            "C=[{{ unclosed]",
            "D=[  spaced\nvalue  ]",
            "E=[]",
            "F=[C:\\path\\{{literal}}]",
            "DUP=[second]",
        ] {
            assert!(stdout.contains(expected), "missing {expected:?}: {stdout}");
        }
    }

    // tar::Builder refuses `..` paths itself, so hand-roll raw
    // ustar bytes to produce a tarball our extractor must reject.
    fn raw_tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
        fn octal(field: &mut [u8], value: u64) {
            let text = format!("{:0>width$o}", value, width = field.len() - 1);
            field[..text.len()].copy_from_slice(text.as_bytes());
            field[field.len() - 1] = 0;
        }
        let mut tar = Vec::new();
        for (name, bytes) in files {
            let mut header = [0u8; 512];
            header[..name.len()].copy_from_slice(name.as_bytes());
            octal(&mut header[100..108], 0o755);
            octal(&mut header[108..116], 0);
            octal(&mut header[116..124], 0);
            octal(&mut header[124..136], bytes.len() as u64);
            octal(&mut header[136..148], 0);
            header[156] = b'0';
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            for byte in &mut header[148..156] {
                *byte = b' ';
            }
            let sum: u32 = header.iter().map(|&b| b as u32).sum();
            let text = format!("{:06o}\0 ", sum);
            header[148..156].copy_from_slice(text.as_bytes());
            tar.extend_from_slice(&header);
            tar.extend_from_slice(bytes);
            let padding = (512 - bytes.len() % 512) % 512;
            tar.resize(tar.len() + padding, 0);
        }
        tar.resize(tar.len() + 1024, 0);
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&tar).expect("write tar");
        encoder.finish().expect("finish gzip")
    }

    // Windows: the canonicalized guard root carries a `\\?\`
    // verbatim prefix; every path handed to users or child
    // processes (`root()`, the extraction message, `PYTHONHOME`)
    // must use the plain spelling instead.
    #[cfg(windows)]
    #[test]
    fn root_path_omits_verbatim_prefix() {
        let tarball = tarball_with(&[("bin/python", b"fake-python")]);
        let interpreter = PythonInterpreter::from_tarball(&tarball).expect("instantiate");
        let shown = interpreter.root().display().to_string();
        assert!(
            !shown.starts_with(r"\\?\"),
            "root path should be plain, got {shown}"
        );
    }

    #[test]
    fn fresh_tail_survives_boundary_shifts() {
        let mut shown = 0usize;
        assert_eq!(fresh_tail("hello", &mut shown), "hello");
        let mut shown = 2usize; // inside "é" (bytes 1..3)
        assert_eq!(fresh_tail("aé b", &mut shown), "é b");
        let mut shown = 10usize; // snapshot shrank
        assert_eq!(fresh_tail("ab", &mut shown), "");
        assert_eq!(fresh_tail("abcd", &mut shown), "cd");
    }

    #[test]
    fn instantiate_rejects_parent_escaping_entries() {
        let tarball = raw_tar_gz(&[("../evil", b"x"), ("bin/python", b"fake")]);
        assert!(PythonInterpreter::from_tarball(&tarball).is_err());
    }

    #[test]
    fn python_triple_mapping_and_allowlist() {
        // windows-gnu maps to the windows-msvc asset;
        // every other target passes through unchanged.
        assert_eq!(
            map_python_triple("x86_64-pc-windows-gnu"),
            "x86_64-pc-windows-msvc"
        );
        assert_eq!(
            map_python_triple("aarch64-pc-windows-gnu"),
            "aarch64-pc-windows-msvc"
        );
        assert_eq!(
            map_python_triple("aarch64-apple-darwin"),
            "aarch64-apple-darwin"
        );
        assert_eq!(
            map_python_triple("x86_64-unknown-linux-gnu"),
            "x86_64-unknown-linux-gnu"
        );

        // Every supported triple validates, including
        // the mapped windows-msvc assets.
        for triple in SUPPORTED_PYTHON_TRIPLES {
            assert!(
                validate_python_triple(triple, triple).is_ok(),
                "{triple} must be supported"
            );
        }
        assert!(validate_python_triple("x86_64-pc-windows-msvc", "x86_64-pc-windows-gnu").is_ok());

        // Unknown and empty triples are rejected, and
        // the error names the triple, its TARGET, and
        // the supported set.
        let err = validate_python_triple("riscv64-unknown-linux-gnu", "riscv64-unknown-linux-gnu")
            .expect_err("unsupported triple must be rejected");
        assert!(err.contains("riscv64-unknown-linux-gnu"), "error: {err}");
        assert!(
            err.contains("x86_64-unknown-linux-gnu"),
            "error lists supported triples: {err}"
        );
        assert!(validate_python_triple("", "").is_err());
    }

    #[test]
    fn materialize_python_container_writes_canonical_and_removes_strays() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dest_dir = std::env::temp_dir().join(format!(
            "docker-embed-python-container-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dest_dir);
        // Pre-existing damage: a CRLF Dockerfile, a
        // stray file, and a stray directory tree.
        fs::create_dir_all(dest_dir.join("junk/nested")).expect("create stray dir");
        fs::write(dest_dir.join("Dockerfile"), b"stale\r\ncontent\r\n").expect("write stale");
        fs::write(dest_dir.join("stray.txt"), b"stray").expect("write stray");
        fs::write(dest_dir.join("junk/nested/inner.txt"), b"inner").expect("write inner");

        let dest = materialize_python_container(&dest_dir).expect("materialize");
        assert_eq!(dest, dest_dir.join("Dockerfile"));

        let written = fs::read(&dest).expect("read materialized Dockerfile");
        let canonical: Vec<u8> = LineEnding::normalize(CONTAINER_DOCKERFILE).into_bytes();
        assert_eq!(written, canonical, "Dockerfile must be LF-canonical");
        assert!(!written.contains(&b'\r'), "no CR bytes may remain");

        let mut names: Vec<std::ffi::OsString> = fs::read_dir(&dest_dir)
            .expect("read dest dir")
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                std::ffi::OsString::from("Dockerfile"),
                std::ffi::OsString::from("setup.oxfile")
            ]
        );
        let written_setup = fs::read(dest_dir.join("setup.oxfile")).expect("read setup.oxfile");
        let canonical_setup: Vec<u8> = LineEnding::normalize(CONTAINER_SETUP_OXFILE).into_bytes();
        assert_eq!(
            written_setup, canonical_setup,
            "setup.oxfile must be LF-canonical"
        );

        // Idempotent: a second run leaves the same file.
        materialize_python_container(&dest_dir).expect("materialize again");
        assert_eq!(fs::read(&dest).expect("re-read"), canonical);

        let _ = fs::remove_dir_all(&dest_dir);
    }
}
