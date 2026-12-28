#![doc = include_str!("../README.md")]
//! Automatic Vite dev-server support for debug builds.
//!
//! The caller owns the mode choice (typically `cfg!(debug_assertions)`):
//! release builds serve embedded assets, debug builds call [`start`] to
//! build and run the app's Dockerfile `build` stage directly with Docker,
//! then serve `docker-embed-tiny-http-service`'s proxy fallback
//! (`proxy_router("127.0.0.1", server.dev_port())`, feature
//! `proxy`) merged under their own routes so HTTP and HMR
//! WebSocket traffic proxy to Vite
//! while explicit routes (for example `/rpc`) stay local. No Compose
//! file and no separately started Vite process: the binary manages the
//! container for exactly as long as it runs. This crate owns only the
//! container lifecycle; all HTTP serving stays with tiny-http-service.
//!
//! The convention is deliberately small: the Dockerfile is
//! `<manifest_dir>/embedded-app/Dockerfile`, its `build` stage has the app in
//! `/app`, `npm run dev` starts Vite, and the frontend directory is
//! bind-mounted over `/app` for live reload.
//!
//! Container lifecycle is OxDock DSL programs (values staged as script
//! args and read back through `PARSE_ARGS`): probe/build run to
//! completion through `oxdock_exec!`, the long-lived `docker run`
//! through `oxdock_spawn!`. [`start`] polls the dev port for readiness
//! and surfaces early exits from the spawn handle; dropping the
//! [`ViteDevServer`] runs a one-shot DSL `docker rm -f -v` and kills
//! the spawned run.

use std::{
    net::TcpStream,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use docker_embed_extras::oxdock::{GuardedPath, SpawnedExec, oxdock_exec, oxdock_spawn};
use docker_embed_shared::endpoints::{BoundEndpoints, ExposedEndpoint, ephemeral_loopback_port};

/// Crate-wide constants (the default dev port among
/// them): see the module for the full list.
pub mod constants;

pub use constants::DEFAULT_DEV_PORT;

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
    /// `/app` (for example `container` or `embedded-app/frontend`).
    pub frontend_dir: &'a Path,
    /// The runner's bound endpoints, borrowed from the
    /// caller (who binds them before calling [`start`]).
    /// Any endpoint bound for the dev inner (`5173`/`dev`)
    /// is additionally proxied straight to Vite once it
    /// is up.
    pub endpoints: &'a BoundEndpoints,
    /// The caller's public `web` endpoint (one of the
    /// exposed set it bound `endpoints` against). Its
    /// bound port — resolved via
    /// `endpoints.addr_for(web)` — is the public port
    /// Vite's HMR client is pointed back at, so upgrades
    /// arrive through the caller's proxy. Resolved by
    /// endpoint identity, never by position: a `-p
    /// 5174:dev` mapping listed first must not be mistaken
    /// for the public web listener.
    pub web: &'a ExposedEndpoint,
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
        endpoints: &'a BoundEndpoints,
        web: &'a ExposedEndpoint,
    ) -> Self {
        ViteDevConfig {
            name,
            manifest_dir,
            frontend_dir,
            endpoints,
            web,
            build_context: None,
            tmpfs: &[],
            prepare: None,
        }
    }
}

/// Handle to the spawned DSL run driving the Vite dev container.
/// Dropping it removes the container and kills the run.
pub struct ViteDevServer {
    container: String,
    manifest_dir: PathBuf,
    server: Option<SpawnedExec>,
    dev_port: u16,
}

impl ViteDevServer {
    /// Host loopback port the container is published on:
    /// proxy to `127.0.0.1:dev_port()` (this crate's
    /// reserved internal port).
    pub fn dev_port(&self) -> u16 {
        self.dev_port
    }
}

/// Public port Vite's HMR client is pointed back at: the
/// bound port of the caller's `web` endpoint. Fails when
/// no mapping targeted `web`.
fn public_port(endpoints: &BoundEndpoints, web: &ExposedEndpoint) -> Result<u16, String> {
    endpoints
        .addr_for(web)
        .map(|addr| addr.port())
        .ok_or_else(|| {
            "vite-dev-service needs a bound endpoint for the public web listener \
         (no web endpoint was bound)"
                .to_string()
        })
}

