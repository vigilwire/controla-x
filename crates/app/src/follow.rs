//! Which controller the window shows: the one in the user's hands. The rules
//! are in [`Follow::decide`], without a window; the listeners that hear a
//! press on the other controllers are threads of [`live::Reader`], read-only.

use crate::live::{self, Reader, Source, Update};
use crate::real::Identity;
use controla_core::live::LiveState;
use std::collections::BTreeSet;
use std::io;

/// Something that happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The controllers connected now, in the order of their tabs.
    List(Vec<Identity>),
    /// A button or the D-pad was pressed on this one.
    Press(Identity),
    /// The window shows this one now, as after a click on its tab.
    Shown(Option<Identity>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Switch(Identity),
    /// Its tab gets a mark; a click on it works as always.
    Mark(Identity),
    Nothing,
}

/// What the window knows about the controllers. Identities are name, kind
/// and connection: two controllers can swap their names between two polls.
#[derive(Debug, Default)]
pub struct Follow {
    known: Vec<Identity>,
    shown: Option<Identity>,
    marked: Vec<Identity>,
}

/// The highest input number of a connection; `None` without one.
fn number(connection: &str) -> Option<u64> {
    let numbers = connection
        .split(' ')
        .filter_map(|n| n.strip_prefix("input"));
    numbers.filter_map(|n| n.parse().ok()).max()
}

/// The one connected last: the highest input number. Of equals the first.
fn latest<'a>(ids: impl Iterator<Item = &'a Identity>) -> Option<&'a Identity> {
    ids.fold(None, |best: Option<&Identity>, id| match best {
        Some(b) if number(&b.connection) >= number(&id.connection) => Some(b),
        _ => Some(id),
    })
}

impl Follow {
    /// What to do about an event. `busy` is true while the shown controller
    /// must not be taken away: unsaved changes, a save or its password
    /// window, a slider held, a vibration, or the health page.
    pub fn decide(&mut self, event: Event, busy: bool) -> Decision {
        let decision = match event {
            Event::Shown(shown) => {
                self.marked.retain(|m| Some(m) != shown.as_ref());
                self.shown = shown;
                Decision::Nothing
            }
            Event::List(ids) => {
                self.marked.retain(|m| ids.contains(m));
                // Without an input device it has only begun to connect: it
                // arrives once it has one, and may turn out an Elite then.
                let new: Vec<&Identity> = ids
                    .iter()
                    .filter(|i| !self.known.contains(i) && number(&i.connection).is_some())
                    .collect();
                let gone = self.shown.as_ref().is_none_or(|s| !ids.contains(s));
                let arrived = latest(new.into_iter()).cloned();
                let decision = match arrived {
                    // There is nothing to take away from a controller that left.
                    _ if gone => latest(ids.iter()).map_or(Decision::Nothing, |id| {
                        let new = arrived.unwrap_or_else(|| id.clone());
                        Decision::Switch(new)
                    }),
                    // Already shown, as a click on its tab may have done.
                    Some(id) if self.shown.as_ref() == Some(&id) => Decision::Nothing,
                    Some(id) if busy => Decision::Mark(id),
                    Some(id) => Decision::Switch(id),
                    None => Decision::Nothing,
                };
                self.known = ids;
                if self.shown.as_ref().is_some_and(|s| !self.known.contains(s)) {
                    self.shown = None;
                }
                decision
            }
            Event::Press(id) => {
                if self.shown.as_ref() == Some(&id) || !self.known.contains(&id) {
                    Decision::Nothing
                } else if busy {
                    Decision::Mark(id)
                } else {
                    Decision::Switch(id)
                }
            }
        };
        match &decision {
            Decision::Switch(id) => {
                self.marked.retain(|m| m != id);
                self.shown = Some(id.clone());
            }
            Decision::Mark(id) if !self.marked.contains(id) => self.marked.push(id.clone()),
            _ => {}
        }
        decision
    }

    pub fn shown(&self) -> Option<&Identity> {
        self.shown.as_ref()
    }

    /// Whether the tab of this controller has a mark.
    pub fn marked(&self, id: &str, elite: bool) -> bool {
        self.marked.iter().any(|m| m.id == id && m.elite == elite)
    }
}

/// What a listener heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heard {
    Press,
    /// The device went away; its thread has ended.
    Gone,
}

