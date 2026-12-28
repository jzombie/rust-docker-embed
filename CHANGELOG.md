# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/) and this project adheres to
(or is loosely based on) Semantic Versioning.

## [Unreleased]

### Added

- `embed_python!` macro re-exported by the Python interpreter service: declares version/build/packages in one block over `docker_embed!`; packages bundle as wheels resolved per target triple by `uv` (`--only-binary :all:`) at compile time.
- Runner endpoint mapping (`docker_embed_shared::endpoints`, re-exported by the facade as `docker_embed::endpoints` behind the `net` feature): binaries bind physical sockets themselves and servers declare logical endpoints. Includes Docker-style publish parsing (`-p`/`--publish [host:]outer:inner`, ephemeral loopback forms, bare outer binds loopback), `--listen`, `ExposedEndpoint`/`validate_exposed` fail-fast checks before anything binds, `BoundEndpoints` listeners for in-process servers, and `ephemeral_loopback_port` + `BoundEndpoint::start_proxy` forwarding for spawned child servers. The clap surface (`EndpointArgs` with `-p`/`--publish`/`--listen`) ships behind the facade's `net-cli` feature for binaries to flatten into their own parsers; service crates stay `std`-only.
- `docker_embed_tiny_http_service`: `serve_on`/`serve_on_all` (and `serve_router_on`/`serve_router_on_all`) serve on runner-bound listeners without a second bind, including multiple publishes to one inner endpoint.

### Changed

- Embedded Python is now declared by the calling crate: a `docker_embed!` asset carries the chosen `PYTHON_VERSION`/`PYTHON_BUILD` build args and is handed to `PythonInterpreter::instantiate::<Assets>()`; the service crate is runtime-only (extract and spawn), with `prepare_python_container()`/`publish_python_triple()` as its build-script helpers.
- `register_assets!` replaced by the trait impl emitted by `docker_embed!` (`docker_embed::EmbeddedAssets`), so generated types can be served directly without a separate registration step.
- Example CLIs migrated from ad-hoc `--host`/`--port` options to the shared endpoint interface (breaking for the example binaries): chat and vite-react now take flattened `EndpointArgs` (`-p`/`--publish`/`--listen`, defaults preserved — loopback `web` endpoint at 3000), the chat example drops `--dev-port`, and the Python example binds mappings first and forwards to a reserved internal loopback port for `app.py`. `vite-dev-service` now takes runner-bound `BoundEndpoints` and reserves its internal dev port ephemerally instead of caller-supplied port numbers, so no public/dev port collision check is needed.

## [0.1.0-alpha] - 2026-12-27

### Added

- Initial alpha release of the `docker_embed!` facade and service crates: build a Dockerfile at compile time and embed its exported artifact tree into the calling binary via OxDock.
