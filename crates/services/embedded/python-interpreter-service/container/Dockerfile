# syntax=docker/dockerfile:1

# Build stage: fetch the standalone CPython for $PYTHON_TRIPLE,
# optionally bundle $PYTHON_PACKAGES wheels into it, and repack.
FROM debian:bookworm-slim AS build
ARG PYTHON_VERSION
ARG PYTHON_BUILD
ARG PYTHON_TRIPLE
# Comma-separated requirement list (commas become spaces
# for uv), empty for a stdlib-only tree.
ARG PYTHON_PACKAGES=""
ARG UV_VERSION=0.13.9
RUN : "${PYTHON_VERSION:?PYTHON_VERSION build arg is required}" \
    "${PYTHON_BUILD:?PYTHON_BUILD build arg is required}" \
    "${PYTHON_TRIPLE:?PYTHON_TRIPLE build arg is required}" \
 && apt-get update \
 && apt-get install -y --no-install-recommends curl ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && curl -fsSL "https://github.com/astral-sh/python-build-standalone/releases/download/${PYTHON_BUILD}/cpython-${PYTHON_VERSION}+${PYTHON_BUILD}-${PYTHON_TRIPLE}-install_only_stripped.tar.gz" -o /tmp/python.tar.gz \
 && mkdir -p /src \
 && tar -xzf /tmp/python.tar.gz -C /src \
 && if [ -n "$PYTHON_PACKAGES" ]; then \
      case "$(uname -m)" in \
        x86_64) UV_ARCH=x86_64 ;; \
        aarch64|arm64) UV_ARCH=aarch64 ;; \
        *) echo "unsupported builder architecture: $(uname -m)" >&2; exit 1 ;; \
      esac \
      && curl -fsSL "https://github.com/astral-sh/uv/releases/download/${UV_VERSION}/uv-${UV_ARCH}-unknown-linux-gnu.tar.gz" -o /tmp/uv.tar.gz \
      && mkdir -p /tmp/uvbin \
      && tar -xzf /tmp/uv.tar.gz -C /tmp/uvbin --strip-components=1 \
      && PY_MINOR="${PYTHON_VERSION%.*}" \
      && case "$PYTHON_TRIPLE" in \
           *pc-windows-*) SITE_PACKAGES="/src/python/Lib/site-packages" ;; \
           *) SITE_PACKAGES="/src/python/lib/python${PY_MINOR}/site-packages" ;; \
         esac \
      && mkdir -p "$SITE_PACKAGES" \
      && PACKAGES=$(printf %s "$PYTHON_PACKAGES" | tr "," " ") \
      && (set -f; /tmp/uvbin/uv pip install --python-platform "$PYTHON_TRIPLE" --python-version "$PY_MINOR" --only-binary :all: --target "$SITE_PACKAGES" $PACKAGES) \
    ; fi \
 && cd /src/python && tar -czf /python.tar.gz *

# Export stage: copy it to /, the root docker-embed exports.
FROM scratch AS export
COPY --from=build /python.tar.gz /python.tar.gz
