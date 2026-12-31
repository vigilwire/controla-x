mod app;
mod battery;
mod body;
mod caps;
mod demo;
mod fix;
mod follow;
mod idle;
mod live;
mod pack;
mod pc;
mod real;
mod save;
mod scale;
mod stage;
mod state;
mod terminal;
mod turn;
mod ui;
mod view;

use app::{App, Places};
use controla_core::{brand, doctor, AllBackends, Backend, Link, Root, SystemCommands};
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use ui::{AppWindow, Motion};

const POLL: Duration = Duration::from_secs(2);
const CHARGE_STEP: Duration = Duration::from_millis(450);

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let demo = match args.as_slice() {
        [] => false,
        [a] if a == "--demo" => true,
        // For measuring: the demo with the Series X shown first, on the
        // Sticks page, with the left stick rolling without end, or still, or
        // calibrating.
        [a, rest @ ..]
            if a == "--demo"
                && rest.iter().all(|b| {
                    ["series-x", "sticks", "rolling", "still", "calibrate"]
                        .iter()
                        .any(|w| b == *w)
                }) =>
        {
            for b in rest {
                match b.to_str() {
                    Some("series-x") => demo::series_x_first(),
                    Some("sticks") => demo::sticks_first(),
                    Some("still") => demo::still(),
                    Some("calibrate") => demo::calibrate(),
                    _ => demo::rolling(),
                }
            }
            true
        }
        [a] if a == "-h" || a == "--help" => {
            println!(
                "{}\nusage: {} [--demo [series-x]]\n{}",
                brand::DESCRIPTION,
                brand::ID,
                brand::DISCLAIMER
            );
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("usage: {} [--demo [series-x]]", brand::ID);
            return ExitCode::from(2);
        }
    };
    match run(demo) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("cannot open the window: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Whether the desktop asks for less motion. The toolkit knows this only on
/// Windows. Without an answer the app moves.
fn calm() -> bool {
    let says = |program: &str, args: &[&str], words: &[&str]| {
        let output = std::process::Command::new(program).args(args).output();
        output.is_ok_and(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            o.status.success() && text.lines().any(|l| words.contains(&l.trim()))
        })
    };
    let gnome = ["get", "org.gnome.desktop.interface", "enable-animations"];
    // Hyprland has a switch of its own.
    let hyprland = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some();
    says("gsettings", &gnome, &["false"])
        || hyprland
            && says(
                "hyprctl",
                &["getoption", "animations:enabled"],
                &["int: 0", "bool: false"],
            )
}

