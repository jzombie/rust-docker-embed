# syntax=docker/dockerfile:1

# Build stage: bootstrap OxDock (apt tools, then its
# installer piped on stdin), then run setup.oxfile in /src
# for the whole Python setup: fetch CPython, verify,
# unpack, bundle wheels, prune exclusions, repack. This
# file only declares build args with their pinned
# defaults; values arrive in the script as environment
# variables.
FROM debian:bookworm-slim AS build
ARG PYTHON_VERSION
ARG PYTHON_BUILD
ARG PYTHON_TRIPLE
# Comma-separated requirement list (commas become spaces
# for uv), empty for a stdlib-only tree.
ARG PYTHON_PACKAGES=""
# Explicit exclusions (see embed_python!'s `exclude`
# field): comma-separated site-packages-relative glob
# patterns, pruned by setup.oxfile with OxDock's guarded
# GLOB/REMOVE whenever present.
ARG PYTHON_EXCLUDE=""
# Optional SHA-256 of the CPython archive; when set, the
# download is verified against it before unpacking.
ARG PYTHON_SHA256=""
# Optional per-triple map (`triple=hash` entries,
# comma-joined, as `embed_python!`'s map form emits): the
# entry for $PYTHON_TRIPLE becomes the hash above, and a
# map with no matching entry fails the build.
ARG PYTHON_SHA256_MAP=""
# UV_VERSION and the per-arch UV_SHA256_* defaults are
# this version's published tarball checksums; override
# them together (a bare UV_VERSION bump fails the
# checksum instead of silently trusting a new tarball).
ARG UV_VERSION=0.13.9
ARG UV_SHA256_X86_64=a7fbaff2b9a271d85c1bdb540941090fd1ce011797b4abeb48e4dcd39c2471d5
ARG UV_SHA256_AARCH64=0797542018e541a9288855df555c8077eed06f7a47d206362030480e8ecc9f3d
# OxDock pin for the setup script itself, fetched through
# its installer (piped on stdin, checksum-verified inside
# the installer against the release SHA256SUMS) whenever
# this build runs. The installer script is taken from this
# release tag, so it installs exactly this version
# (auto-selecting the builder architecture).
ARG OXDOCK_VERSION=0.62.0-alpha
RUN apt-get update && apt-get install -y --no-install-recommends curl ca-certificates bash && rm -rf /var/lib/apt/lists/*
RUN curl -fsSL "https://github.com/jzombie/rust-oxdock/releases/download/v${OXDOCK_VERSION}/install.sh" | bash
COPY setup.oxfile /src/setup.oxfile
RUN cd /src && "$HOME/.local/bin/oxdock" setup.oxfile

# Export stage: copy it to /, the root docker-embed exports.
FROM scratch AS export
COPY --from=build /src/python.tar.gz /python.tar.gz
