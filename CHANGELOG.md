# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/) and this project adheres to
(or is loosely based on) Semantic Versioning.

## [Unreleased]

What this branch is about: your binary chooses its own ports, the way Docker
does with `-p`, and it can ship a checked Python interpreter inside itself.

### Added

- **Ports you choose.** Your binary accepts familiar flags such as
  `-p 8080:web` (publish a named endpoint), `-p 0:web` (take a free port),
  and `--listen 3000`, instead of being fixed to one port. When only the
  dev endpoint is published, the default web port keeps working too.
- **Embedded Python with the packages you pick.** Declare the Python
  version and the packages your app needs in one place; they are built
  into your binary at compile time, for the platform you are compiling for.
- **Checked downloads.** The Python download, and the tool that installs
  its packages, is verified against pinned checksums before anything is
  unpacked, so a wrong or tampered file fails the build.
- **Serve on ports you already opened.** The tiny HTTP service can serve
  directly on ports your binary has opened, including the same app on
  several ports at once.

### Changed

- **Examples use the shared port flags.** The chat, Vite, and Python
  examples dropped their own `--host`/`--port` options in favour of the
  shared flags above, so all of them behave the same way.
- **Vite setup names its web endpoint.** When you start the Vite dev
  server you now say which endpoint is your public web page, so live
  reload always uses the right port, even when the dev server itself is
  also published. Existing Vite setups need this one-line update.
- **Python belongs to your app.** Your crate picks the Python version and
  packages; the library just unpacks and runs it. Generated asset types
  can be served directly, with no separate registration step.
- **Cleaner shutdown.** Dropping a published port now also closes its
  in-flight proxied connections instead of leaving them lingering.
- **Folders renamed.** Example container folders are now called
  `embedded-app/` instead of `container/`.
- **Publishing paused.** Crates.io publishing is off for now, until the
  upstream release tooling it depends on is ready.

### Fixed

- **Live reload no longer drops.** Long-lived connections (Vite hot
  reload, server-sent events) used to be cut after only a minute of
  quiet in one direction; they now stay open until they actually end
  or the app shuts down.
- **Shutdown cannot hang.** Stopping a published port could stall
  forever under rare network conditions; it now always finishes.
- **Port defaults behave.** Automatic (free-port) defaults work as
  expected, and clashing with an explicitly mapped port is reported
  clearly instead of failing with a confusing message.
- **Checksum mistakes fail clearly.** If the checksum for your platform
  is missing, the build stops with a clear message instead of checking
  against the wrong file.
- **Python example output is reliable.** Its output can no longer crash
  or lose lines in the middle of a stream, and startup failures now
  show what the Python app printed before it died.

## [0.1.0-alpha] - 2026-12-27

### Added

- Initial alpha release of the `docker_embed!` facade and service crates: build a Dockerfile at compile time and embed its exported artifact tree into the calling binary via OxDock.
