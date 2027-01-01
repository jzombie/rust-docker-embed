# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/) and this project adheres to (or is loosely based on) Semantic Versioning.

## [Unreleased]

### Added

- **`embed_python!` test variant via `test_packages` and `test_exclude`.** Declaring either field emits a second slot for `cfg(any(test, debug_assertions))` builds beside the release slot, and only the active branch expands, so only its staging is built. `test_packages` are appended to the release packages (same validation) and `test_exclude` replaces the release exclusions (same glob rules; omitted inherits the release list, `[]` disables). A variant marker in the slot digest keeps the slots distinct even when the effective lists match. This lets `cargo test` bundle tests directories and a test runner while release binaries stay slim, with no change to declarations that omit both fields.
- **`PythonInterpreter::run_with_env` and `::spawn_with_env`.** Per-child environment entries are spliced into the spawn DSL program as `ENV` steps, so callers can pass configuration (for example an API key) to the script's process environment without mutating the host process environment and without the values appearing in the script's argv.
- **`embed_python!` gains an explicit `exclude` list of site-packages-relative glob patterns.** One rule for every entry: patterns anchor at site-packages (`pip` is top-level only, `torch/include` that exact path), `**` as a whole segment matches any depth (`**/tests`), and `*`, `?`, `[...]` work as in standard globs (including `pip-*.dist-info`), pruned in the container by the pinned OxDock binary fetched through its installer. Nothing is inferred and no package names are hard-coded: the list is configuration, for leaving out dead weight (test suites, headers) that nothing imports at runtime. Patterns are validated at expansion time, ride the single `PYTHON_EXCLUDE` build arg, and are covered by the staging-slot digest after canonicalization (entry order and duplicates do not affect the slot). Omitted, `exclude` defaults to `["**/tests", "**/test", "**/__pycache__"]`; an explicit list replaces the default exactly (`[]` disables). The macros crate's rustdoc now renders its README instead of duplicating field documentation in `lib.rs`.

## [0.2.1-alpha] - 2026-12-29

### Changed

- Internal tooling update.

## [0.2.0-alpha] - 2026-12-28

### Added

- **Ports you choose.** With the `docker-embed` `net` feature (or `net-cli` for the CLI), your binary accepts Docker-style flags: `-p`/`--publish` (such as `-p 8080:web` or `-p 0:web` for a free port) and `--listen`. `BoundEndpoint::start_proxy` forwards a published port to a spawned child server, closes connections that are idle in both directions for 5 minutes (`PROXY_IDLE_TIMEOUT`), and closes in-flight proxied connections promptly when the endpoint is dropped.
- **Embedded Python with the packages you pick.** Declare the Python version, build, and packages once with `embed_python!`; call `prepare_python_container()` from your build script and `PythonInterpreter::instantiate::<Assets>()` at runtime. Packages are built into your binary at compile time, for the platform you are compiling for.
- **Checked package installer, optional Python checksum.** The `uv` installer is always verified against its pinned SHA-256 checksums before use. To also verify the CPython download, add the optional `sha256` field to `embed_python!`: one 64-hex digest, or a per-triple map. Omitting `sha256` leaves the Python download unverified.
- **Serve on ports you already opened.** The tiny HTTP service can serve directly on runner-bound listeners with `serve_on`/`serve_on_all` (and `serve_router_on`/`serve_router_on_all`), including the same app on several ports at once.

### Changed

- **Chat and Vite examples use the shared port flags.** They dropped `--host`, `--port`, and `--dev-port`. With no flags they bind the default `127.0.0.1:3000` in the runner.
- **Python example gained the shared port flags.** It had no flag parser before; it now accepts `-p`/`--publish` and `--listen`, and forwarded script arguments must come after `--`, so `your-binary -- --help` passes `--help` to `app.py`. With no port flags it binds nothing in the runner, and `app.py` binds its own default port `5000`.
- **Vite setup is breaking.** `ViteDevConfig::new` no longer takes `(public_port: u16, dev_port: u16)`. It now takes `(&BoundEndpoints, &ExposedEndpoint)` for the caller's `web` endpoint, reserves an ephemeral internal dev port, and exposes it via `ViteDevServer::dev_port()` for `proxy_router`. Migration: bind your endpoints first, pass them to `ViteDevConfig::new`, and read `server.dev_port()` where you passed the old `dev_port`. A `dev` or `5173` mapping is proxied to Vite directly, and the HMR public port is resolved from the `web` endpoint.
- **Tiny HTTP asset registration is breaking.** The `docker_embed_tiny_http_service::register_assets!` macro is removed. Asset types generated by `docker_embed!` now implement `docker_embed::EmbeddedAssets` directly (`embedded_file` returns `docker_embed::EmbeddedAsset`), so pass the asset type to the serve functions instead of registering it.
- **Python instantiation takes your asset type.** `PythonInterpreter::instantiate()` is now `PythonInterpreter::instantiate::<Assets>()`, and your crate declares the version and packages via `embed_python!` instead of the library choosing them.
- **Folders and one crate renamed.** Container directories in the examples and in `python-interpreter-service` are now `embedded-app/` instead of `container/`. The crate `docker-embed-chat-wasm-client` is now `docker-embed-chat-example-wasm-client`.

### Fixed

- **Python output streaming cannot panic mid-character.** In `python-interpreter-service` and the Python example, captured output is now cut only on UTF-8 character boundaries, so a multi-byte character split across two flushes no longer panics the drain loop.

## [0.1.0-alpha] - 2026-12-27

### Added

- Initial alpha release of the `docker_embed!` facade and service crates: build a Dockerfile at compile time and embed its exported artifact tree into the calling binary via OxDock.
