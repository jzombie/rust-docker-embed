# docker-embed-minimal-example

> [!WARNING]
> **Early alpha:** This project is under active development, and
> documentation may be incomplete or incorrect. It is being published
> early to test the CI and release pipeline, which may not yet be
> fully operational.
>
> Part of the [docker-embed](https://github.com/jzombie/rust-docker-embed) workspace.

The smallest possible `docker-embed` program: a Dockerfile that
copies two text files, embedded into a Rust binary at compile
time. Start here.

```sh
cargo run -p docker-embed-minimal-example
# embedded: dist/hello.txt
# embedded: dist/sub/data.txt
# hello.txt: hello from docker (embedded at compile time)
```

## The three pieces

`embedded-app/Dockerfile` — builds nothing, just exports two files:

```dockerfile
FROM scratch AS build
COPY hello.txt /app/dist/hello.txt
COPY sub/ /app/dist/sub/

FROM scratch AS export
COPY --from=build /app/dist/ /
```

`src/main.rs` — embed, then read the files back as bytes:

```rust
use docker_embed::docker_embed;

docker_embed! {
    name: Assets,
    context: "embedded-app",
    dest: "dist",
    out_dir: "container-artifacts",
    assert_contains: ("hello.txt", "hello from docker"),
}

fn main() {
    let hello = Assets::get("dist/hello.txt").unwrap();
    println!("hello.txt: {}", String::from_utf8_lossy(&hello.data));
}
```

`build.rs` — one line so new files in `embedded-app/` are noticed:

```rust
fn main() {
    docker_embed::watch("embedded-app");
}
```

Edit `embedded-app/hello.txt` and run again: the bytes printed
change, with no manual steps. Delete `container-artifacts/` and
run again: Docker rebuilds from scratch. Leave everything alone
and run again: Docker is skipped and the staged files are reused.

The [main README](../../README.md) explains the full flow,
including serving the embedded files over HTTP.

## License

`docker-embed-minimal-example` is distributed under the terms of either the [MIT License](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-MIT) or the [Apache License (Version 2.0)](https://github.com/jzombie/rust-docker-embed/blob/main/LICENSE-APACHE), at your option.
