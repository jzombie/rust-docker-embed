#![doc = include_str!("../README.md")]
//! Embedded Python interpreter, instantiated on the host.
//!
//! This crate owns the interpreter: its container fetches a
//! [python-build-standalone] distribution for the host triple at
//! compile time and embeds it via `docker_embed!` below, so
//! callers embed only their app code and hand this crate
//! nothing. At runtime [`PythonInterpreter::instantiate`]
//! extracts the embedded tarball to a fresh temp directory, and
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

use docker_embed::docker_embed;
use docker_embed_extras::oxdock::{
    ExecOutput, GuardedPath, GuardedTempDir, SpawnedExec, command_path, oxdock_spawn,
};

// The interpreter this crate owns: the container fetches the
// CPython distribution to embed, from python-build-standalone.
// The version pair is the switch: change it (to a version/build
// that exists in that release series) and rebuild.
// PYTHON_TRIPLE is the host triple, injected by build.rs; the
// tarball is platform-specific, so it stages under a per-triple
// subdir of container-artifacts rather than one shared slot.
docker_embed! {
    name: InterpreterAssets,
    context: "container",
    dest: "dist",
    out_dir: "container-artifacts/{{ env:OXDOCK_PYTHON_TRIPLE }}",
    build_args: [
        "PYTHON_VERSION=3.13.18",
        "PYTHON_BUILD=20261215",
        "PYTHON_TRIPLE={{ env:OXDOCK_PYTHON_TRIPLE }}",
    ],
    inherit_env: [OXDOCK_PYTHON_TRIPLE],
}
#[cfg(test)]
use docker_embed_extras::{flate2, tar};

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

impl PythonInterpreter {
    /// Instantiate this crate's embedded interpreter: extract
    /// the embedded CPython tarball (see the crate docs for the
    /// format) to a fresh temp directory. Locating the
    /// interpreter executable in the tree happens in the DSL
    /// program at run/spawn time.
    pub fn instantiate() -> io::Result<Self> {
        let Some(tarball) = InterpreterAssets::get("dist/python.tar.gz") else {
            return Err(io::Error::other(
                "embedded Python tarball (dist/python.tar.gz) is missing",
            ));
        };
        Self::instantiate_tarball(&tarball.data)
    }

    /// Instantiate from gzipped tarball bytes: stage the bytes
    /// in a fresh temp directory and extract them there through
    /// an OxDock DSL program (`UNARCHIVE`, which meters
    /// expansion and fails closed on escaping paths and unsafe
    /// symlink targets). A failed extraction cleans up after
    /// itself. Only instantiate tarballs from trusted builds
    /// (for example your own container build).
    fn instantiate_tarball(tarball: &[u8]) -> io::Result<Self> {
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
            if let Ok(text) = extraction.stderr_string()
                && text.len() > shown
            {
                eprint!("{}", &text[shown..]);
                let _ = std::io::stderr().flush();
                shown = text.len();
            }
            if extraction.try_wait().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let mut output = extraction.wait();
        if let Ok(text) = output.stderr_string()
            && text.len() > shown
        {
            eprint!("{}", &text[shown..]);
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
        // One DSL program total (in `spawn` below); blocking
        // completion is spawn + wait, same captured output.
        Ok(self.spawn(script, args)?.wait())
    }

    /// Spawn `script` with the interpreter as a long-lived OxDock
    /// DSL run, with the same interpreter
    /// location, env, and argv staging as
    /// [`PythonInterpreter::run`]. Poll the handle with
    /// `try_wait`, read live output via its capture accessors,
    /// and `kill` or drop it to terminate the script.
    pub fn spawn(&self, script: &Path, args: &[String]) -> Result<SpawnedExec, String> {
        let root = self.guarded_root()?;
        oxdock_spawn!(&root, args: self.script_args(script, args), {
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
        })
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
        let interpreter = PythonInterpreter::instantiate_tarball(&tarball).expect("instantiate");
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
        let interpreter = PythonInterpreter::instantiate_tarball(&tarball).expect("instantiate");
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
        let interpreter = PythonInterpreter::instantiate_tarball(&tarball).expect("instantiate");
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
        let interpreter = PythonInterpreter::instantiate_tarball(&tarball).expect("instantiate");
        let shown = interpreter.root().display().to_string();
        assert!(
            !shown.starts_with(r"\\?\"),
            "root path should be plain, got {shown}"
        );
    }

    #[test]
    fn instantiate_rejects_parent_escaping_entries() {
        let tarball = raw_tar_gz(&[("../evil", b"x"), ("bin/python", b"fake")]);
        assert!(PythonInterpreter::instantiate_tarball(&tarball).is_err());
    }
}
