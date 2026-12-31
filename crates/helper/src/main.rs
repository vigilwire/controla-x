//! Saves changed settings to an Xbox controller. The only part of Controla-X
//! that runs as root: started through pkexec, which asks for the password, and
//! by udev when a controller connects.
//!
//! usage: controla-x-save gip0.0 profile-1:upper-right-paddle:B:A ...
//!        controla-x-save --pc gip0.0 input43 Share:Share:A ...
//!        controla-x-save --sticks gip0.0 input43 was:<54 hex> left:<7 numbers> right:<7 numbers>
//!        controla-x-save --sticks gip0.0 input43 was:<54 hex> normal
//!        controla-x-save --restore gip0.0
//!
//! Over Bluetooth the name is the HID device, such as 0005:045E:0B13.0012, for
//! `--pc`, `--sticks` and `--restore`; the profile form stays refused there.

use controla_core::write::{save, Device, Edit, Failure};
use controla_core::{pc, stickfix, Root};
use std::io::Write;
use std::process::ExitCode;

/// More than all parts of all profiles.
const MOST: usize = 69;

fn main() -> ExitCode {
    // pkexec ends its program with the one that started it, and a save must
    // not stop halfway because a window was closed.
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        // SAFETY: ignoring a signal installs no handler.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
    // Fixed on purpose: nothing from outside may point it elsewhere.
    match run(&Root::new("/"), std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            // Nobody may be listening any more.
            let _ = writeln!(std::io::stderr(), "{}", failure.why());
            ExitCode::from(failure.status())
        }
    }
}

fn run(root: &Root, args: Vec<String>) -> Result<(), Failure> {
    let refused = |why: &str| Failure::Refused(why.into());
    match args.first().map(String::as_str) {
        Some("--pc") => return run_pc(root, &args[1..]),
        Some("--sticks") => return run_sticks(root, &args[1..]),
        Some("--restore") => {
            let [controller] = &args[1..] else {
                return Err(refused("name one controller to restore"));
            };
            return stickfix::restore_both(root, controller);
        }
        _ => {}
    }
    let [controller, edits @ ..] = args.as_slice() else {
        return Err(refused("no controller was named"));
    };
    if edits.len() > MOST {
        return Err(refused("too many changes"));
    }
    let edits: Vec<Edit> = edits
        .iter()
        .map(|text| Edit::parse(text))
        .collect::<Option<_>>()
        .ok_or_else(|| refused("a change is not understood"))?;
    let mut device = Device::new(root, controller)
        .ok_or_else(|| refused("this is not the name of a controller"))?;
    save(&mut device, &edits)
}

/// `gip0.0 input43 Share:Share:A ...`
fn run_pc(root: &Root, args: &[String]) -> Result<(), Failure> {
    let refused = |why: &str| Failure::Refused(why.into());
    let [controller, connection, edits @ ..] = args else {
        return Err(refused("no controller was named"));
    };
    if edits.len() > pc::MOST {
        return Err(refused("too many changes"));
    }
    let edits: Vec<pc::Edit> = edits
        .iter()
        .map(|text| pc::Edit::parse(text))
        .collect::<Option<_>>()
        .ok_or_else(|| refused("a change is not understood"))?;
    pc::save(root, controller, connection, &edits)
}

