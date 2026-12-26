# syntax=docker/dockerfile:1
#
# Builds the Vite + React + TypeScript app, including a Rust/WASM
# Muxio client (`tsc -b && vite build` runs in the build stage below,
# so type errors fail the image build -- and therefore the Rust
# compile). The final `export` stage exists only so the
# `docker_embed!` macro in src/main.rs can pull the build product
# straight out of the image build with
# `docker build --output type=local,dest=.docker-embed/dist`.
#
# BuildKit then writes this stage's filesystem (== Vite's dist/ and
# nothing else, WASM blob included) into the `.docker-embed/dist`
# directory on the host, keyed `dist/...` in the binary. No
# `docker run`, no `docker cp`, no container left behind. The build
# context is this `container/` directory so the WASM stage can see
# the Rust crates next to the frontend.

# --- Stage 1: build the Muxio WASM client with wasm-bindgen ----------
FROM rust:1-slim-bookworm AS wasm-build

# Must match the exact wasm-bindgen crate version pinned in
# wasm-client/Cargo.toml (the CLI refuses mismatched ABIs).
ARG WASM_BINDGEN_VERSION=0.2.114

RUN apt-get update \
 && apt-get install -y --no-install-recommends curl ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && rustup target add wasm32-unknown-unknown \
 && curl -fsSL "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/${WASM_BINDGEN_VERSION}/wasm-bindgen-${WASM_BINDGEN_VERSION}-x86_64-unknown-linux-musl.tar.gz" \
      | tar -xz -C /usr/local/bin --strip-components=1 --wildcards '*/wasm-bindgen'

WORKDIR /src
COPY service-definition ./service-definition
COPY wasm-client ./wasm-client

# The crates are normally members of the repo-root workspace; inside
# this image a minimal synthesized workspace root lets the same
# manifests build standalone (path dep ../service-definition resolves
# exactly as on the host).
RUN printf '[workspace]\nmembers = ["service-definition", "wasm-client"]\nresolver = "2"\n' > Cargo.toml \
 && cargo build --release --target wasm32-unknown-unknown -p hello-wasm-client \
 && wasm-bindgen --target web \
      --out-dir /out/wasm \
      target/wasm32-unknown-unknown/release/hello_wasm_client.wasm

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
RUN npm run build

# --- Stage 3: export --------------------------------------------------
# `docker build --output type=local,dest=.docker-embed/dist` (used
# by the docker_embed! macro in src/main.rs) copies this stage's
# filesystem -- the Vite dist/ output and nothing else -- to the
# host dest directory.
FROM scratch AS export
COPY --from=build /app/dist/ /
