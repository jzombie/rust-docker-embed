# syntax=docker/dockerfile:1

# Build stage: fetch the standalone CPython for $PYTHON_TRIPLE and repack it.
FROM debian:bookworm-slim AS build
ARG PYTHON_VERSION
ARG PYTHON_BUILD
ARG PYTHON_TRIPLE
RUN : "${PYTHON_VERSION:?PYTHON_VERSION build arg is required}" \
    "${PYTHON_BUILD:?PYTHON_BUILD build arg is required}" \
    "${PYTHON_TRIPLE:?PYTHON_TRIPLE build arg is required}" \
 && apt-get update \
 && apt-get install -y --no-install-recommends curl ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && curl -fsSL "https://github.com/astral-sh/python-build-standalone/releases/download/${PYTHON_BUILD}/cpython-${PYTHON_VERSION}+${PYTHON_BUILD}-${PYTHON_TRIPLE}-install_only_stripped.tar.gz" -o /tmp/python.tar.gz \
 && mkdir -p /src \
 && tar -xzf /tmp/python.tar.gz -C /src \
 && cd /src/python && tar -czf /python.tar.gz *

# Export stage: copy it to /, the root docker-embed exports.
FROM scratch AS export
COPY --from=build /python.tar.gz /python.tar.gz
