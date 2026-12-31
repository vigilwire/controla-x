//! Opens the user's own terminal with the driver command. The app runs
//! nothing as root: the terminal shows the command, and `sudo` in it asks.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Where the desktop's "open a terminal" program lives.
pub const OPENER: &str = "usr/bin/xdg-terminal-exec";
const BASH: &str = "/usr/bin/bash";

/// A fixed text: the command comes in as `$1`, is shown, then run.
pub const SCRIPT: &str = r#"printf '%s\n\n' "$1"
( eval "$1" )
if [ $? -eq 0 ]; then
    printf '\n%s\n' 'Done. Restart your computer to finish.'
else
    printf '\n%s\n' 'That did not work. Nothing else was changed after the error above.'
fi
printf '%s\n' 'Press Enter to close.'
read -r _
exit 0
"#;

/// The arguments for the opener: bash, the script, and the command apart.
pub fn args(command: &str) -> Vec<OsString> {
    [BASH, "-c", SCRIPT, "controla-x", command]
        .into_iter()
        .map(OsString::from)
        .collect()
}

/// Starts a program and does not wait for it in this thread. `failed` is
/// called from another thread if it ends with an error at once, as an
/// opener that finds no terminal does.
pub type Start = dyn Fn(&Path, &[OsString], Box<dyn FnOnce() + Send>) -> io::Result<()>;

/// A quick end with an error means the program could not do its work.
const AT_ONCE: Duration = Duration::from_secs(2);

pub fn starter() -> Rc<Start> {
    Rc::new(|program, args, failed| {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let began = Instant::now();
        // Waits for it, so no finished child is left behind.
        std::thread::spawn(move || {
            let ok = child.wait().is_ok_and(|s| s.success());
            if !ok && began.elapsed() < AT_ONCE {
                failed();
            }
        });
        Ok(())
    })
}

/// The opener of this system, if there is one.
pub fn opener(root: &controla_core::Root) -> Option<PathBuf> {
    let path = root.path(OPENER);
    path.is_file().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the script as the terminal would, with bash itself and nothing
    /// on its input: only harmless commands.
    fn run(command: &str) -> String {
        let args = args(command);
        assert_eq!(args[0], BASH);
        let out = Command::new(&args[0])
            .args(&args[1..])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    }

    const DONE: &str = "Done. Restart your computer to finish.";
    const FAILED: &str = "That did not work. Nothing else was changed after the error above.";
    const CLOSE: &str = "Press Enter to close.";

    #[test]
    fn a_command_that_works() {
        assert_eq!(run("true"), format!("true\n\n\n{DONE}\n{CLOSE}\n"));
    }

    #[test]
    fn a_command_that_fails() {
        assert_eq!(run("false"), format!("false\n\n\n{FAILED}\n{CLOSE}\n"));
        // After the error nothing more runs.
        let out = run("echo one && false && echo two");
        let (_, ran) = out.split_once("\n\n").unwrap();
        assert!(ran.starts_with("one\n") && !ran.contains("two"), "{out}");
        assert!(out.ends_with(&format!("{FAILED}\n{CLOSE}\n")), "{out}");
    }

    #[test]
    fn quotes_and_and_reach_bash_as_written() {
        let command = r#"echo "a  b" && echo 'c $HOME' && false || echo "d""#;
        let out = run(command);
        assert_eq!(
            out,
            format!("{command}\n\na  b\nc $HOME\nd\n\n{DONE}\n{CLOSE}\n")
        );
    }

    #[test]
    fn the_command_is_no_part_of_the_script() {
        // Something that would end the script's quoting changes nothing.
        let command = "printf '%s\\n' \"'\" ; exit 3";
        let out = run(command);
        assert!(out.starts_with(&format!("{command}\n\n'\n")), "{out}");
        // `exit` inside the subshell ends only that.
        assert!(out.ends_with(&format!("{FAILED}\n{CLOSE}\n")), "{out}");
    }
}
