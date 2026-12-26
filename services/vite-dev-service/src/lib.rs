//! Automatic Vite dev-server support for debug builds.
//!
//! The caller owns the mode choice (typically `cfg!(debug_assertions)`):
//! release builds serve embedded assets, debug builds call [`start`] to
//! build and run the app's Dockerfile `build` stage directly with Docker,
//! then serve [`router`] as the fallback so HTTP and HMR WebSocket traffic
//! proxy to Vite while the caller's own routes (for example `/rpc`) stay
//! local. No Compose file and no separately started Vite process: the
//! binary manages the container for exactly as long as it runs. HTTP
//! serving itself stays with `docker-embed-tiny-http-service`: [`router`]
//! delegates to its generic proxy, and callers serve it with its
//! `serve_router` exactly like the embedded-assets router.
//!
//! The convention is deliberately small: the Dockerfile is
//! `<manifest_dir>/container/Dockerfile`, its `build` stage has the app in
//! `/app`, `npm run dev` starts Vite, and the frontend directory is
//! bind-mounted over `/app` for live reload.
//!
//! Container lifecycle is an OxDock DSL program (built with `oxdock!`,
//! values staged as script args and read back through `PARSE_ARGS`):
//! probe for the `docker` CLI, `docker build`, then `docker run`. The
//! runner blocks until the script ends, so [`start`] executes it on a
//! thread, polls the dev port for readiness, and surfaces early exits
//! over a channel; dropping the [`ViteDevServer`] runs a one-shot DSL
//! `docker rm -f -v` for the container and joins the runner thread.

use std::{
    net::TcpStream,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use axum::Router;
use oxdock::{ExecIo, GuardedPath, oxdock, oxdock_parser, run_steps_with_lazy_snapshot};

/// Default dev port: Vite listens on this inside the container, and
/// it is the default host port it is published on
/// (`ViteDevConfig::dev_port` overrides the host side).
pub const DEFAULT_DEV_PORT: u16 = 5173;

/// Configuration for [`start`].
///
/// `frontend_dir` is relative to `manifest_dir`. The remaining fields are
/// empty by default; chat-style apps use them for an additional named build
/// context (resolved relative to `manifest_dir`), tmpfs mounts inside the
/// container, and a shell prefix run before `npm run dev`.
pub struct ViteDevConfig<'a> {
    /// Caller package name; used to derive the image and container names.
    pub name: &'a str,
    /// Caller manifest directory (`env!("CARGO_MANIFEST_DIR")` at the call
    /// site).
    pub manifest_dir: &'a Path,
    /// Frontend directory relative to `manifest_dir`, bind-mounted at
    /// `/app` (for example `container` or `container/frontend`).
    pub frontend_dir: &'a Path,
    /// Public port the caller serves on; Vite's HMR client is pointed back
    /// here so upgrades arrive through [`router`].
    pub public_port: u16,
    /// Host port published for the Vite container.
    pub dev_port: u16,
    /// Optional extra `--build-context name=path`; `path` is resolved
    /// relative to `manifest_dir`.
    pub build_context: Option<(&'a str, &'a Path)>,
    /// Container paths backed by tmpfs (refreshed on every start).
    pub tmpfs: &'a [&'a str],
    /// Optional shell prefix executed before `exec npm run dev`.
    pub prepare: Option<&'a str>,
}

impl<'a> ViteDevConfig<'a> {
    pub fn new(
        name: &'a str,
        manifest_dir: &'a Path,
        frontend_dir: &'a Path,
        public_port: u16,
        dev_port: u16,
    ) -> Self {
        ViteDevConfig {
            name,
            manifest_dir,
            frontend_dir,
            public_port,
            dev_port,
            build_context: None,
            tmpfs: &[],
            prepare: None,
        }
    }
}

/// Handle to the background DSL runner thread driving the Vite dev
/// container. Dropping it removes the container and joins the thread.
pub struct ViteDevServer {
    container: String,
    manifest_dir: PathBuf,
    runner: Option<thread::JoinHandle<()>>,
}