/// Build the image and start its Vite dev server in a container.
pub fn start(config: &ViteDevConfig) -> Result<ViteDevServer, String> {
    // The public port comes from the runner's already-bound
    // endpoints, so it cannot collide with the internal dev
    // port reserved below: that reservation never hands out
    // a port still bound by the runner. No caller-supplied
    // port numbers, no collision check. Resolved for the
    // caller's `web` endpoint specifically — never the
    // first bound endpoint, which a `-p 5174:dev` mapping
    // listed ahead of the web publish would otherwise win.
    let public_port = public_port(config.endpoints, config.web)?;
    let dev_port = ephemeral_loopback_port()
        .map_err(|err| format!("failed to reserve an internal dev port: {err}"))?;

    let context_dir = config.manifest_dir.join("embedded-app");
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
        format!("--dev_port={dev_port}"),
        format!("--public_port={public_port}"),
        format!("--vite_port={DEFAULT_DEV_PORT}"),
        format!("--frontend={}", frontend_dir.display()),
        format!("--build_context={build_context}"),
        format!("--prepare={}", config.prepare.unwrap_or_default()),
        "--".to_string(),
    ];
    script_args.extend(config.tmpfs.iter().map(|dest| dest.to_string()));

    // Probe + build complete before the long-lived run starts, so
    // they run through one-shot `oxdock_exec!`; a nonzero exit keeps
    // the captured stderr for the error. Exec-form RUN with a spliced
    // tail: direct spawn, so paths or prepare commands containing
    // spaces survive intact.
    let root = guarded_root(&manifest_dir)?;
    let mut build = oxdock_exec!(&root, args: script_args.clone(), {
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

        LET $build_tail: STRINGS = [];
        IF $build_context != "" {
            LIST_APPEND $build_tail "--build-context={{ $build_context }}";
        };
        LIST_APPEND $build_tail "-t";
        LIST_APPEND $build_tail "{{ $flags.image }}";
        LIST_APPEND $build_tail "{{ $flags.context }}";
        RUN ["docker", "build", "--target", "build", $build_tail];
    })
    .map_err(|err| err.to_string())?;
    if build.exit_code != 0 {
        let code = build.exit_code;
        let text = build.stderr_string().unwrap_or_default();
        return Err(format!("Vite dev image build failed (exit {code}): {text}"));
    }

    // `docker run` blocks until the container exits, so it runs
    // through `oxdock_spawn!`; readiness and early exit poll the handle.
    let mut server = oxdock_spawn!(&root, args: script_args, {
        IMPORT [STD];
        TYPE STRINGS = LIST<STRING>;
        TYPE FLAGS = MAP<context: STRING, image: STRING, container: STRING, dev_port: INT, public_port: INT, vite_port: INT, frontend: STRING, build_context?: STRING, prepare?: STRING>;
        TYPE PARSED = MAP<flags: FLAGS, positionals?: STRINGS>;
        WORKSPACE SYSTEM;

        LET $parsed: PARSED = PARSE_ARGS(ARGV());
        LET $flags: FLAGS = $parsed.flags;
        LET $prepare: STRING = GET($flags, "prepare", "");
        LET $tmpfs: STRINGS = GET($parsed, "positionals", []);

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
    })
    .map_err(|err| err.to_string())?;

    // Poll readiness until Vite accepts connections, the spawned run
    // exits, or the deadline passes.
    let deadline = Instant::now() + Duration::from_secs(180);
    let outcome: Result<(), String> = loop {
        if let Some(code) = server.try_wait() {
            break Err(format!(
                "the Vite dev container exited early (exit {code}): {}",
                server.stderr_string().unwrap_or_default()
            ));
        }
        if dev_server_responds(dev_port) {
            break Ok(());
        }
        if Instant::now() >= deadline {
            break Err(format!(
                "timed out waiting for the Vite dev server on port {dev_port}"
            ));
        }
        thread::sleep(Duration::from_millis(250));
    };

    // A failed start leaves no spawned run (or container) behind.
    if let Err(message) = outcome {
        stop_container(&manifest_dir, &container);
        let _ = server.kill();
        return Err(message);
    }

    println!("Vite dev server is up on 127.0.0.1:{dev_port}; proxying port {public_port}.");

    // A runner mapping for the dev inner (`-p 5174:5173`)
    // exposes Vite directly: forward that claimed listener
    // to the container's internal port now that Vite answers.
    let dev_inner = ExposedEndpoint::named(DEFAULT_DEV_PORT, "dev");
    let internal_addr = std::net::SocketAddr::from(([127, 0, 0, 1], dev_port));
    for endpoint in config.endpoints.endpoints() {
        if dev_inner.matches(endpoint.inner()) {
            endpoint.start_proxy(internal_addr);
        }
    }
    Ok(ViteDevServer {
        container,
        manifest_dir,
        server: Some(server),
        dev_port,
    })
}

