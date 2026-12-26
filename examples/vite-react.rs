use oxdock::{oxdock, oxdock_parser, run_steps_with_lazy_snapshot, ExecIo, GuardedPath};

fn main() {
    let steps: Vec<oxdock_parser::Step> = oxdock! {
        IMPORT [STD];
        TYPE STRINGS = LIST<STRING>;
        WORKSPACE LOCAL;
        LET $tail : STRINGS = ARGV();
        RUN ["cargo", "run", "--quiet", "-p", "docker-embed-vite-react-example", "--", $tail];
    };
    let root = match GuardedPath::new_root_from_str(env!("CARGO_MANIFEST_DIR")) {
        Ok(root) => root,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    };
    let mut io = ExecIo::default();
    io.set_script_args(
        std::env::args_os()
            .skip(1)
            .map(|arg| arg.to_string_lossy().into_owned()),
    );
    if let Err(err) = run_steps_with_lazy_snapshot(&root, &steps, io) {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
