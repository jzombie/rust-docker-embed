# Publishing a crate that uses this

People building your crate downstream may have no Docker, so a
published crate ships the staged `container-artifacts/` tree and
downstream builds embed it without running Docker. Build once
locally so the tree exists, force-include it with `include`
patterns in your `Cargo.toml`, then publish. Two supported flows:

- **Committed tree**: commit `container-artifacts/` and publish
  normally (add `--no-verify` to skip the rebuild check).
- **Uncommitted tree**: gitignore `container-artifacts/`, keep the
  `include` patterns, and publish with
  `cargo publish --allow-dirty --no-verify`. Nothing builds at
  publish time; a fresh clone regenerates the tree with Docker on
  first build.

> [!NOTE]
> Only if `container-artifacts/` is shipped (force-included
> above) does the downloaded package build on another machine
> without Docker, and then only as long as the container inputs
> are unchanged: the fingerprint matches the shipped staged
> tree. Changing those inputs breaks the match, and Docker runs
> again.

Crates that are never published can simply gitignore both
`container-artifacts/` and `.docker-embed/` and regenerate them
locally.
