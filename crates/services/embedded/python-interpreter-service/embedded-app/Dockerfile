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
# Explicit exclusions (see embed_python!'s `exclude`
# field), applied literally before repacking:
# directory names deleted at any depth under site-packages,
# and site-packages-relative paths deleted exactly. Both
# comma-separated literal names (no globs), empty for no
# exclusions. Nothing is inferred beyond these two lists,
# and any symlink in the site-packages path or an excluded
# path is rejected instead of deleting through it.
ARG PYTHON_EXCLUDE_DIRS=""
ARG PYTHON_EXCLUDE_PATHS=""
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
# The final tar archives every top-level entry of the
# install tree (dotfiles included, unlike a `*` glob)
# without a leading `./` entry, which OxDock's UNARCHIVE
# rejects as an empty path.
RUN : "${PYTHON_VERSION:?PYTHON_VERSION build arg is required}" \
    "${PYTHON_BUILD:?PYTHON_BUILD build arg is required}" \
    "${PYTHON_TRIPLE:?PYTHON_TRIPLE build arg is required}" \
 && apt-get update \
 && apt-get install -y --no-install-recommends curl ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && curl -fsSL "https://github.com/astral-sh/python-build-standalone/releases/download/${PYTHON_BUILD}/cpython-${PYTHON_VERSION}+${PYTHON_BUILD}-${PYTHON_TRIPLE}-install_only_stripped.tar.gz" -o /tmp/python.tar.gz \
 && if [ -n "$PYTHON_SHA256_MAP" ]; then \
      PYTHON_SHA256=""; \
      for entry in $(printf %s "$PYTHON_SHA256_MAP" | tr "," " "); do case "$entry" in "$PYTHON_TRIPLE="*) PYTHON_SHA256="${entry#*=}" ;; esac; done; \
      if [ -z "$PYTHON_SHA256" ]; then echo "PYTHON_SHA256_MAP has no entry for PYTHON_TRIPLE=$PYTHON_TRIPLE" >&2; exit 1; fi; \
    fi \
 && if [ -n "$PYTHON_SHA256" ]; then echo "${PYTHON_SHA256}  /tmp/python.tar.gz" | sha256sum -c -; fi \
 && mkdir -p /src \
 && tar -xzf /tmp/python.tar.gz -C /src \
 && PY_MINOR="${PYTHON_VERSION%.*}" \
 && case "$PYTHON_TRIPLE" in \
      *pc-windows-*) SITE_PACKAGES="/src/python/Lib/site-packages" ;; \
      *) SITE_PACKAGES="/src/python/lib/python${PY_MINOR}/site-packages" ;; \
    esac \
 && if [ -n "$PYTHON_PACKAGES" ]; then \
      case "$(uname -m)" in \
        x86_64) UV_ARCH=x86_64; UV_SHA256=$UV_SHA256_X86_64 ;; \
        aarch64|arm64) UV_ARCH=aarch64; UV_SHA256=$UV_SHA256_AARCH64 ;; \
        *) echo "unsupported builder architecture: $(uname -m)" >&2; exit 1 ;; \
      esac \
      && curl -fsSL "https://github.com/astral-sh/uv/releases/download/${UV_VERSION}/uv-${UV_ARCH}-unknown-linux-gnu.tar.gz" -o /tmp/uv.tar.gz \
      && echo "${UV_SHA256}  /tmp/uv.tar.gz" | sha256sum -c - \
      && mkdir -p /tmp/uvbin \
      && tar -xzf /tmp/uv.tar.gz -C /tmp/uvbin --strip-components=1 \
      && mkdir -p "$SITE_PACKAGES" \
      && PACKAGES=$(printf %s "$PYTHON_PACKAGES" | tr "," " ") \
      && (set -f; /tmp/uvbin/uv pip install --python-platform "$PYTHON_TRIPLE" --python-version "$PY_MINOR" --only-binary :all: --target "$SITE_PACKAGES" -- $PACKAGES) \
    ; fi \
 && if [ -n "$PYTHON_EXCLUDE_DIRS$PYTHON_EXCLUDE_PATHS" ] && { [ -d "$SITE_PACKAGES" ] || [ -L "$SITE_PACKAGES" ]; }; then \
      (set -f; IFS=/; cur=""; \
      for comp in $SITE_PACKAGES; do \
        if [ -n "$comp" ]; then \
          cur="$cur/$comp"; \
          if [ -L "$cur" ]; then echo "site-packages path component $cur is a symlink, refusing to prune through it" >&2; exit 1; fi; \
        fi; \
      done) \
      && if [ -n "$PYTHON_EXCLUDE_DIRS" ]; then \
           (set -f; PRED=""; \
           for d in $(printf %s "$PYTHON_EXCLUDE_DIRS" | tr "," " "); do PRED="$PRED -o -name $d"; done; \
           find "$SITE_PACKAGES" -mindepth 1 -type d \( ${PRED# -o } \) -prune -exec rm -rf {} +); \
         fi \
      && if [ -n "$PYTHON_EXCLUDE_PATHS" ]; then \
           (set -f; for p in $(printf %s "$PYTHON_EXCLUDE_PATHS" | tr "," " "); do \
             target="$SITE_PACKAGES"; rest=$p; \
             while [ "$rest" != "${rest#*/}" ]; do \
               comp=${rest%%/*}; rest=${rest#*/}; target="$target/$comp"; \
               if [ -L "$target" ]; then echo "exclude path $p crosses symlink $target, refusing to delete through it" >&2; exit 1; fi; \
             done; \
             rm -rf "$SITE_PACKAGES/$p"; \
           done); \
         fi \
    ; fi \
 && (cd /src/python && find . -mindepth 1 -maxdepth 1 -printf '%f\0' | tar --null -T - -czf /python.tar.gz)

# Export stage: copy it to /, the root docker-embed exports.
FROM scratch AS export
COPY --from=build /python.tar.gz /python.tar.gz
