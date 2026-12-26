# syntax=docker/dockerfile:1
# Build stage: put the files under /app/dist.
FROM scratch AS build
COPY hello.txt /app/dist/hello.txt
COPY sub/ /app/dist/sub/

# Export stage: copy them to /, the root docker-embed exports.
FROM scratch AS export
COPY --from=build /app/dist/ /