/// Build the image and start its Vite dev server in a container.
pub fn start(config: &ViteDevConfig) -> Result<ViteDevServer, String> {
    if config.dev_port == config.public_port {
        return Err(format!(
            "dev port {} collides with the public port; pick a different dev port",
            config.dev_port
        ));
    }

    let context_dir = config.manifest_dir.join("container");
    let frontend_dir = config.manifest_dir.join(config.frontend_dir);
    if !context_dir.join("Dockerfile").is_file() || !frontend_dir.is_dir() {
        return Err(format!(
            "Vite frontend not found under {} (expected {} and {})",
            config.manifest_dir.display(),
            context_dir.join("Dockerfile").display(),
            frontend_dir.display()
        ));
    }

    let image = format!("{}-dev-frontend", config.name);
    // Unique per process: no stale container can collide by name, and
    // Drop removes exactly the container this run started.
    let container = format!("{image}-{}", std::process::id());
    let manifest_dir = config.manifest_dir.to_path_buf();

    let build_context = match config.build_context {
        Some((name, path)) => format!("{name}={}", config.manifest_dir.join(path).display()),
        None => String::new(),
    };
    let mut script_args: Vec<String> = vec![
        format!("--context={}", context_dir.display()),
        format!("--image={image}"),
        format!("--container={container}"),
        format!("--dev_port={}", config.dev_port),
        format!("--public_port={}", config.public_port),
        format!("--vite_port={DEFAULT_DEV_PORT}"),
        format!("--frontend={}", frontend_dir.display()),
        format!("--build_context={build_context}"),
        format!("--prepare={}", config.prepare.unwrap_or_default()),
        "--".to_string(),
    ];
    script_args.extend(config.tmpfs.iter().map(|dest| dest.to_string()));

    // The DSL program: probe, build, run. It blocks in `docker run`
    // until the container exits, so it executes on a thread; the
    // channel reports early failure (build error, run exit) here.
    let steps = oxdock! {
        IMPORT [STD];
        TYPE STRINGS = LIST<STRING>;
        TYPE FLAGS = MAP<context: STRING, image: STRING, container: STRING, dev_port: INT, public_port: INT, vite_port: INT, frontend: STRING, build_context?: STRING, prepare?: STRING>;
        TYPE PARSED = MAP<flags: FLAGS, positionals?: STRINGS>;
        WORKSPACE SYSTEM;
        LET $has_docker: BOOL = IS_EXEC("docker");
        IF !$has_docker { FAIL "docker not found on PATH: install Docker Desktop or Docker Engine (and start it), then rebuild"; };

        LET $parsed: PARSED = PARSE_ARGS(ARGV());
        LET $flags: FLAGS = $parsed.flags;
        LET $build_context: STRING = GET($flags, "build_context", "");
        LET $prepare: STRING = GET($flags, "prepare", "");
        LET $tmpfs: STRINGS = GET($parsed, "positionals", []);

        // Exec-form RUN with a spliced tail: direct spawn, so paths
        // or prepare commands containing spaces survive intact.
        LET $build_tail: STRINGS = [];
        IF $build_context != "" {
            LIST_APPEND $build_tail "--build-context={{ $build_context }}";
        };
        LIST_APPEND $build_tail "-t";
        LIST_APPEND $build_tail "{{ $flags.image }}";
        LIST_APPEND $build_tail "{{ $flags.context }}";
        RUN ["docker", "build", "--target", "build", $build_tail];

        LET $run_tail: STRINGS = [];
        FOR $dest: STRING IN $tmpfs {
            LIST_APPEND $run_tail "--tmpfs";
            LIST_APPEND $run_tail "{{ $dest }}";
        };
        LIST_APPEND $run_tail "{{ $flags.image }}";
        SWITCH $prepare {
            CASE "" {
                FOR $arg: STRING IN ["npm", "run", "dev", "--", "--host", "0.0.0.0", "--port", "{{ $flags.vite_port }}", "--strictPort"] {
                    LIST_APPEND $run_tail "{{ $arg }}";
                }
            }
            DEFAULT {
                LIST_APPEND $run_tail "sh";
                LIST_APPEND $run_tail "-c";
                LIST_APPEND $run_tail "{{ $prepare }} && exec npm run dev -- --host 0.0.0.0 --port {{ $flags.vite_port }} --strictPort";
            }
        }
        RUN ["docker", "run", "--rm", "--name", "{{ $flags.container }}", "-p", "127.0.0.1:{{ $flags.dev_port }}:{{ $flags.vite_port }}", "-e", "VITE_USE_POLLING=1", "-e", "VITE_HMR_CLIENT_PORT={{ $flags.public_port }}", "-v", "{{ $flags.frontend }}:/app", "-v", "/app/node_modules", $run_tail];
    };

    let root = guarded_root(&manifest_dir)?;
    let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();
    let runner = thread::spawn(move || {
        let mut io = ExecIo::default();
        io.set_script_args(script_args);
        let result = run_steps_with_lazy_snapshot(&root, &steps, io)
            .map(|_| ())
            .map_err(|err| err.to_string());
        let _ = done_tx.send(result);
    });

    // Poll readiness until Vite accepts connections, the runner
    // reports failure/exit, or the deadline passes.
    let deadline = Instant::now() + Duration::from_secs(180);
    let outcome: Result<(), String> = loop {
        match done_rx.try_recv() {
            Ok(Ok(())) => {
                break Err("the Vite dev container exited before becoming ready".to_string());
            }
            Ok(Err(message)) => break Err(message),
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                break Err("the Vite dev runner thread exited unexpectedly".to_string());
            }
        }
        if dev_server_responds(config.dev_port) {
            break Ok(());
        }
        if Instant::now() >= deadline {
            break Err(format!(
                "timed out waiting for the Vite dev server on port {}",
                config.dev_port
            ));
        }
        thread::sleep(Duration::from_millis(250));
    };

    // A failed start leaves no runner (or container) behind.
    let mut runner = Some(runner);
    if let Err(message) = outcome {
        stop_container(&manifest_dir, &container);
        if let Some(handle) = runner.take() {
            let _ = handle.join();
        }
        return Err(message);
    }

    println!(
        "Vite dev server is up on 127.0.0.1:{}; proxying port {}.",
        config.dev_port, config.public_port
    );
    Ok(ViteDevServer {
        container,
        manifest_dir,
        runner,
    })
}

