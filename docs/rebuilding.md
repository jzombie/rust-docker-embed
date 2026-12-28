# How rebuilding works

- **First build** (or after deleting `container-artifacts/`):
  Docker runs. This is the only time Docker is required.
- **Later builds**: if nothing in `embedded-app/` changed, Docker is
  skipped and the already-built files are embedded as-is.
- **Edit a file in `embedded-app/`** and rebuild: Docker runs again
  and the new output is embedded. No manual steps.
- Force a rebuild any time with
  `OXDOCK_EMBED_FORCE_REBUILD=1 cargo build`.

One rule for your Dockerfile: `docker-embed` embeds the **last
stage's whole filesystem** (it builds with
`docker build --output type=local`). So end with a stage holding
exactly the files you want, usually a `scratch` export stage:

```dockerfile
FROM scratch AS export
COPY --from=build /app/dist/ /
```

Anything in that stage ends up in your binary; nothing else does.
