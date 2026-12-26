# syntax=docker/dockerfile:1
#
# Builds the Vite + React + TypeScript app, including a Rust/WASM
# Muxio client (`tsc -b && vite build` runs in the build stage below,
# so type errors fail the image build -- and therefore the Rust
# compile). The final `export` stage exists only so the
# `docker_embed!` macro in src/assets.rs can pull the build product
# straight out of the image build with
# `docker build --output type=local,dest=.docker-embed/dist`.
#
# BuildKit then writes this stage's filesystem (== Vite's dist/ and
# nothing else, WASM blob included) into the `.docker-embed/dist`
# directory on the host, keyed `dist/...` in the binary. No
# `docker run`, no `docker cp`, no container left behind. The build
# context is this `container/` directory (frontend, the WASM
# client crate, + this file). The contract crate and the extras
# crate sit outside it and reach the WASM stage as the additional
# build context `rust` (the workspace root, `COPY --from=rust`
# below), supplied by `docker_embed!` via `docker_args`
# (release) and by the debug-mode `docker build` in src/dev.rs;
# the WASM is compiled here, inside this stage, from those local
# sources, as members of the real workspace manifest copied in
# below, trimmed in-image to just the crates this stage needs
# (no synthesized root manifest to mirror).

# --- Stage 1: build the Muxio WASM client with wasm-bindgen ----------
FROM rust:1-slim-bookworm AS wasm-build

# Must match the exact wasm-bindgen crate version pinned in
# extras/Cargo.toml (the CLI refuses mismatched ABIs).
ARG WASM_BINDGEN_VERSION=0.2.114

RUN apt-get update \
 && apt-get install -y --no-install-recommends curl ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && rustup target add wasm32-unknown-unknown \
 && curl -fsSL "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/${WASM_BINDGEN_VERSION}/wasm-bindgen-${WASM_BINDGEN_VERSION}-x86_64-unknown-linux-musl.tar.gz" \
      | tar -xz -C /usr/local/bin --strip-components=1 --wildcards '*/wasm-bindgen'

WORKDIR /src
COPY --from=rust Cargo.toml ./Cargo.toml
COPY --from=rust src ./src
COPY --from=rust macros ./macros
COPY --from=rust extras ./extras
COPY --from=rust examples/chat/chat-service-definition ./examples/chat/chat-service-definition
COPY --from=rust examples/chat/container/wasm-client ./examples/chat/container/wasm-client

# Trim the copied workspace manifest in-image to the crates
# present (values still come from the real root manifest), and drop
# any host-local oxdock patch entry, whose path does not exist here
# (no-op once the patch is gone).
RUN sed -i \
      -e 's|^members = .*|members = [".", "macros", "extras", "examples/chat/chat-service-definition", "examples/chat/container/wasm-client"]|' \
      -e 's|^default-members = .*|default-members = ["extras", "examples/chat/chat-service-definition", "examples/chat/container/wasm-client"]|' \
      -e '/^\[patch\.crates-io\]/,/^\[/{ /oxdock/d; }' \
      Cargo.toml \
 && cargo build --release --target wasm32-unknown-unknown -p docker-embed-chat-wasm-client \
 && wasm-bindgen --target web \
      --out-dir /out/wasm \
      target/wasm32-unknown-unknown/release/docker_embed_chat_wasm_client.wasm

# --- Stage 2: build the frontend (TypeScript + Vite) -----------------
FROM node:22-alpine AS build
WORKDIR /app

# Dependencies first, so this layer is cached until the lockfile changes.
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci

COPY frontend .
# Generated wasm-bindgen glue (.js/.d.ts) and the .wasm blob. The
# frontend imports these from src/wasm/ (see src/rpc.ts); Vite bundles
# the JS and emits the .wasm as a hashed asset in dist/.
COPY --from=wasm-build /out/wasm ./src/wasm
# Pristine copy outside /app for dev mode, whose frontend bind
# mount shadows src/wasm; the dev container copies this into a
# tmpfs at src/wasm before Vite starts.
COPY --from=wasm-build /out/wasm /wasm
RUN npm run build

# --- Stage 3: export --------------------------------------------------
# `docker build --output type=local,dest=.docker-embed/dist` (used
# by the docker_embed! macro in src/assets.rs) copies this stage's
# filesystem -- the Vite dist/ output and nothing else -- to the
# host dest directory.
FROM scratch AS export
COPY --from=build /app/dist/ /
