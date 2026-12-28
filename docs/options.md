# Options

All fields are optional except `context:`. Unknown or duplicated
fields are compile errors.

| Field | Default | Meaning |
|---|---|---|
| `name` | `Assets` | Name of the generated embedded-assets struct |
| `context` | (required) | Folder holding your Dockerfile; `"."` is the crate root |
| `out_dir` | `"container-artifacts"` | Where built files are staged on disk between builds |
| `dockerfile` | `"Dockerfile"` | Dockerfile path, relative to `context` |
| `dest` | `"dist"` | Asset keys start with `<dest>/…`, e.g. `dist/index.html` |
| `tag` | auto | Image tag for the build |
| `target` | last stage | Build a named stage instead |
| `platform` | host default | `--platform` value |
| `build_args` | `[]` | `--build-arg` values; `{{ env:NAME }}` templates expand |
| `docker_args` | `[]` | Extra verbatim `docker build` arguments |
| `inherit_env` | `[]` | Host env vars available to `{{ env:NAME }}` templates |
| `assert_contains` | none | Fail the compile unless a file contains the given text |