impl Drop for ViteDevServer {
    fn drop(&mut self) {
        stop_container(&self.manifest_dir, &self.container);
        if let Some(handle) = self.runner.take() {
            let _ = handle.join();
        }
    }
}

/// One-shot DSL program removing a dev container (and its anonymous
/// volumes). Best-effort: the result is ignored.
fn stop_container(manifest_dir: &Path, container: &str) {
    let Ok(root) = guarded_root(manifest_dir) else {
        return;
    };
    let steps = oxdock! {
        IMPORT [STD];
        TYPE FLAGS = MAP<container: STRING>;
        TYPE PARSED = MAP<flags: FLAGS>;
        WORKSPACE SYSTEM;
        LET $parsed: PARSED = PARSE_ARGS(ARGV());
        LET $flags: FLAGS = $parsed.flags;
        RUN ["docker", "rm", "-f", "-v", "{{ $flags.container }}"];
    };
    let mut io = ExecIo::default();
    io.set_script_args(vec![format!("--container={container}")]);
    let _ = run_steps_with_lazy_snapshot(&root, &steps, io);
}

/// True once something on the dev port answers an HTTP request.
/// A bare TCP connect is not enough: Docker's published-port
/// forwarder can accept connections before Vite is listening, and
/// the browser (opened as soon as serving starts) would then get
/// the proxy's 502 "upstream is not reachable" response.
fn dev_server_responds(port: u16) -> bool {
    use std::io::{Read, Write};

    let mut stream = match TcpStream::connect(("127.0.0.1", port)) {
        Ok(stream) => stream,
        Err(_) => return false,
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    if stream
        .write_all(b"GET / HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 5];
    matches!(stream.read_exact(&mut buf), Ok(())) && &buf == b"HTTP/"
}

fn guarded_root(manifest_dir: &Path) -> Result<GuardedPath, String> {
    let text = manifest_dir.to_str().ok_or_else(|| {
        format!(
            "manifest directory is not valid UTF-8: {}",
            manifest_dir.display()
        )
    })?;
    GuardedPath::new_root_from_str(text)
        .map_err(|err| format!("invalid manifest directory {}: {err}", manifest_dir.display()))
}

/// Router that proxies every request to the Vite dev server.
///
/// This is tiny-http-service's generic [`proxy_router`] bound to the
/// local Vite port; merge it under the caller's explicit routes (or
/// use it as the whole app) so HTTP and its HMR WebSocket arrive
/// through the caller's public port.
///
/// [`proxy_router`]: docker_embed_tiny_http_service::proxy_router
pub fn router(dev_port: u16) -> Router {
    docker_embed_tiny_http_service::proxy_router("127.0.0.1", dev_port)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(public_port: u16, dev_port: u16) -> ViteDevConfig<'static> {
        // A manifest directory that does not exist: validation tests
        // must fail (or succeed in colliding) before any Docker use.
        ViteDevConfig {
            name: "test-app",
            manifest_dir: Path::new("/nonexistent/docker-embed-vite-dev-service-test"),
            frontend_dir: Path::new("container"),
            public_port,
            dev_port,
            build_context: None,
            tmpfs: &[],
            prepare: None,
        }
    }

    #[test]
    fn colliding_ports_are_rejected() {
        let config = config(3000, 3000);
        assert!(
            matches!(start(&config), Err(message) if message.contains("collides")),
            "expected a port-collision error"
        );
    }

    #[test]
    fn missing_frontend_is_rejected() {
        let config = config(3000, DEFAULT_DEV_PORT);
        assert!(
            matches!(start(&config), Err(message) if message.contains("not found")),
            "expected a missing-frontend error"
        );
    }

    #[test]
    fn readiness_requires_an_http_response() {
        // Nothing listening: not ready.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let silent_port = listener.local_addr().unwrap().port();
        drop(listener);
        assert!(!dev_server_responds(silent_port));

        // A listener that accepts TCP but never speaks HTTP is
        // still not ready (the published-port forwarder case).
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let silent_port = listener.local_addr().unwrap().port();
        let accept_thread = std::thread::spawn(move || {
            let _stream = listener.accept().unwrap().0;
            std::thread::sleep(Duration::from_secs(3));
        });
        assert!(!dev_server_responds(silent_port));
        let _ = accept_thread.join();

        // An HTTP response means ready, whatever the status.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let http_port = listener.local_addr().unwrap().port();
        let serve_thread = std::thread::spawn(move || {
            use std::io::Write;
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        });
        assert!(dev_server_responds(http_port));
        let _ = serve_thread.join();
    }
}
