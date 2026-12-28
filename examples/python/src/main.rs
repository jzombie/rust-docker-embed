use std::io::Write;
use std::net::SocketAddr;
use std::time::Duration;

use clap::Parser;
use docker_embed::docker_embed;
use docker_embed::endpoints::{
    EndpointArgs, ExposedEndpoint, ephemeral_loopback_port, wait_until_accepting,
};
use docker_embed_extras::clap;
use docker_embed_python_interpreter_service::{PythonInterpreter, embed_python};

docker_embed! {
    name: Assets,
    context: "embedded-app",
    dest: "dist",
    out_dir: "container-artifacts/app",
    assert_contains: ("app.py", "HTTPServer"),
}

// The Python version compiled into this binary: the
// version/build fields below are the switch. Change
// them (to a version/build that exists in that
// python-build-standalone release series) and rebuild.
// packages bundles third-party compiled wheels
// (orjson, msgpack) that app.py actually uses: orjson
// serializes every response, msgpack decodes the
// /msgpack POST body. The tests below prove both run
// inside the app: a wrong-platform wheel fails the
// import (or the request). Delete the packages field
// (and those calls) for a stdlib-only tree.
// Its staging slot (derived from name/version/build by
// the macro) is a sibling of Assets' slot, not nested
// inside it: embeds gather recursively, so nesting would
// sweep this tarball into Assets as well.
embed_python! {
    name: Py313,
    version: "3.13.18",
    build: "20261215",
    packages: ["orjson==3.13.0", "msgpack==1.2.4"],
}

/// Runner endpoint flags are the shared
/// `docker_embed::endpoints::EndpointArgs` interface every
/// serving binary flattens in; everything else forwards
/// to app.py (whose `argv[1]`, when present, is its port).
#[derive(Parser)]
#[command(version, about = "Serve the embedded Python HTTP app")]
struct Args {
    #[command(flatten)]
    endpoints: EndpointArgs,

    /// Arguments forwarded to app.py after the endpoint flags
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    forwarded: Vec<String>,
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
    // loopback port (argv[1]) and the runner forwards its
    // claimed sockets to it. Unmapped: args forward
    // untouched and app.py binds its default port.
    let mut spawn_args = args.forwarded;
    let internal_addr = if bound.primary().is_some() {
        match ephemeral_loopback_port() {
            Ok(port) => {
                spawn_args.insert(0, port.to_string());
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
    let mut child = match python.spawn(&app_path, &spawn_args) {
        Ok(child) => child,
        Err(err) => {
            eprintln!("failed to run the embedded Python interpreter: {err}");
            return std::process::ExitCode::FAILURE;
        }
    };
    if let Some(target) = internal_addr {
        // Proxying starts only once app.py accepts, so the
        // first user connection is not refused while the
        // interpreter is still starting.
        if !wait_until_accepting(target, Duration::from_secs(10)) {
            eprintln!("embedded Python did not start accepting on {target}");
            return std::process::ExitCode::FAILURE;
        }
        for endpoint in bound.endpoints() {
            println!(
                "mapped http://{} -> internal {target} (embedded Python)",
                endpoint.addr()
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
        if let Ok(text) = child.stdout_string()
            && text.len() > shown_out
        {
            print!("{}", &text[shown_out..]);
            let _ = std::io::stdout().flush();
            shown_out = text.len();
        }
        if let Ok(text) = child.stderr_string()
            && text.len() > shown_err
        {
            eprint!("{}", &text[shown_err..]);
            let _ = std::io::stderr().flush();
            shown_err = text.len();
        }
        if let Some(code) = child.try_wait() {
            return std::process::ExitCode::from(code as u8);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use docker_embed_python_interpreter_service::SpawnedExec;

    // Kills and reaps the spawned server on drop (panic or
    // normal return), before the interpreter's temp tree is
    // removed.
    struct ServerGuard(SpawnedExec);

    impl Drop for ServerGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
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
                .spawn(&app_path, &[internal_port.to_string()])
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

        // Reap the server before the interpreter's temp tree
        // is removed (ServerGuard also runs on panic).
        drop(server);
    }
}
