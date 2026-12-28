use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use docker_embed::docker_embed;
use docker_embed_python_interpreter_service::PythonInterpreter;

docker_embed! {
    name: Assets,
    context: "container",
    dest: "dist",
    out_dir: "container-artifacts/app",
    assert_contains: ("app.py", "HTTPServer"),
}

// The Python version compiled into this binary: the
// PYTHON_VERSION / PYTHON_BUILD pair below is the switch.
// Change it (to a version/build that exists in that
// python-build-standalone release series) and rebuild.
// Its staging slot is a sibling of Assets' slot, not nested
// inside it: embeds gather recursively, so nesting would
// sweep this tarball into Assets as well.
docker_embed! {
    name: Py313,
    context: "container-python",
    dest: "dist",
    out_dir: "container-artifacts/python-3.13.18-20261215/{{ env:OXDOCK_PYTHON_TRIPLE }}",
    build_args: [
        "PYTHON_VERSION=3.13.18",
        "PYTHON_BUILD=20261215",
        "PYTHON_TRIPLE={{ env:OXDOCK_PYTHON_TRIPLE }}",
    ],
    inherit_env: [OXDOCK_PYTHON_TRIPLE],
}

fn main() -> ExitCode {
    let python = match PythonInterpreter::instantiate::<Py313>() {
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
        if let Ok(text) = child.stdout_string()
            && text.len() > shown_out
        {
            print!("{}", &text[shown_out..]);
            let _ = std::io::stdout().flush();
            shown_out = text.len();
        }
        if let Ok(text) = child.stderr_string()
            && text.len() > shown_err
        {
            eprint!("{}", &text[shown_err..]);
            let _ = std::io::stderr().flush();
            shown_err = text.len();
        }
        if let Some(code) = child.try_wait() {
            return ExitCode::from(code as u8);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_python_runs_a_script() {
        let python = PythonInterpreter::instantiate::<Py313>().expect("instantiate Py313");
        let script = python.root().join("version.py");
        std::fs::write(&script, "import sys; print(sys.version)\n").expect("write script");
        let mut output = python.run(&script, &[]).expect("run script");
        let stdout = output.stdout_string().expect("stdout");
        let stderr = output.stderr_string().unwrap_or_default();
        assert_eq!(output.exit_code, 0, "{stderr}");
        assert!(stdout.contains("3.13.18"), "wrong version ran: {stdout}");
    }
}
