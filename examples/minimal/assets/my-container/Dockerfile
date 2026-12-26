# syntax=docker/dockerfile:1
#
# Minimal generic container: no base image to pull, no build steps —
# the final (only) stage is a pure scratch export stage whose
# filesystem is exactly the tree docker-embed embeds:
#   /hello.txt, /sub/data.txt
#
# Real Dockerfiles should keep this shape at the end:
#
#   FROM scratch AS export
#   COPY --from=build /app/dist/ /
#
# and let `docker build --output type=local,dest=...` (issued by the
# generated OxDock script) write that stage out to the host.
FROM scratch
COPY hello.txt /hello.txt
COPY sub/ /sub/