/// Tells new presses from what is held: the first state is held already.
/// Sticks and triggers are no presses, and neither is letting go.
#[derive(Debug, Default)]
pub struct Presses(Option<BTreeSet<&'static str>>);

impl Presses {
    pub fn fresh(&mut self, state: &LiveState) -> bool {
        let before = self.0.replace(state.pressed.clone());
        before.is_some_and(|before| state.pressed.iter().any(|p| !before.contains(p)))
    }
}

/// Starts a thread that tells only of new presses, and of the end. It sleeps
/// in the kernel until the device has something; drift wakes only it.
pub fn listen(
    source: impl Source,
    mut tell: impl FnMut(Heard) + Send + 'static,
) -> io::Result<Reader> {
    let mut presses = Presses::default();
    Reader::start(source, move |update| match update {
        Update::State(state, ..) if presses.fresh(&state) => tell(Heard::Press),
        Update::State(..) => {}
        Update::Gone => tell(Heard::Gone),
    })
}

/// Starts a listener for a controller, with the number its messages carry.
/// `None` if it cannot be read: no node yet, or no permission.
pub type Start = dyn Fn(&Identity, u64) -> Option<Reader>;

/// The listeners of the controllers that are not shown.
#[derive(Default)]
pub struct Listeners {
    open: Vec<(Identity, u64, Option<Reader>)>,
    generation: u64,
}

impl Listeners {
    /// Listens to exactly these. Those that could not be opened are tried
    /// again only with `retry`. Dropping a reader ends and joins its thread.
    pub fn listen_to(&mut self, wanted: &[Identity], retry: bool, start: &Start) {
        self.open.retain(|(id, ..)| wanted.contains(id));
        for id in wanted {
            let found = self.open.iter().position(|o| o.0 == *id);
            if found.is_some_and(|i| self.open[i].2.is_some() || !retry) {
                continue;
            }
            self.generation += 1;
            let reader = start(id, self.generation);
            match found {
                Some(i) => (self.open[i].1, self.open[i].2) = (self.generation, reader),
                None => self.open.push((id.clone(), self.generation, reader)),
            }
        }
    }

    /// Whose message this is; `None` if it is late. After `Gone` the reader
    /// is dropped, and the next retry opens the device again.
    pub fn heard(&mut self, generation: u64, heard: Heard) -> Option<Identity> {
        let found = self
            .open
            .iter_mut()
            .find(|o| o.1 == generation && o.2.is_some())?;
        if heard == Heard::Gone {
            found.2 = None;
        }
        Some(found.0.clone())
    }

    /// How many threads run.
    #[cfg(test)]
    pub fn running(&self) -> usize {
        self.open.iter().filter(|o| o.2.is_some()).count()
    }

    pub fn clear(&mut self) {
        self.open.clear();
    }
}

/// Opens the event node of a controller read-only and listens to it.
pub fn open_device(
    node: &str,
    kind: controla_core::Kind,
    tell: impl FnMut(Heard) + Send + 'static,
) -> Option<Reader> {
    let source = live::Evdev::open(node, kind).ok()?;
    listen(source, tell).ok()
}

/// A listener on a socket instead of a device, for the tests of the window.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::net::UnixStream;

    struct Quiet(UnixStream);

    impl AsRawFd for Quiet {
        fn as_raw_fd(&self) -> RawFd {
            self.0.as_raw_fd()
        }
    }

    impl Source for Quiet {
        fn snapshot(&mut self) -> io::Result<LiveState> {
            Ok(LiveState::default())
        }

        fn read(&mut self, _: &mut LiveState) -> io::Result<()> {
            Err(io::ErrorKind::UnexpectedEof.into())
        }
    }

    /// A thread that hears nothing until its device, the stream, is dropped.
    pub fn reader() -> (UnixStream, Reader) {
        let (device, quiet) = UnixStream::pair().unwrap();
        (device, listen(Quiet(quiet), |_| {}).unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::net::UnixStream;
    use std::rc::Rc;
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Duration;

    fn id(name: &str, elite: bool, connection: &str) -> Identity {
        Identity {
            id: name.into(),
            elite,
            connection: connection.into(),
        }
    }

    fn list(ids: &[&Identity]) -> Event {
        Event::List(ids.iter().map(|i| (*i).clone()).collect())
    }

    #[test]
    fn input_numbers_count_as_numbers() {
        assert_eq!(number("input9"), Some(9));
        assert_eq!(number("input9 input10"), Some(10));
        assert_eq!(number(""), None);
        assert_eq!(number("event3"), None);
        let (a, b) = (id("gip0.0", true, "input9"), id("gip1.0", false, "input10"));
        assert_eq!(latest([&a, &b].into_iter()), Some(&b));
        let (c, d) = (id("gip0.0", true, ""), id("gip1.0", false, ""));
        assert_eq!(
            latest([&c, &d].into_iter()),
            Some(&c),
            "of equals the first"
        );
    }

    #[test]
    fn one_is_shown_without_asking_and_the_newest_at_the_start() {
        let mut f = Follow::default();
        let one = id("gip0.0", false, "input5");
        assert_eq!(
            f.decide(list(&[&one]), false),
            Decision::Switch(one.clone())
        );
        assert_eq!(f.decide(list(&[&one]), false), Decision::Nothing);

        let mut f = Follow::default();
        let (old, new) = (
            id("gip0.0", true, "input12"),
            id("gip1.0", false, "input31"),
        );
        // Even with work: there is none yet.
        assert_eq!(f.decide(list(&[&old, &new]), true), Decision::Switch(new));
        assert_eq!(f.decide(Event::List(Vec::new()), false), Decision::Nothing);
        assert_eq!(f.shown(), None);
    }

    #[test]
    fn a_controller_that_connects_is_shown_at_once() {
        let mut f = Follow::default();
        let (a, b) = (
            id("gip0.0", true, "input12"),
            id("gip1.0", false, "input31"),
        );
        f.decide(list(&[&a]), false);
        assert_eq!(
            f.decide(list(&[&a, &b]), false),
            Decision::Switch(b.clone())
        );
        // Only once: the next poll is no news.
        assert_eq!(f.decide(list(&[&a, &b]), false), Decision::Nothing);
        // Half connected, without an input device: not yet.
        let c = id("gip2.0", false, "");
        assert_eq!(f.decide(list(&[&a, &b, &c]), false), Decision::Nothing);
        let c = id("gip2.0", true, "input40");
        assert_eq!(f.decide(list(&[&a, &b, &c]), false), Decision::Switch(c));
    }

    #[test]
    fn work_is_never_taken_away() {
        let mut f = Follow::default();
        let (a, b) = (
            id("gip0.0", true, "input12"),
            id("gip1.0", false, "input31"),
        );
        f.decide(list(&[&a]), false);
        assert_eq!(f.decide(list(&[&a, &b]), true), Decision::Mark(b.clone()));
        assert!(f.marked("gip1.0", false) && !f.marked("gip1.0", true));
        // Done with the work: no switch afterwards, the mark stays.
        assert_eq!(f.decide(list(&[&a, &b]), false), Decision::Nothing);
        assert_eq!(
            f.decide(Event::Press(b.clone()), true),
            Decision::Mark(b.clone())
        );
        assert_eq!(f.shown(), Some(&a));
        // A press on it with nothing to lose.
        assert_eq!(
            f.decide(Event::Press(b.clone()), false),
            Decision::Switch(b.clone())
        );
        assert!(!f.marked("gip1.0", false));
    }

    #[test]
    fn a_press_switches_and_after_a_click_too() {
        let mut f = Follow::default();
        let (a, b) = (
            id("gip0.0", true, "input12"),
            id("gip1.0", false, "input31"),
        );
        f.decide(list(&[&a, &b]), false);
        assert_eq!(
            f.decide(Event::Press(b.clone()), false),
            Decision::Nothing,
            "shown"
        );
        assert_eq!(
            f.decide(Event::Press(a.clone()), false),
            Decision::Switch(a.clone())
        );
        // A click on the other tab; then a press on the first one again.
        f.decide(Event::Shown(Some(b.clone())), false);
        assert_eq!(f.decide(Event::Press(b.clone()), false), Decision::Nothing);
        assert_eq!(
            f.decide(Event::Press(a.clone()), false),
            Decision::Switch(a)
        );
        // A press of a controller that left: too late.
        let gone = id("gip3.0", false, "input50");
        assert_eq!(f.decide(Event::Press(gone), false), Decision::Nothing);
    }

    #[test]
    fn a_click_clears_the_mark() {
        let mut f = Follow::default();
        let (a, b) = (
            id("gip0.0", true, "input12"),
            id("gip1.0", false, "input31"),
        );
        f.decide(list(&[&a]), false);
        f.decide(list(&[&a, &b]), true);
        assert!(f.marked("gip1.0", false));
        f.decide(Event::Shown(Some(b.clone())), false);
        f.decide(Event::Press(a.clone()), true);
        assert!(!f.marked("gip1.0", false) && f.marked("gip0.0", true));
        // A marked controller that leaves takes its mark along.
        f.decide(list(&[&b]), false);
        assert!(!f.marked("gip0.0", true));
    }

    #[test]
    fn the_shown_one_is_never_marked() {
        let mut f = Follow::default();
        let one = id("gip0.0", false, "input5");
        // The window showed it before the list came, as on the health page.
        f.decide(Event::Shown(Some(one.clone())), false);
        assert_eq!(f.decide(list(&[&one]), true), Decision::Nothing);
        assert!(!f.marked("gip0.0", false));
    }

    #[test]
    fn when_the_shown_one_leaves_the_other_is_shown() {
        let mut f = Follow::default();
        let (a, b) = (
            id("gip0.0", true, "input12"),
            id("gip1.0", false, "input31"),
        );
        f.decide(list(&[&a, &b]), false);
        f.decide(Event::Press(a.clone()), false);
        // Even with work: it left with the controller.
        assert_eq!(f.decide(list(&[&b]), true), Decision::Switch(b.clone()));
        assert_eq!(f.decide(Event::List(Vec::new()), false), Decision::Nothing);
        assert_eq!(f.shown(), None);
        assert_eq!(f.decide(list(&[&a]), false), Decision::Switch(a));
    }

    #[test]
    fn swapped_names_are_other_controllers() {
        let mut f = Follow::default();
        let elite = id("gip0.0", true, "input12");
        let series = id("gip1.0", false, "input13");
        f.decide(list(&[&elite, &series]), false);
        f.decide(Event::Press(elite.clone()), false);
        // Both came back, in the other order: the names are swapped.
        let series_now = id("gip0.0", false, "input15");
        let elite_now = id("gip1.0", true, "input14");
        let decision = f.decide(list(&[&series_now, &elite_now]), true);
        assert_eq!(decision, Decision::Switch(series_now.clone()));
        // A late press of the Elite under its old name changes nothing.
        assert_eq!(f.decide(Event::Press(elite), false), Decision::Nothing);
        assert_eq!(
            f.decide(Event::Press(elite_now.clone()), false),
            Decision::Switch(elite_now)
        );
        // The same name and kind, connected anew while the other is shown.
        let series_again = id("gip0.0", false, "input16");
        let decision = f.decide(list(&[&series_again, &id("gip1.0", true, "input14")]), true);
        assert_eq!(decision, Decision::Mark(series_again));
    }

    /// Each byte is an event: a capital presses a button, a small letter lets
    /// it go, `s` moves a stick, `t` a trigger.
    struct Fake(UnixStream, LiveState);

    impl AsRawFd for Fake {
        fn as_raw_fd(&self) -> RawFd {
            self.0.as_raw_fd()
        }
    }

    impl Source for Fake {
        fn snapshot(&mut self) -> io::Result<LiveState> {
            Ok(self.1.clone())
        }

        fn read(&mut self, state: &mut LiveState) -> io::Result<()> {
            let mut bytes = [0; 64];
            let count = self.0.read(&mut bytes)?;
            if count == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            for &b in &bytes[..count] {
                let name = |b: u8| match b.to_ascii_uppercase() {
                    b'A' => "A",
                    b'B' => "B",
                    b'U' => "Up",
                    _ => "Guide",
                };
                match b {
                    b's' => state.sticks[0][0] += 0.01,
                    b't' => state.triggers[0] += 0.01,
                    b if b.is_ascii_uppercase() => {
                        state.pressed.insert(name(b));
                    }
                    b => {
                        state.pressed.remove(name(b));
                    }
                }
            }
            Ok(())
        }
    }

    fn start(held: &[&'static str]) -> (UnixStream, Reader, Receiver<Heard>) {
        let (device, fake) = UnixStream::pair().unwrap();
        let state = LiveState {
            pressed: held.iter().copied().collect(),
            ..LiveState::default()
        };
        let (send, heard) = channel();
        let reader = listen(Fake(fake, state), move |h| send.send(h).unwrap()).unwrap();
        (device, reader, heard)
    }

    fn quiet(heard: &Receiver<Heard>) -> bool {
        heard.recv_timeout(Duration::from_millis(150)).is_err()
    }

    #[test]
    fn drift_triggers_and_letting_go_are_no_press() {
        let (mut device, reader, heard) = start(&["A"]);
        for _ in 0..30 {
            device.write_all(b"st").unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        // Held when listening began, then let go and the D-pad pressed.
        device.write_all(b"a").unwrap();
        assert!(quiet(&heard));
        device.write_all(b"U").unwrap();
        assert_eq!(heard.recv_timeout(Duration::from_secs(2)), Ok(Heard::Press));
        device.write_all(b"s").unwrap();
        assert!(quiet(&heard));
        device.write_all(b"A").unwrap();
        assert_eq!(heard.recv_timeout(Duration::from_secs(2)), Ok(Heard::Press));
        drop(reader);
        // The thread is over: its sender is gone with it.
        assert!(heard.recv_timeout(Duration::from_secs(1)).is_err());
    }

    #[test]
    fn a_held_button_is_no_press() {
        let mut presses = Presses::default();
        let held = |names: &[&'static str]| LiveState {
            pressed: names.iter().copied().collect(),
            ..LiveState::default()
        };
        assert!(!presses.fresh(&held(&["A", "Up"])));
        assert!(!presses.fresh(&held(&["A"])));
        assert!(presses.fresh(&held(&["A", "B"])));
        assert!(!presses.fresh(&held(&["A", "B"])));
    }

    #[test]
    fn a_device_that_goes_ends_its_thread() {
        let (device, reader, heard) = start(&[]);
        drop(device);
        assert_eq!(heard.recv_timeout(Duration::from_secs(2)), Ok(Heard::Gone));
        assert!(heard.recv_timeout(Duration::from_secs(1)).is_err());
        drop(reader);
    }

    #[test]
    fn listeners_follow_the_list_and_are_tried_again() {
        let devices = Rc::new(RefCell::new(Vec::new()));
        let opened = Rc::new(RefCell::new(Vec::new()));
        let can = Rc::new(RefCell::new(false));
        let start = {
            let (devices, opened, can) = (devices.clone(), opened.clone(), can.clone());
            move |id: &Identity, generation: u64| {
                opened.borrow_mut().push((id.id.clone(), generation));
                if !*can.borrow() {
                    return None;
                }
                let (device, fake) = UnixStream::pair().unwrap();
                devices.borrow_mut().push(device);
                listen(Fake(fake, LiveState::default()), |_| {}).ok()
            }
        };
        let (a, b) = (
            id("gip0.0", true, "input12"),
            id("gip1.0", false, "input31"),
        );
        let mut listeners = Listeners::default();
        listeners.listen_to(&[a.clone(), b.clone()], true, &start);
        assert_eq!(listeners.running(), 0, "no permission: nothing, no error");
        listeners.listen_to(&[a.clone(), b.clone()], false, &start);
        assert_eq!(opened.borrow().len(), 2, "tried again only on a poll");
        *can.borrow_mut() = true;
        listeners.listen_to(&[a.clone(), b.clone()], true, &start);
        assert_eq!(listeners.running(), 2);
        assert_eq!(
            *opened.borrow(),
            [
                ("gip0.0".into(), 1),
                ("gip1.0".into(), 2),
                ("gip0.0".into(), 3),
                ("gip1.0".into(), 4),
            ]
        );
        // Running ones are left alone.
        listeners.listen_to(&[a.clone(), b.clone()], true, &start);
        assert_eq!(opened.borrow().len(), 4);
        assert_eq!(listeners.heard(3, Heard::Press), Some(a.clone()));
        assert_eq!(listeners.heard(1, Heard::Press), None, "late");
        // One is shown now: its listener ends.
        listeners.listen_to(std::slice::from_ref(&b), false, &start);
        assert_eq!(listeners.running(), 1);
        assert_eq!(listeners.heard(3, Heard::Press), None);
        assert_eq!(listeners.heard(4, Heard::Gone), Some(b.clone()));
        assert_eq!(listeners.running(), 0);
        listeners.listen_to(&[b], true, &start);
        assert_eq!(listeners.running(), 1);
        listeners.clear();
        assert_eq!(listeners.running(), 0);
    }
}