fn run(demo: bool) -> Result<(), slint::PlatformError> {
    let window = AppWindow::new()?;
    // Only a label for the window manager; fine to go without.
    let _ = slint::set_xdg_app_id(brand::ID);
    window.set_app_name(brand::NAME.into());
    window.global::<Motion>().set_calm(calm());
    // Applied when the window is up, before its first picture.
    TEXT.set(scale::read());
    window.set_footer(
        format!(
            "Version {}. {}",
            env!("CARGO_PKG_VERSION"),
            brand::DISCLAIMER
        )
        .into(),
    );

    let env = |name| std::env::var_os(name).map(PathBuf::from);
    let home = env("HOME");
    let places = Places {
        root: Root::new("/"),
        data_home: pack::data_home(env("XDG_DATA_HOME"), home.clone()),
        home,
        helper: std::sync::Arc::new(save::run_helper),
        pc_helper: std::sync::Arc::new(pc::run_helper),
        stick_helper: std::sync::Arc::new(fix::run_helper),
        listen: app::listener(Root::new("/")),
        start: terminal::starter(),
    };
    let app = App::new(&window, demo, places);

    let charging = Rc::new(Timer::default());
    let weak = window.as_weak();
    charging.start(TimerMode::Repeated, CHARGE_STEP, move || {
        if let Some(window) = weak.upgrade() {
            // 60 is a multiple of every frame count, so the wrap is seamless.
            window.set_step((window.get_step() + 1) % 60);
        }
    });
    charging.stop();
    // Some tab has lines to fill one by one.
    let animating = Rc::new(std::cell::Cell::new(false));
    let weak = window.as_weak();
    let (paced, moving) = (charging.clone(), animating.clone());
    PACE.set(Some(Box::new(move || {
        if let Some(window) = weak.upgrade() {
            app::pace_battery(&window, &paced, moving.get());
        }
    })));

    let read = move || {
        if demo {
            demo::controllers()
        } else {
            AllBackends.controllers(&Root::new("/"))
        }
    };
    let shown = RefCell::new(view::Shown::default());
    let batteries = battery::Batteries::new(Root::new("/"), battery::bluez());
    let bluetooth = std::cell::Cell::new(None);
    let weak = window.as_weak();
    let shown_app = app.clone();
    let refresh = move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let mut controllers = read();
        if !demo {
            batteries.fill(&mut controllers, std::time::Instant::now());
        }
        // The health list counts no missing dongle while one is on Bluetooth:
        // when that changes, it is checked again.
        // A change seen while a check runs waits for the next poll.
        let on = controllers.iter().any(|c| c.link == Link::Bluetooth);
        if !BUSY.get() && bluetooth.replace(Some(on)).is_some_and(|was| was != on) {
            check(&window, demo, &shown_app, false);
        }
        // Also for an unchanged list: a lost or late device is tried again.
        shown_app.retry_live();
        // Also before the list is compared: a quick reconnect looks the same.
        shown_app.track(&controllers);
        shown_app.ask_profile();
        if !shown.borrow_mut().update(&controllers) {
            return;
        }
        window.set_step(0);
        shown_app.set_controllers(&controllers);
        animating.set(view::animating(&view::cards(&controllers)));
        app::pace_battery(&window, &charging, animating.get());
    };
    refresh();
    // The demo never changes, so it needs no polling.
    let poll = Timer::default();
    if !demo {
        poll.start(TimerMode::Repeated, POLL, refresh);
    }

    let weak = window.as_weak();
    let checked_app = app.clone();
    window.on_check_again(move || {
        if let Some(window) = weak.upgrade() {
            check(&window, demo, &checked_app, false);
        }
    });
    // The first screen asks for this every 3 s while it is shown.
    let weak = window.as_weak();
    let rechecked_app = app.clone();
    window.on_recheck(move || {
        if let Some(window) = weak.upgrade() {
            if !BUSY.get() && rechecked_app.may_recheck() {
                check(&window, demo, &rechecked_app, true);
            }
        }
    });
    check(&window, demo, &app, false);

    watch(&window, &app);
    // On Wayland a frame comes when the screen shows the last one, and a
    // frame the window leaves out ends nothing: the frames between two
    // pictures of the turn can be left out.
    // Empty, winit takes X11.
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty()) {
        app.pace_by_screen();
    }

    // The screen scale is only known once the window is up.
    let first = app.clone();
    Timer::single_shot(Duration::ZERO, move || first.show());

    let result = window.run();
    app.stop_live();
    result
}

