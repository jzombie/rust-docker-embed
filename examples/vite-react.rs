use oxdock::{guarded_root_from_cargo, oxdock_exec};

fn main() {
    let root = guarded_root_from_cargo!().expect("workspace root");
    let mut output = oxdock_exec!(&root, args: std::env::args().skip(1).collect::<Vec<String>>(), {
        IMPORT [STD];
        WORKSPACE LOCAL;
        LET $tail : LIST<STRING> = ARGV();
        RUN ["cargo", "run", "-p", "docker-embed-vite-react-example", "--", $tail];
    })
    .expect("run wrapper script");
    print!("{}", output.stdout_string().unwrap_or_default());
    eprint!("{}", output.stderr_string().unwrap_or_default());
    if output.exit_code != 0 {
        std::process::exit(output.exit_code);
    }
}
