# syntax=docker/dockerfile:1

# Build stage: fetch the standalone CPython for $PYTHON_TRIPLE and repack it, beside app.py.
FROM debian:bookworm-slim AS build
ARG PYTHON_VERSION=3.13.18
ARG PYTHON_BUILD=20261215
ARG PYTHON_TRIPLE=x86_64-unknown-linux-gnu
RUN apt-get update \
 && apt-get install -y --no-install-recommends curl ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && curl -fsSL "https://github.com/astral-sh/python-build-standalone/releases/download/${PYTHON_BUILD}/cpython-${PYTHON_VERSION}+${PYTHON_BUILD}-${PYTHON_TRIPLE}-install_only_stripped.tar.gz" -o /tmp/python.tar.gz \
 && mkdir -p /src \
 && tar -xzf /tmp/python.tar.gz -C /src \
 && cd /src/python && tar -czf /python.tar.gz *
COPY app.py /app.py

# Export stage: copy them to /, the root docker-embed exports.
FROM scratch AS export
COPY --from=build /python.tar.gz /python.tar.gz
COPY --from=build /app.py /app.py
