use docker_embed::docker_embed;

// The context path is deliberately multi-segment and hyphenated
// (`assets/my-container`): the generated OxDock script must keep it
// bare in the COPY source so OxDock's fingerprint walker tracks the
// literal directory head.
docker_embed! {
    name: Assets,
    context: "assets/my-container",
    assert_contains: ("hello.txt", "hello from docker"),
}

fn main() {
    for key in Assets::iter() {
        println!("embedded: {key}");
    }

    let hello =
        Assets::get("assets/my-container/dist/hello.txt").expect("hello.txt must be embedded");
    let data = Assets::get("assets/my-container/dist/sub/data.txt")
        .expect("sub/data.txt must be embedded");

    println!("hello.txt: {}", String::from_utf8_lossy(&hello.data));
    println!("sub/data.txt: {}", String::from_utf8_lossy(&data.data));
}
