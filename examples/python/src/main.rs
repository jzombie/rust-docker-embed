use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use docker_embed::docker_embed;
use docker_embed_python_interpreter_service::{PythonInterpreter, embed_python};

docker_embed! {
    name: Assets,
    context: "container",
    dest: "dist",
    out_dir: "container-artifacts/app",
    assert_contains: ("app.py", "HTTPServer"),
}

// The Python version compiled into this binary: the
// version/build fields below are the switch. Change
// them (to a version/build that exists in that
// python-build-standalone release series) and rebuild.
// packages bundles third-party compiled wheels
// (orjson, msgpack), proving cross-platform wheel
// selection in the test below: a wrong-platform wheel
// fails to import. Delete the packages field for a
// stdlib-only tree.
// Its staging slot (derived from name/version/build by
// the macro) is a sibling of Assets' slot, not nested
// inside it: embeds gather recursively, so nesting would
// sweep this tarball into Assets as well.
embed_python! {
    name: Py313,
    version: "3.13.18",
    build: "20261215",
    packages: ["orjson==3.13.0", "msgpack==1.2.4"],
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
        std::fs::write(
            &script,
            "import sys, msgpack, orjson\nprint(sys.version)\nprint(orjson.loads(b'{\"wheel\": true}'))\nprint(msgpack.unpackb(msgpack.packb({'wheel': 2})))\n",
        )
        .expect("write script");
        let mut output = python.run(&script, &[]).expect("run script");
        let stdout = output.stdout_string().expect("stdout");
        let stderr = output.stderr_string().unwrap_or_default();
        assert_eq!(output.exit_code, 0, "{stderr}");
        assert!(stdout.contains("3.13.18"), "wrong version ran: {stdout}");
        assert!(
            stdout.contains("{'wheel': True}"),
            "bundled orjson wheel did not import/run: {stdout}"
        );
        assert!(
            stdout.contains("{'wheel': 2}"),
            "bundled msgpack wheel did not import/run: {stdout}"
        );
    }
}
