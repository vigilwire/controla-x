//! The desktop's "larger text": the whole window is drawn larger by this
//! factor, on top of the screen's own scale.

use slint::platform::WindowEvent;

/// The factor `gsettings` printed: 1.0 unless it is a number in 1..=3.
pub fn parse(ok: bool, output: &str) -> f32 {
    let factor = output.trim().parse::<f32>().unwrap_or(1.0);
    if ok && (1.0..=3.0).contains(&factor) {
        factor
    } else {
        1.0
    }
}

/// The desktop's text factor, asked with `gsettings` as `calm()` asks.
pub fn read() -> f32 {
    let output = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "text-scaling-factor"])
        .output();
    match output {
        Ok(o) => parse(o.status.success(), &String::from_utf8_lossy(&o.stdout)),
        Err(_) => 1.0,
    }
}

/// The scale to draw at, from the screen's scale as the window system tells
/// it. On X11 GNOME's settings daemon already puts the text factor into
/// Xft/DPI, which is the screen scale there: a whole multiple of the factor
/// means it is in already.
pub fn total(screen: f32, text: f32, x11: bool) -> f32 {
    let times = screen / text;
    let included = x11 && times >= 0.99 && (times - times.round()).abs() < 0.01;
    if included {
        screen
    } else {
        screen * text
    }
}

/// Whether two scales are the same for drawing.
pub fn same(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

/// Draws the window at this scale: the window keeps its size on the screen,
/// so it has less room. Says whether anything changed.
pub fn apply(window: &slint::Window, scale: f32) -> bool {
    if same(window.scale_factor(), scale) {
        return false;
    }
    window.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    // At once, so the toolkit never sees the old room at the new scale: it
    // would ask the window system for that size in its own units.
    let size = window.size().to_logical(scale);
    window.dispatch_event(WindowEvent::Resized { size });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_sensible_factors() {
        for (ok, text, factor) in [
            (true, "1.0\n", 1.0),
            (true, "1.25\n", 1.25),
            (true, "2\n", 2.0),
            (true, "3.0", 3.0),
            (true, " 1.5 \n", 1.5),
            // Out of range: not clamped, ignored.
            (true, "3.5\n", 1.0),
            (true, "0.8\n", 1.0),
            (true, "0\n", 1.0),
            (true, "-2\n", 1.0),
            (true, "NaN\n", 1.0),
            (true, "nan\n", 1.0),
            (true, "inf\n", 1.0),
            (true, "-inf\n", 1.0),
            (true, "", 1.0),
            (true, "large\n", 1.0),
            (true, "uint32 2\n", 1.0),
            (true, "2,0\n", 1.0),
            (true, "No such key \"text-scaling-factor\"\n", 1.0),
            // gsettings failed, whatever it printed.
            (false, "2.0\n", 1.0),
            (false, "", 1.0),
        ] {
            assert_eq!(parse(ok, text), factor, "{ok} {text:?}");
        }
    }

    #[test]
    fn the_scale_is_the_screen_times_the_text() {
        for (screen, text, x11, want) in [
            (1.0, 1.0, false, 1.0),
            (1.0, 2.0, false, 2.0),
            (1.5, 2.0, false, 3.0),
            (1.25, 1.5, false, 1.875),
            (2.0, 1.0, true, 2.0),
            // X11 GNOME: Xft/DPI holds the text factor, times a whole scale.
            (1.5, 1.5, true, 1.5),
            (3.0, 1.5, true, 3.0),
            (2.0, 2.0, true, 2.0),
            // Not a whole multiple: the factor is not in it.
            (1.0, 1.5, true, 1.5),
            (1.0, 2.0, true, 2.0),
        ] {
            let got = total(screen, text, x11);
            assert!(same(got, want), "{screen} {text} {x11}: {got}");
        }
    }
}
