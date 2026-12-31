mod render;

use controla_core::{doctor, AllBackends, Backend, Root, Status, SystemCommands};
use std::io::Write;
use std::process::ExitCode;

const USAGE: &str = "usage: controla <status|doctor> [--json]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let root = Root::new("/");

    let (output, code) = match args.as_slice() {
        ["status"] => (render::status(&AllBackends.controllers(&root)), 0),
        ["status", "--json"] => (render::status_json(&AllBackends.controllers(&root)), 0),
        ["doctor", rest @ ..] if matches!(rest, [] | ["--json"]) => {
            let checks = doctor(&root, &SystemCommands);
            let failed = checks.iter().any(|c| c.status == Status::Fail);
            let text = if rest.is_empty() {
                render::doctor(&checks)
            } else {
                render::doctor_json(&checks)
            };
            (text, u8::from(failed))
        }
        ["-h" | "--help"] => (format!("{USAGE}\n"), 0),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    // A closed pipe (`controla status | head -1`) is not an error.
    let _ = std::io::stdout().write_all(output.as_bytes());
    ExitCode::from(code)
}
