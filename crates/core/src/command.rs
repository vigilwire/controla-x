use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

/// External commands, behind a trait so tests can fake them.
pub trait Commands {
    /// Runs a command and feeds each output line to `each`.
    /// Returns false if it could not run, be read, or exited with an error.
    fn lines(&self, program: &str, args: &[&str], each: &mut dyn FnMut(&str)) -> bool;
}

pub struct SystemCommands;

impl Commands for SystemCommands {
    fn lines(&self, program: &str, args: &[&str], each: &mut dyn FnMut(&str)) -> bool {
        let child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else {
            return false;
        };
        let mut complete = true;
        if let Some(out) = child.stdout.take() {
            // Line by line: a kernel log full of errors can be large.
            for line in BufReader::new(out).split(b'\n') {
                match line {
                    Ok(bytes) => each(&String::from_utf8_lossy(&bytes)),
                    Err(_) => {
                        complete = false;
                        break;
                    }
                }
            }
        }
        let success = child.wait().is_ok_and(|s| s.success());
        complete && success
    }
}
