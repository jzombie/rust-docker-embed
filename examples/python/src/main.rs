use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use docker_embed::docker_embed;
use docker_embed_python_interpreter_service::PythonInterpreter;

docker_embed! {
    name: Assets,
    context: "container",
    dest: "dist",
    out_dir: "container-artifacts",
    assert_contains: ("app.py", "HTTPServer"),
}

fn main() -> ExitCode {
    let python = match PythonInterpreter::instantiate() {
        Ok(python) => python,
        Err(err) => {
            eprintln!("failed to instantiate the embedded Python interpreter: {err}");
            return ExitCode::FAILURE;
        }
    };
    println!("embedded Python tree: {}", python.root().display());

    let Some(script) = Assets::get("dist/app.py") else {
        eprintln!("embedded app script (dist/app.py) is missing");
        return ExitCode::FAILURE;
    };
    let app_path = python.root().join("app.py");
    if let Err(err) = std::fs::write(&app_path, &script.data) {
        eprintln!("failed to write the app script: {err}");
        return ExitCode::FAILURE;
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut child = match python.spawn(&app_path, &args) {
        Ok(child) => child,
        Err(err) => {
            eprintln!("failed to run the embedded Python interpreter: {err}");
            return ExitCode::FAILURE;
        }
    };

    // The script is a long-lived server whose output is captured
    // to temp files by the spawn: drain whatever new lines have
    // landed so its prints stay visible while it runs.
    let mut shown_out = 0usize;
    let mut shown_err = 0usize;
    loop {
        if let Ok(text) = child.stdout_string() {
            if text.len() > shown_out {
                print!("{}", &text[shown_out..]);
                let _ = std::io::stdout().flush();
                shown_out = text.len();
            }
        }
        if let Ok(text) = child.stderr_string() {
            if text.len() > shown_err {
                eprint!("{}", &text[shown_err..]);
                let _ = std::io::stderr().flush();
                shown_err = text.len();
            }
        }
        if let Some(code) = child.try_wait() {
            return ExitCode::from(code as u8);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