/// `gip0.0 input43 was:<hex> left:... right:...` or `... normal`
fn run_sticks(root: &Root, args: &[String]) -> Result<(), Failure> {
    let [controller, connection, words @ ..] = args else {
        return Err(Failure::Refused("no controller was named".into()));
    };
    // was, left, right: more is always refused.
    if words.len() > 3 {
        return Err(Failure::Refused("too many changes".into()));
    }
    let request = stickfix::Request::parse(words).map_err(Failure::Refused)?;
    stickfix::save(root, controller, connection, &request)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Never the real system: a folder that does not exist.
    fn nowhere() -> Root {
        Root::new("/nonexistent/controla-x-helper-test")
    }

    fn run_with(args: &[&str]) -> Result<(), Failure> {
        run(&nowhere(), args.iter().map(|a| a.to_string()).collect())
    }

    #[test]
    fn bad_command_lines_are_refused() {
        let edit = "Share:Share:A";
        let was = format!("was:{}", stickfix::StickFix::default());
        let many: Vec<&str> = ["--pc", "gip0.0", "input4"]
            .into_iter()
            .chain(std::iter::repeat_n(edit, 18))
            .collect();
        for (args, text) in [
            (vec![], "no controller"),
            (vec!["--pc"], "no controller"),
            (vec!["--pc", "gip0.0"], "no controller"),
            (vec!["--pc", "gip0.0", "input4"], "nothing to change"),
            (vec!["--pc", "gip0.0", "input4", "A:A"], "not understood"),
            (
                vec!["--pc", "gip0.0", "input4", "profile-1:A:A:B"],
                "not understood",
            ),
            (
                vec!["--pc", "gip0.0", "", edit],
                "not the name of a connection",
            ),
            (vec!["--pc", "../gip0.0", "input4", edit], "not the name"),
            (vec!["--pc", "gip0.0", "input4", edit], "offers no settings"),
            (many, "too many"),
            (vec!["--restore"], "one controller"),
            (vec!["--restore", "gip0.0", "gip1.0"], "one controller"),
            (vec!["--restore", "gip0"], "not the name"),
            (vec!["--sticks"], "no controller"),
            (vec!["--sticks", "gip0.0"], "no controller"),
            (vec!["--sticks", "gip0.0", "input4"], "not given"),
            (
                vec!["--sticks", "gip0.0", "input4", &was],
                "nothing to change",
            ),
            (vec!["--sticks", "gip0.0", "input4", "normal"], "not given"),
            (
                vec!["--sticks", "gip0.0", "input4", &was, "normal", "normal"],
                "twice",
            ),
            (
                vec!["--sticks", "gip0.0", "input4", &was, "up:1"],
                "not understood",
            ),
            (
                vec!["--sticks", "gip0.0", "input4", &was, "a", "b", "c"],
                "too many",
            ),
            (
                vec!["--sticks", "gip0.0", "", &was, "normal"],
                "not the name of a connection",
            ),
            (
                vec!["--sticks", "../gip0.0", "input4", &was, "normal"],
                "not the name",
            ),
            (
                vec!["--sticks", "gip0.0", "input4", &was, "normal"],
                "offers no stick correction",
            ),
            (
                vec!["--sticks", "0005:045E:0B13.0012", "input4", &was, "normal"],
                "not the name",
            ),
            (
                vec!["--sticks", "0005:045e:0b13.0012", "input4", &was, "normal"],
                "not the name",
            ),
            (
                vec!["--pc", "0005:045E:0B13.0012", "input4", edit],
                "not the name",
            ),
            (
                vec!["--pc", "0005:045E:0B13.0012", "", edit],
                "not the name of a connection",
            ),
            (
                vec!["--pc", "0005:045E:0B13.0012/..", "input4", edit],
                "not the name",
            ),
            (vec!["--restore", "0005:045E:0B13.0012"], "not the name"),
            (vec!["--restore", "0005:045E:0B13.0012/.."], "not the name"),
            (
                vec!["0005:045E:0B13.0012", "profile-1:A:A:B"],
                "not the name",
            ),
            (vec!["gip0.0", "Share:Share:A"], "not understood"),
            (vec!["../gip0.0", "profile-1:A:A:B"], "not the name"),
        ] {
            let failure = run_with(&args).unwrap_err();
            assert_eq!(failure.status(), 10, "{args:?}");
            assert!(failure.why().contains(text), "{args:?}: {}", failure.why());
        }
    }

    #[test]
    fn a_restore_without_settings_does_nothing() {
        assert_eq!(run_with(&["--restore", "gip0.0"]), Ok(()));
    }
}
