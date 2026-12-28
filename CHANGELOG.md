# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/) and this project adheres to
(or is loosely based on) Semantic Versioning.

## [Unreleased]

### Added

- `embed_python!` macro re-exported by the Python interpreter service: declares version/build/packages in one block over `docker_embed!`; packages bundle as wheels resolved per target triple by `uv` (`--only-binary :all:`) at compile time.
- Unified runner port interface for serving binaries: `-p`/`--publish`/`--listen` (Docker-style `[host:]outer:inner`, ephemeral outer `0`, bare `-p <inner>` shorthand) validated against each binary's exposed endpoints and bound with `std` sockets before serving; core mapping types in `docker-embed-shared`, clap `EndpointArgs` behind the facade's `net-cli` feature.

### Changed

- Embedded Python is now declared by the calling crate: a `docker_embed!` asset carries the chosen `PYTHON_VERSION`/`PYTHON_BUILD` build args and is handed to `PythonInterpreter::instantiate::<Assets>()`; the service crate is runtime-only (extract and spawn), with `prepare_python_container()`/`publish_python_triple()` as its build-script helpers.
- `register_assets!` replaced by the trait impl emitted by `docker_embed!` (`docker_embed::EmbeddedAssets`), so generated types can be served directly without a separate registration step.

## [0.1.0-alpha] - 2026-12-27

### Added

- Initial alpha release of the `docker_embed!` facade and service crates: build a Dockerfile at compile time and embed its exported artifact tree into the calling binary via OxDock.