impl Drop for ViteDevServer {
    fn drop(&mut self) {
        stop_container(&self.manifest_dir, &self.container);
        if let Some(mut server) = self.server.take() {
            let _ = server.kill();
        }
    }
}

/// One-shot DSL program removing a dev container (and its anonymous
/// volumes). Best-effort: the result is ignored.
fn stop_container(manifest_dir: &Path, container: &str) {
    let Ok(root) = guarded_root(manifest_dir) else {
        return;
    };
    let _ = oxdock_exec!(&root, args: vec![format!("--container={container}")], {
        IMPORT [STD];
        TYPE FLAGS = MAP<container: STRING>;
        TYPE PARSED = MAP<flags: FLAGS>;
        WORKSPACE SYSTEM;
        LET $parsed: PARSED = PARSE_ARGS(ARGV());
        LET $flags: FLAGS = $parsed.flags;
        RUN ["docker", "rm", "-f", "-v", "{{ $flags.container }}"];
    });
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
    GuardedPath::new_root_from_str(text).map_err(|err| {
        format!(
            "invalid manifest directory {}: {err}",
            manifest_dir.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bound_endpoints() -> BoundEndpoints {
        let mapping = docker_embed_shared::endpoints::EndpointMapping::parse_publish("0:web")
            .expect("parse -p 0:web");
        docker_embed_shared::endpoints::bind_mappings(std::slice::from_ref(&mapping))
            .expect("bind endpoints")
    }

    fn config<'a>(endpoints: &'a BoundEndpoints, web: &'a ExposedEndpoint) -> ViteDevConfig<'a> {
        // A manifest directory that does not exist: validation tests
        // must fail before any Docker use.
        ViteDevConfig {
            name: "test-app",
            manifest_dir: Path::new("/nonexistent/docker-embed-vite-dev-service-test"),
            frontend_dir: Path::new("container"),
            endpoints,
            web,
            build_context: None,
            tmpfs: &[],
            prepare: None,
        }
    }

    fn web_endpoint() -> ExposedEndpoint {
        ExposedEndpoint::named(3000, "web")
    }

    #[test]
    fn unbound_endpoints_are_rejected() {
        let bound = docker_embed_shared::endpoints::bind_mappings(&[]).expect("bind no endpoints");
        let web = web_endpoint();
        let config = config(&bound, &web);
        assert!(
            matches!(start(&config), Err(message) if message.contains("bound endpoint")),
            "expected an unbound-endpoints error"
        );
    }

    #[test]
    fn missing_frontend_is_rejected() {
        let bound = bound_endpoints();
        let web = web_endpoint();
        let config = config(&bound, &web);
        assert!(
            matches!(start(&config), Err(message) if message.contains("not found")),
            "expected a missing-frontend error"
        );
    }

    #[test]
    fn public_port_resolves_web_not_first_mapping() {
        // `-p 5174:dev` listed ahead of the web publish
        // puts dev at index 0; the HMR public port must
        // still be web's bound port, never 5174.
        use docker_embed_shared::endpoints::EndpointMapping;
        let mappings = [
            EndpointMapping::parse_publish("5174:dev").expect("parse dev first"),
            EndpointMapping::parse_publish("0:web").expect("parse web second"),
        ];
        let bound =
            docker_embed_shared::endpoints::bind_mappings(&mappings).expect("bind endpoints");
        let web = web_endpoint();
        let web_port = bound.addr_for(&web).expect("web addr").port();
        assert_ne!(web_port, 0);
        assert_eq!(public_port(&bound, &web), Ok(web_port));
        assert_ne!(web_port, 5174);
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