/// Tells the app what the user does anywhere in the window, and when the
/// screen shows a new picture. Every event goes on to the window as well.
fn watch(window: &AppWindow, app: &Rc<App>) {
    use slint::winit_030::winit::event::WindowEvent;
    use slint::winit_030::{EventResult, WinitWindowAccessor};
    let app = app.clone();
    let weak = window.as_weak();
    let mut pointer = None;
    window.window().on_winit_window_event(move |window, event| {
        match event {
            // Drawn larger by the text factor, on any screen.
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let screen = *scale_factor as f32;
                if let Some(wanted) = wanted(window, Some(screen)) {
                    if !scale::same(wanted, screen) {
                        if scale::apply(window, wanted) {
                            rescaled(&app);
                        }
                        return EventResult::PreventDefault;
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                // The toolkit sets the screen's scale by itself when the
                // window appears; and the factor may have changed.
                if let Some(wanted) = wanted(window, None) {
                    if scale::apply(window, wanted) {
                        rescaled(&app);
                    }
                }
                if let Some(shown) = weak.upgrade() {
                    if shown.get_text_scale() != TEXT.get() {
                        shown.set_text_scale(TEXT.get());
                    }
                }
                if !app.screen_frame() {
                    return EventResult::PreventDefault;
                }
            }
            // Settings changed meanwhile work without a new start.
            WindowEvent::Focused(true) => {
                ask_calm(weak.clone());
                reread(weak.clone());
            }
            // Also sent when nothing moved, as when the window appears.
            WindowEvent::CursorMoved { position, .. } => {
                let at = (position.x, position.y);
                if pointer.replace(at).is_some_and(|old| old != at) {
                    app.touched();
                }
            }
            WindowEvent::KeyboardInput {
                is_synthetic: false,
                ..
            }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::Touch(_) => app.touched(),
            _ => {}
        }
        EventResult::Propagate
    });
}

/// Asks again whether the desktop wants less motion, off the window's
/// thread: the answer takes a program or two. One question at a time.
fn ask_calm(weak: slint::Weak<AppWindow>) {
    static ASKING: AtomicBool = AtomicBool::new(false);
    if ASKING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        let calm = calm();
        ASKING.store(false, Ordering::Release);
        // Fails only when the window is already gone.
        let _ = weak.upgrade_in_event_loop(move |window| {
            window.global::<Motion>().set_calm(calm);
            PACE.with_borrow(|pace| {
                if let Some(pace) = pace {
                    pace();
                }
            });
        });
    });
}

/// The scale the window should be drawn at, from the screen's scale and the
/// text factor; none when `SLINT_SCALE_FACTOR` decides or there is no window.
fn wanted(window: &slint::Window, screen: Option<f32>) -> Option<f32> {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::winit_030::WinitWindowAccessor;
    if std::env::var_os("SLINT_SCALE_FACTOR").is_some() {
        return None;
    }
    let (own, x11) = window.with_winit_window(|w| {
        let raw = w.window_handle().map(|h| h.as_raw());
        let x11 = matches!(raw, Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)));
        (w.scale_factor() as f32, x11)
    })?;
    Some(scale::total(screen.unwrap_or(own), TEXT.get(), x11))
}

/// The pictures are drawn again for the new scale.
fn rescaled(app: &Rc<App>) {
    let app = app.clone();
    Timer::single_shot(Duration::ZERO, move || app.show());
}

/// Asks for the text factor again; the next picture follows a change.
fn reread(weak: slint::Weak<AppWindow>) {
    if READING.replace(true) {
        return;
    }
    std::thread::spawn(move || {
        let text = scale::read();
        // Fails only when the window is already gone.
        let _ = slint::invoke_from_event_loop(move || {
            READING.set(false);
            if TEXT.replace(text) != text {
                if let Some(window) = weak.upgrade() {
                    window.window().request_redraw();
                }
            }
        });
    });
}

thread_local! {
    /// Runs or stops the charging steps after `calm` was asked again.
    static PACE: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    /// The desktop's text factor, on the window's thread.
    static TEXT: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
    /// The text factor is being asked for.
    static READING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The doctor thread answers on the window's thread, where this lives.
    static CHECKED: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
    /// A check runs: never two at once.
    static BUSY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs the doctor in its own thread; the button waits until it is done.
/// A `quiet` one shows nothing until its answer.
fn check(window: &AppWindow, demo: bool, app: &Rc<App>, quiet: bool) {
    if !quiet {
        // One that runs already answers this as well.
        window.set_checking(true);
        window.set_health("Checking...".into());
        window.set_healthy(true);
    }
    if BUSY.replace(true) {
        return;
    }
    app.check_started();
    CHECKED.set(Some(app.clone()));
    std::thread::spawn(move || {
        let checks = if demo {
            demo::checks()
        } else {
            doctor(&Root::new("/"), &SystemCommands)
        };
        // Fails only when the window is already gone.
        let _ = slint::invoke_from_event_loop(move || {
            BUSY.set(false);
            CHECKED.with_borrow(|app| {
                if let Some(app) = app {
                    app.show_checks(&checks);
                }
            });
        });
    });
}
