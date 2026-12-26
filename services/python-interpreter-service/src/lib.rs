//! Embedded Python interpreter instantiation, host-side.
//!
//! This crate runs on the host: it takes a bare CPython install
//! tree (interpreter + stdlib, stripped) packed as one tarball,
//! extracts it to a fresh temp directory, and
//! [`PythonInterpreter::spawn`] / [`PythonInterpreter::run`]
//! execute scripts with it through OxDock DSL programs, with
//! `PYTHONHOME` pointing at the extracted tree. Dropping the
//! handle deletes the tree. No
//! container runs at runtime, and this crate contains no
//! container or embedded interpreter of its own: the caller
//! embeds the tarball in their binary (for example with
//! `docker_embed!` over a container that fetches a
//! [python-build-standalone] distribution for the host triple,
//! as the python example does) and passes its bytes to
//! [`PythonInterpreter::instantiate`].
//!
//! The tarball format is an install tree root (`bin/`, `lib/`,
//! `include/` on Unix; `python.exe`, `Lib/` on Windows), as
//! repacked from a python-build-standalone
//! `install_only_stripped` archive without its top-level
//! directory. Apps layer their own site-packages on top via
//! `PYTHONPATH`, or supply a fuller tree in the same format.
//! The extracted interpreter is a binary for its target
//! platform: run it on a matching host (same OS, libc, and CPU
//! architecture).
//!
//! [python-build-standalone]: https://github.com/astral-sh/python-build-standalone

use std::fs;
use std::io::{self, Cursor};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use docker_embed_extras::oxdock::{
    ExecOutput, GuardedPath, SpawnedExec, oxdock_exec, oxdock_spawn,
};
use docker_embed_extras::{flate2, tar};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// An extracted Python interpreter tree in a temp directory, deleted
/// on drop. See the crate docs for the tarball format it expects.
pub struct PythonInterpreter {
    root: PathBuf,
    python: PathBuf,
}

