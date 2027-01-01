use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use clap::Parser;
use docker_embed::docker_embed;
use docker_embed::endpoints::{
    EndpointArgs, ExposedEndpoint, browser_url, ephemeral_loopback_port,
};
use docker_embed_extras::clap;
use docker_embed_python_interpreter_service::{PythonInterpreter, SpawnedExec, embed_python};

docker_embed! {
    name: Assets,
    context: "embedded-app",
    dest: "dist",
    out_dir: "container-artifacts/app",
    assert_contains: ("app.py", "HTTPServer"),
}

// Py313: embedded CPython
//   Version:  3.13.18 (build 20261215)
//   Packages: orjson, msgpack (the wheels app.py uses)
//   SHA-256:  per-triple digests below; bump together
//             with version/build
//   Slot:     sibling of Assets; never nest inside it
//             (embeds gather recursively)
embed_python! {
    name: Py313,
    version: "3.13.18",
    build: "20261215",
    packages: ["orjson==3.13.0", "msgpack==1.2.4"],
    // Test variant (debug/test builds): keeps the
    // tests/test directories the release slot prunes;
    // only bytecode caches still go. The variant marker
    // gives it a distinct slot, so prebuild stages both
    // variants end to end.
    test_exclude: ["**/__pycache__"],
    // SHA-256 digests: how to get them
    //   1. List the release assets (no download):
    //        curl -fsSL "https://api.github.com/repos/astral-sh/python-build-standalone/releases/tags/<build>" \
    //          | jq -r '.assets[] | select(.name | test("install_only_stripped") and (test("freethreaded") | not)) | "\(.name)\t\(.digest)"'
    //   2. Find `cpython-<version>+<build>-<triple>-install_only_stripped.tar.gz`
    //      (your version; ignore `-freethreaded-` assets).
    //   3. Copy the hex after `sha256:` on that line.
    //   Alternative: download the asset and hash it
    //        curl -fsSL <asset-url> | sha256sum        (Linux)
    //        curl -fsSL <asset-url> | shasum -a 256    (macOS)
    sha256: {
        "aarch64-unknown-linux-gnu":     "6ba18019c976442543df14609e3c8d32943a85dff417900cea3fc9290a61748d",
        "armv7-unknown-linux-gnueabihf": "09432f6361955c30a31d7c2b0444f5c521f521721f1d4b78aa7de35729a6c392",
        "x86_64-unknown-linux-gnu":      "ff74eb4cbfedf13968cb04545b4626bbcd1c05bf976f7dbaa625cb5143ef44b7",

        "aarch64-unknown-linux-musl":    "4e693dc43ad086c61369faea8cb04d71fd146bf0b1b886a65f74ad26910046a8",
        "x86_64-unknown-linux-musl":     "f093e613b828749f8c2bfc7eee4196a0bb1f45604f505d98a48ebe1d4d536f1d",

        "aarch64-apple-darwin":          "d48c41b0e03bb060c3a87e18b00e4b1947671fb0286fa6c9066e1637f40c82c8",
        "x86_64-apple-darwin":           "f42a1c210e73a27dcbecb5bafc0ef6733b5d9f2606c73fc714ecef3e3428cfc0",

        "aarch64-pc-windows-msvc":       "5c4f730b340221d5513ca9f6490d85e987b7ea295287534bd03a5b4712e0b6db",
        "x86_64-pc-windows-msvc":        "8eeb270d51cc9cd544cb6c314719f170b251859b61016ec7915494d016ef5932",
    },
}

/// Runner endpoint flags are the shared
/// `docker_embed::endpoints::EndpointArgs` interface every
/// serving binary flattens in; everything after `--`
/// forwards verbatim to app.py. The runner's reserved
/// internal port (when mapped) travels as app.py's own
/// `--internal-port` flag (or `$APP_PORT`), never by
/// rewriting the forwarded `argv`, so user argument
/// positions do not shift with `-p`.
#[derive(Parser)]
#[command(version, about = "Serve the embedded Python HTTP app")]
struct Args {
    #[command(flatten)]
    endpoints: EndpointArgs,

