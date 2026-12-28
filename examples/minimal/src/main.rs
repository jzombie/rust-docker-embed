use docker_embed::docker_embed;

docker_embed! {
    name: Assets,
    context: "embedded-app",
    dest: "dist",
    out_dir: "container-artifacts",
    assert_contains: ("hello.txt", "hello from docker"),
}

fn main() {
    for key in Assets::iter() {
        println!("embedded: {key}");
    }

    let hello = Assets::get("dist/hello.txt").expect("hello.txt must be embedded");
    let data = Assets::get("dist/sub/data.txt").expect("sub/data.txt must be embedded");

    println!("hello.txt: {}", String::from_utf8_lossy(&hello.data));
    println!("sub/data.txt: {}", String::from_utf8_lossy(&data.data));
}