impl PythonInterpreter {
    /// Instantiate an interpreter from a gzipped tarball of a
    /// bare CPython install tree (see the crate docs for the
    /// format): extract to a fresh temp directory and locate the
    /// interpreter (`bin/python`, falling back to `bin/python3`,
    /// or `python.exe` on Windows layouts). Entries escaping the
    /// extraction root are rejected, and a failed extraction
    /// cleans up after itself. Only instantiate tarballs from
    /// trusted builds (for example your own container build).
    pub fn instantiate(tarball: &[u8]) -> io::Result<Self> {
        let root = std::env::temp_dir().join(format!(
            "docker-embed-python-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let extracted = (|| {
            fs::create_dir_all(&root)?;
            let decoder = flate2::read::GzDecoder::new(Cursor::new(tarball));
            let mut archive = tar::Archive::new(decoder);
            for entry in archive.entries()? {
                let mut entry = entry?;
                let rel = entry.path()?.into_owned();
                if rel.is_absolute() || rel.components().any(|c| matches!(c, Component::ParentDir))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("tarball entry escapes the install tree: {}", rel.display()),
                    ));
                }
                entry.unpack_in(&root)?;
            }
            let python = ["bin/python", "bin/python3", "python.exe"]
                .into_iter()
                .map(|rel| root.join(rel))
                .find(|candidate| candidate.exists())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "tarball contains no Python interpreter (bin/python, bin/python3, or python.exe)",
                    )
                })?;
            Ok(Self {
                root: root.clone(),
                python,
            })
        })();
        match extracted {
            Ok(interpreter) => Ok(interpreter),
            Err(err) => {
                let _ = fs::remove_dir_all(&root);
                Err(err)
            }
        }
    }

    /// The extraction directory (the interpreter's `PYTHONHOME`):
    /// write app scripts here or alongside site-packages.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Path to the interpreter executable.
    pub fn python(&self) -> &Path {
        &self.python
    }

    /// Run `script` with the interpreter to completion through an
    /// OxDock DSL program (`oxdock_exec!`): `PYTHONHOME` is the
    /// extracted tree (so the bundled stdlib resolves), user
    /// site-packages and bytecode writes are disabled, and `args`
    /// become the script's argv after `--`. Output is captured in
    /// the returned [`ExecOutput`]; nonzero script exits return
    /// `Ok` with the exit code set.
    pub fn run(&self, script: &Path, args: &[String]) -> Result<ExecOutput, String> {
        let root = self.guarded_root()?;
        oxdock_exec!(&root, args: self.script_args(script, args), {
            IMPORT [STD];
            TYPE STRINGS = LIST<STRING>;
            TYPE FLAGS = MAP<python: STRING, home: STRING, script: STRING>;
            TYPE PARSED = MAP<flags: FLAGS, positionals?: STRINGS>;
            WORKSPACE LOCAL;
            LET $parsed: PARSED = PARSE_ARGS(ARGV());
            LET $flags: FLAGS = $parsed.flags;
            ENV PYTHONHOME={{ $flags.home }};
            ENV PYTHONNOUSERSITE=1;
            ENV PYTHONDONTWRITEBYTECODE=1;
            LET $tail: STRINGS = GET($parsed, "positionals", []);
            RUN ["{{ $flags.python }}", "{{ $flags.script }}", $tail];
        })
        .map_err(|err| err.to_string())
    }

    /// Spawn `script` with the interpreter as a long-lived OxDock
    /// DSL run (`oxdock_spawn!`), with the same env and argv
    /// staging as [`PythonInterpreter::run`]. Poll the handle with
    /// `try_wait`, read live output via its capture accessors,
    /// and `kill` or drop it to terminate the script.
    pub fn spawn(&self, script: &Path, args: &[String]) -> Result<SpawnedExec, String> {
        let root = self.guarded_root()?;
        oxdock_spawn!(&root, args: self.script_args(script, args), {
            IMPORT [STD];
            TYPE STRINGS = LIST<STRING>;
            TYPE FLAGS = MAP<python: STRING, home: STRING, script: STRING>;
            TYPE PARSED = MAP<flags: FLAGS, positionals?: STRINGS>;
            WORKSPACE LOCAL;
            LET $parsed: PARSED = PARSE_ARGS(ARGV());
            LET $flags: FLAGS = $parsed.flags;
            ENV PYTHONHOME={{ $flags.home }};
            ENV PYTHONNOUSERSITE=1;
            ENV PYTHONDONTWRITEBYTECODE=1;
            LET $tail: STRINGS = GET($parsed, "positionals", []);
            RUN ["{{ $flags.python }}", "{{ $flags.script }}", $tail];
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
            format!("--python={}", self.python.display()),
            format!("--home={}", self.root.display()),
            format!("--script={}", script.display()),
            "--".to_string(),
        ];
        staged.extend(args.iter().cloned());
        staged
    }
}

impl Drop for PythonInterpreter {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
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
        let interpreter = PythonInterpreter::instantiate(&tarball).expect("instantiate");
        assert_eq!(interpreter.python(), interpreter.root().join("bin/python"));
        assert_eq!(
            fs::read(interpreter.python()).expect("read python"),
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

    #[test]
    fn instantiate_finds_windows_python_exe() {
        let tarball = tarball_with(&[("python.exe", b"fake")]);
        let interpreter = PythonInterpreter::instantiate(&tarball).expect("instantiate");
        assert_eq!(interpreter.python(), interpreter.root().join("python.exe"));
    }

    #[test]
    fn instantiate_falls_back_to_python3() {
        let tarball = tarball_with(&[("bin/python3", b"fake")]);
        let interpreter = PythonInterpreter::instantiate(&tarball).expect("instantiate");
        assert_eq!(interpreter.python(), interpreter.root().join("bin/python3"));
    }

    #[test]
    fn instantiate_rejects_missing_interpreter() {
        let tarball = tarball_with(&[("lib/app.py", b"pass")]);
        assert!(PythonInterpreter::instantiate(&tarball).is_err());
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

    #[test]
    fn instantiate_rejects_parent_escaping_entries() {
        let tarball = raw_tar_gz(&[("../evil", b"x"), ("bin/python", b"fake")]);
        assert!(PythonInterpreter::instantiate(&tarball).is_err());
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
        let interpreter = PythonInterpreter::instantiate(&tarball).expect("instantiate");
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
}