    /// Arguments forwarded to app.py; must follow `--`
    /// (`last = true`), so unknown flags fail clap parsing
    /// instead of being silently swallowed into `forwarded`
    #[arg(last = true, allow_hyphen_values = true)]
    forwarded: Vec<String>,
}

/// Kills and reaps the spawned server on drop (early
/// return or panic), before the interpreter handle drops
/// its temp tree: on Windows the still-running
/// `python.exe` would otherwise hold locks on the tree's
/// `.exe`/`.dll`/`.pyd` files and orphan the process.
struct ServerGuard(SpawnedExec);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Print whatever the child has captured so far (stdout
/// to stdout, stderr to stderr). Used on every
/// `wait_for_child_accepting` failure path (early exit
/// and deadline alike), so the guard's kill on return
/// never discards the diagnostics that explain the failure.
fn dump_child_output(child: &mut SpawnedExec) {
    if let Ok(stdout) = child.stdout_string()
        && !stdout.is_empty()
    {
        print!("{stdout}");
        let _ = std::io::stdout().flush();
    }
    if let Ok(stderr) = child.stderr_string()
        && !stderr.is_empty()
    {
        eprint!("{stderr}");
        let _ = std::io::stderr().flush();
    }
}

/// The not-yet-shown tail of a freshly read capture
/// snapshot, advancing `shown` to the snapshot's end.
///
/// `shown` is a byte offset into the *previous* snapshot,
/// and snapshots are lossily decoded from a growing file:
/// a multi-byte character split across flushes renders as
/// replacement character(s) first (3 bytes each) and then
/// resolves to its true, possibly shorter, encoding, so
/// the old offset can land mid-character or past the new
/// snapshot's end. Flooring to a char boundary (and
/// realigning when the snapshot shrank) keeps the slice
/// panic-free (at worst a character prints twice).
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

/// Poll `target` until it accepts, the child exits early
/// (fail at once, surfacing its captured output instead
/// of burning the whole timeout on a crashed interpreter),
/// or the deadline passes (likewise surfacing captured
/// output before the caller kills the hung child).
fn wait_for_child_accepting(
    child: &mut SpawnedExec,
    target: SocketAddr,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait().is_some() {
            dump_child_output(child);
            return false;
        }
        if TcpStream::connect_timeout(&target, Duration::from_millis(100)).is_ok() {
            return true;
        }
        if Instant::now() >= deadline {
            dump_child_output(child);
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn main() -> std::process::ExitCode {
    let args = Args::parse();
    // Runner binds first (fail fast on EADDRINUSE and on
    // any inner this binary does not expose), exactly the
    // declared mappings; with none, app.py keeps its own
    // default bind below.
    let exposed = [ExposedEndpoint::named(5000, "web")];
    let bound = match args.endpoints.bind_exposed(&exposed, None) {
        Ok(bound) => bound,
        Err(err) => {
            eprintln!("failed to bind endpoint mapping: {err}");
            return std::process::ExitCode::FAILURE;
        }
    };

    let python = match PythonInterpreter::instantiate::<Py313>() {
        Ok(python) => python,
        Err(err) => {
            eprintln!("failed to instantiate the embedded Python interpreter: {err}");
            return std::process::ExitCode::FAILURE;
        }
    };
    println!("embedded Python tree: {}", python.root().display());

    let Some(script) = Assets::get("dist/app.py") else {
        eprintln!("embedded app script (dist/app.py) is missing");
        return std::process::ExitCode::FAILURE;
    };
    let app_path = python.root().join("app.py");
    if let Err(err) = std::fs::write(&app_path, &script.data) {
        eprintln!("failed to write the app script: {err}");
        return std::process::ExitCode::FAILURE;
    }

    // Mapped: app.py binds a host-reserved internal
    // loopback port and the runner forwards its claimed
    // sockets to it. The port reaches app.py as its own
    // reserved `--internal-port` flag, ahead of the
    // forwarded args (whose positions therefore never
    // shift). Unmapped: args forward untouched and app.py
    // binds its default port.
    let mut spawn_args = args.forwarded;
    let internal_addr = if !bound.is_empty() {
        match ephemeral_loopback_port() {
            Ok(port) => {
                spawn_args.insert(0, format!("--internal-port={port}"));
                Some(SocketAddr::from(([127, 0, 0, 1], port)))
            }
            Err(err) => {
                eprintln!("failed to reserve an internal port: {err}");
                return std::process::ExitCode::FAILURE;
            }
        }
    } else {
        None
    };
    // Guarded from birth: every early return below drops
    // the guard (kill + reap) before `python` drops its
    // temp tree.
    let mut server = ServerGuard(match python.spawn(&app_path, &spawn_args) {
        Ok(child) => child,
        Err(err) => {
            eprintln!("failed to run the embedded Python interpreter: {err}");
            return std::process::ExitCode::FAILURE;
        }
    });
    if let Some(target) = internal_addr {
        // Proxying starts only once app.py accepts, so the
        // first user connection is not refused while the
        // interpreter is still starting. An early app.py
        // exit fails here immediately with its stderr.
        if !wait_for_child_accepting(&mut server.0, target, Duration::from_secs(10)) {
            eprintln!("embedded Python did not start accepting on {target}");
            return std::process::ExitCode::FAILURE;
        }
        for endpoint in bound.endpoints() {
            println!(
                "mapped {} -> internal {target} (embedded Python)",
                browser_url(endpoint.addr())
            );
            endpoint.start_proxy(target);
        }
    }

    // The script is a long-lived server whose output is captured
    // to temp files by the spawn: drain whatever new lines have
    // landed so its prints stay visible while it runs.
    let mut shown_out = 0usize;
    let mut shown_err = 0usize;
    loop {
        if let Ok(text) = server.0.stdout_string() {
            let tail = fresh_tail(&text, &mut shown_out);
            if !tail.is_empty() {
                print!("{tail}");
                let _ = std::io::stdout().flush();
            }
        }
        if let Ok(text) = server.0.stderr_string() {
            let tail = fresh_tail(&text, &mut shown_err);
            if !tail.is_empty() {
                eprint!("{tail}");
                let _ = std::io::stderr().flush();
            }
        }
        if let Some(code) = server.0.try_wait() {
            return std::process::ExitCode::from(code as u8);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use docker_embed::endpoints::wait_until_accepting;
    // `ServerGuard` (production, above) kills and reaps
    // spawned servers on drop, exactly as on the `main` path.

    #[test]
    fn fresh_tail_never_panics_on_shifted_boundaries() {
        let mut shown = 0usize;
        assert_eq!(fresh_tail("hello", &mut shown), "hello");
        assert_eq!(shown, 5);
        assert_eq!(fresh_tail("hello world", &mut shown), " world");
        // Offset inside a multi-byte character: floors to
        // its start (reprinting it) instead of panicking.
        let mut shown = 2usize; // inside "é" (bytes 1..3)
        assert_eq!(fresh_tail("aé b", &mut shown), "é b");
        assert_eq!(shown, "aé b".len());
        // Snapshot shrank below the offset (a lossy-decoded
        // split character resolving shorter): realigns to
        // the current end, then resumes from there.
        let mut shown = 10usize;
        assert_eq!(fresh_tail("ab", &mut shown), "");
        assert_eq!(shown, 2);
        assert_eq!(fresh_tail("abcd", &mut shown), "cd");
    }

    #[test]
    fn unknown_flags_before_separator_are_rejected() {
        // `last = true` on `forwarded`: a flag token
        // before `--` is a clap error, not a forwarded arg.
        assert!(
            Args::try_parse_from(["prog", "--bogus"]).is_err(),
            "unknown flag before -- must fail parsing"
        );
        assert!(
            Args::try_parse_from(["prog", "-p", "0:web", "--bogus"]).is_err(),
            "unknown flag after valid flags must fail parsing"
        );
    }

    #[test]
    fn forwarded_args_after_separator_are_kept_verbatim() {
        let args = Args::try_parse_from(["prog", "-p", "0:web", "--", "--bogus", "-x", "plain"])
            .expect("parse with separator");
        assert_eq!(args.forwarded, ["--bogus", "-x", "plain"]);
        let bare = Args::try_parse_from(["prog", "--", "--help"]).expect("parse -- --help");
        assert_eq!(bare.forwarded, ["--help"]);
    }

    #[test]
    fn wait_for_child_accepting_times_out_on_hung_child() {
        // A script that prints and then sleeps forever:
        // the wait must return false at its deadline
        // (dumping captured output on the way) instead
        // of blocking, and must leave the child running
        // for the guard to kill.
        let python = PythonInterpreter::instantiate::<Py313>().expect("instantiate Py313");
        let script = python.root().join("hung.py");
        std::fs::write(
            &script,
            "import time\nprint('starting', flush=True)\ntime.sleep(60)\n",
        )
        .expect("write hung script");
        let mut server = ServerGuard(python.spawn(&script, &[]).expect("spawn hung script"));
        let dead_port = ephemeral_loopback_port().expect("reserve dead port");
        let target = SocketAddr::from(([127, 0, 0, 1], dead_port));
        let started = Instant::now();
        let accepted = wait_for_child_accepting(&mut server.0, target, Duration::from_millis(500));
        assert!(!accepted, "hung child on a dead port must time out");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "timeout must fire at the deadline, took {:?}",
            started.elapsed()
        );
        assert!(
            server.0.try_wait().is_none(),
            "hung child is still running after the timeout"
        );
        drop(server);
    }

    #[test]
    fn embedded_python_runs_a_script() {
        let python = PythonInterpreter::instantiate::<Py313>().expect("instantiate Py313");
        let script = python.root().join("version.py");
        std::fs::write(
            &script,
            concat!(
                "import sys\n",
                "from pathlib import Path\n",
                "import msgpack, msgpack._cmsgpack, orjson\n",
                "prefix = Path(sys.prefix).resolve()\n",
                "print(sys.version)\n",
                "print('prefix=' + str(prefix))\n",
                "print('no_user_site=' + str(sys.flags.no_user_site))\n",
                "for mod in (orjson, msgpack._cmsgpack):\n",
                "    loaded = Path(mod.__file__).resolve()\n",
                "    print(mod.__name__ + '=' + str(loaded))\n",
                "    assert loaded.is_relative_to(prefix), (\n",
                "        mod.__name__ + ' loaded from ' + str(loaded)\n",
                "        + ', outside embedded prefix ' + str(prefix)\n",
                "    )\n",
                "assert sys.flags.no_user_site, 'user site-packages not disabled'\n",
                "print(orjson.loads(b'{\"wheel\": true}'))\n",
                "print(msgpack.unpackb(msgpack.packb({'wheel': 2})))\n",
            ),
        )
        .expect("write script");
        let mut output = python.run(&script, &[]).expect("run script");
        let stdout = output.stdout_string().expect("stdout");
        let stderr = output.stderr_string().unwrap_or_default();
        assert_eq!(output.exit_code, 0, "{stderr}");
        assert!(stdout.contains("3.13.18"), "wrong version ran: {stdout}");
        assert!(
            stdout.contains("{'wheel': True}"),
            "bundled orjson wheel did not import/run: {stdout}"
        );
        assert!(
            stdout.contains("{'wheel': 2}"),
            "bundled msgpack wheel did not import/run: {stdout}"
        );
        assert!(
            stdout.contains("no_user_site=1"),
            "user site-packages not disabled in embedded interpreter: {stdout}"
        );
    }

    fn http_exchange(port: u16, request: &[u8]) -> String {
        use std::io::Read;
        use std::net::TcpStream;

        let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).expect("connect to app");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("write timeout");
        stream.write_all(request).expect("send request");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read response");
        response
    }

    #[test]
    fn embedded_app_uses_bundled_wheels() {
        let python = PythonInterpreter::instantiate::<Py313>().expect("instantiate Py313");
        let script = Assets::get("dist/app.py").expect("embedded app.py");
        let app_path = python.root().join("app.py");
        std::fs::write(&app_path, &script.data).expect("write app.py");

        // Runner-owned external socket (the `-p 0:web`
        // equivalent): bound here on an OS-assigned
        // loopback port, forwarded to app.py's reserved
        // internal port. Nothing touches app.py's default
        // 5000 (bound by macOS AirPlay Receiver).
        let endpoint_args =
            EndpointArgs::try_parse_from(["prog", "-p", "0:web"]).expect("parse -p 0:web");
        let bound = endpoint_args
            .bind_exposed(&[ExposedEndpoint::named(5000, "web")], None)
            .expect("bind mappings");
        let internal_port = ephemeral_loopback_port().expect("reserve internal port");
        let target = SocketAddr::from(([127, 0, 0, 1], internal_port));

        let server = ServerGuard(
            python
                .spawn(&app_path, &[format!("--internal-port={internal_port}")])
                .expect("spawn app"),
        );
        assert!(
            wait_until_accepting(target, Duration::from_secs(15)),
            "app did not start serving: {}",
            server.0.stderr_string().unwrap_or_default()
        );
        bound
            .primary()
            .expect("primary endpoint")
            .start_proxy(target);
        let port = bound.addr().expect("outer addr").port();

        // orjson's compact separators have no spaces; stdlib json
        // would produce {"ok": true} instead. Both exchanges go
        // to the runner-bound outer port, through the proxy.
        let health = http_exchange(
            port,
            b"GET /healthz HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        );
        assert!(
            health.contains("{\"ok\":true}"),
            "app response is not orjson output: {health}"
        );

        // Hand-encoded MessagePack for {"wheel": 2}: a one-entry
        // map (0x81), the fixstr key "wheel" (0xa5), then 2 (0x02).
        // The app can only echo this object back by decoding the
        // body with msgpack.
        let mut body = vec![0x81, 0xa5];
        body.extend_from_slice(b"wheel");
        body.push(0x02);
        let mut request = format!(
            "POST /msgpack HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/msgpack\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        request.extend_from_slice(&body);
        let echo = http_exchange(port, &request);
        assert!(
            echo.contains("{\"format\":\"msgpack\",\"received\":{\"wheel\":2}}"),
            "app did not msgpack-decode and echo the body: {echo}"
        );

        // Bad, negative, and oversized Content-Length
        // values are refused before any body is read:
        // 400 for unparseable/negative, 413 above the
        // 1 MiB cap. No body bytes are sent or needed.
        for (length, status, needle) in [
            ("not-a-number", "400", "invalid Content-Length"),
            ("-5", "400", "invalid Content-Length"),
            ("1048577", "413", "request body too large"),
        ] {
            let request = format!(
                "POST /msgpack HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/msgpack\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
            );
            let response = http_exchange(port, request.as_bytes());
            assert!(
                response.contains(status),
                "Content-Length {length} must answer {status}: {response}"
            );
            assert!(
                response.contains(needle),
                "Content-Length {length} must answer {needle}: {response}"
            );
        }

        // Reap the server before the interpreter's temp tree
        // is removed (ServerGuard also runs on panic).
        drop(server);
    }

    #[test]
    fn python_test_files_pass_under_embedded_interpreter() {
        // Each listed file in embedded-app/tests/ is a
        // standalone unittest entry point. The test copies
        // it into the extracted interpreter tree beside the
        // embedded app.py and runs it there with the tree's
        // own Python: a failing Python assert exits nonzero,
        // which the exit-code assert turns into a Rust
        // failure. Adding a Python test file is one list
        // entry (and one file in embedded-app/tests/, which
        // .dockerignore keeps out of the shipped asset).
        const TEST_FILES: &[&str] = &["test_app.py", "test_msgpack.py"];
        let python = PythonInterpreter::instantiate::<Py313>().expect("instantiate Py313");
        let app_py = Assets::get("dist/app.py").expect("embedded app.py");
        std::fs::write(python.root().join("app.py"), &app_py.data).expect("write app.py");
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for name in TEST_FILES {
            let source = std::fs::read_to_string(manifest.join("embedded-app/tests").join(name))
                .unwrap_or_else(|err| panic!("read python test {name}: {err}"));
            let test_path = python.root().join(name);
            std::fs::write(&test_path, source).expect("write python test into tree");
            let mut output = python.run(&test_path, &[]).expect("run python test");
            let stdout = output.stdout_string().expect("stdout");
            let stderr = output.stderr_string().unwrap_or_default();
            assert_eq!(
                output.exit_code, 0,
                "python test {name} failed:\n{stdout}\n{stderr}"
            );
            assert!(
                stderr.contains("OK"),
                "python test {name} did not report OK:\n{stderr}"
            );
        }
    }
}
