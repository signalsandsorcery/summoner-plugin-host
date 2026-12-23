//! A hand in a plugin's window: where one turn of a control begins and ends, so that the application can make each turn
//! an undo step of its own.
//!
//! A turn is one mouse press to its release, or one run of the wheel or of keys. The window counts the presses and the
//! other events on the message thread ([`Hand`]); the plugin's own begin and end of an edit count too, for a hand the
//! window does not see. Whether the mouse is up is asked of the window system, not of an event: a plugin that follows
//! the mouse in a loop of its own takes the release before anybody else sees it.
//!
//! The end of a turn waits for the values it still brings: one look at the plugin that finds no new value, at the latest
//! [`SETTLE`] after the release. Nothing holds a turn for ever: the window's close ends it, and so does [`QUIET`] with no
//! event and no value (the mouse still down then begins a new turn with the next value).
//!
//! Message thread only; the clock is the caller's.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub use summoner_sys::editor::Hand;

/// The longest wait after the release for a plugin's last values.
pub const SETTLE: Duration = Duration::from_millis(500);
/// How long after its last event a run of the wheel or of keys is over.
pub const RUN_GAP: Duration = Duration::from_millis(300);
/// How long a plugin's own open edit holds a turn without a value.
pub const EDIT_GAP: Duration = Duration::from_secs(2);
/// How long a pressed mouse holds a turn without an event or a value.
pub const QUIET: Duration = Duration::from_secs(10);
/// A plugin that told no value during a turn is reported once more after this, in case its state came later.
pub const SECOND_LOOK: Duration = Duration::from_millis(500);

/// What the message thread sees at one look.
#[derive(Clone, Copy, Debug, Default)]
pub struct Look {
    /// The slot's window is open.
    pub open: bool,
    /// The mouse presses in the window so far.
    pub presses: u64,
    /// Its wheel and key events so far.
    pub others: u64,
    /// A mouse button is down now.
    pub mouse_down: bool,
    /// The plugin's own edits so far: begun, ended, and the values told.
    pub begun: u64,
    pub ended: u64,
    pub values: u64,
}

#[derive(Clone, Copy, Debug)]
struct Open {
    /// A mouse press began it or came in it, and the release was not seen yet.
    pressed: bool,
    /// When the release was seen.
    released: Option<Instant>,
    /// The last wheel or key event.
    run: Option<Instant>,
    /// The last event or value.
    last: Instant,
    /// The plugin told a value in it.
    told: bool,
}

/// One slot's turns.
#[derive(Debug, Default)]
pub struct Turns {
    seen: Look,
    open: Option<Open>,
    /// The mouse was still down when [`QUIET`] ended the turn: its next value begins a new one.
    resting: bool,
    /// When a turn that told no value is reported again.
    again: Option<Instant>,
}

impl Turns {
    /// Whether a turn is open.
    pub fn held(&self) -> bool {
        self.open.is_some()
    }

    /// One look. `Some`: a turn ended (or a silent one is reported again), so the state may be read; whether the plugin
    /// told a value in it.
    pub fn step(&mut self, now: Instant, l: Look) -> Option<bool> {
        let was = std::mem::replace(&mut self.seen, l);
        if !l.open {
            // The window went: a turn in it is over, whatever the mouse does. Mutation `mutant_close_keeps_turn`: it
            // stays open.
            if cfg!(mutant_close_keeps_turn) {
                return None;
            }
            let due = self.again.take().map(|_| false);
            self.resting = false;
            return self.open.take().map(|o| o.told).or(due);
        }
        let pressed = l.presses != was.presses;
        let ran = l.others != was.others;
        let begun = l.begun != was.begun;
        let value = l.values != was.values;
        self.resting &= l.mouse_down;

        let mut over = None;
        // A press after a release is the next turn, also when both fall into one look.
        if pressed && let Some(o) = self.open.take_if(|o| o.released.is_some()) {
            over = Some(o.told);
        }
        if pressed || ran || begun || (value && self.resting) {
            let o = self.open.get_or_insert(Open {
                pressed: false,
                released: None,
                run: None,
                last: now,
                told: false,
            });
            if pressed || self.resting {
                (o.pressed, o.released) = (true, None);
            }
            if ran {
                o.run = Some(now);
            }
            o.last = now;
            self.resting = false;
            self.again = None;
        }
        if let Some(o) = &mut self.open {
            if value {
                (o.told, o.last) = (true, now);
            }
            // The look that sees the release never ends the turn: the plugin's last value may be one look behind.
            let mut fresh = false;
            if o.pressed && !l.mouse_down {
                (o.pressed, o.released, fresh) = (false, Some(now), true);
            }
            let pressing = o.pressed && now.saturating_duration_since(o.last) < QUIET;
            let settling = o
                .released
                .is_some_and(|r| (fresh || value) && now.saturating_duration_since(r) < SETTLE);
            let running = o
                .run
                .is_some_and(|r| now.saturating_duration_since(r) < RUN_GAP);
            // Its own edit is open: never past [`EDIT_GAP`] without a value (some plugins never end one).
            let editing = l.begun > l.ended && now.saturating_duration_since(o.last) < EDIT_GAP;
            if !(pressing || settling || running || editing) || cfg!(mutant_turn_ends_at_once) {
                self.resting = o.pressed;
                if !o.told {
                    self.again = Some(now + SECOND_LOOK);
                }
                over = Some(over.unwrap_or(false) || o.told);
                self.open = None;
            }
        }
        if over.is_none() && self.again.is_some_and(|t| now >= t) {
            self.again = None;
            over = Some(false);
        }
        over
    }
}

/// A slot's turns as `state.generations` tells them, with the window's own counters: the reader thread answers it while
/// the message thread may be inside the plugin's mouse loop.
#[derive(Debug, Default)]
pub struct Told {
    pub hand: std::sync::Arc<Hand>,
    /// The turns ended, times two, plus one while a hand is in a turn: one word, so that no reader finds a hand gone and
    /// its turn not counted yet.
    word: AtomicU64,
    /// How many of the turns told a value.
    pub valued: AtomicU64,
    turn_gen: AtomicU64,
    /// The window's events the last look had seen.
    seen: AtomicU64,
}

impl Told {
    /// The message thread's look is told: `ended` is the generation at a turn's end, and whether the turn told a value.
    pub fn store(&self, l: &Look, held: bool, ended: Option<(u64, bool)>) {
        let turns = self.word.load(Ordering::SeqCst) >> 1;
        if let Some((g, valued)) = ended {
            // The count last: who reads it first finds a generation at least as new.
            self.turn_gen.store(g, Ordering::SeqCst);
            self.valued.fetch_add(u64::from(valued), Ordering::SeqCst);
        }
        let turns = turns + u64::from(ended.is_some());
        self.word
            .store(turns << 1 | u64::from(held), Ordering::SeqCst);
        // After the word: see `read`.
        self.seen
            .store(l.presses.wrapping_add(l.others), Ordering::SeqCst);
    }

    /// (turns, the last one's generation, a hand is in a turn now). `open`: the window is. A turn outlives its closing
    /// window until the look that ends it: it is told as ended, never as gone first.
    pub fn read(&self, open: bool) -> (u64, u64, bool) {
        // The events before the word, as `store` writes them after it: events that were seen are in the word read next.
        let unseen = self.hand.events() != self.seen.load(Ordering::SeqCst);
        let word = self.word.load(Ordering::SeqCst);
        let gen_at = self.turn_gen.load(Ordering::SeqCst);
        let held = word & 1 != 0 || (open && unseen);
        (word >> 1, gen_at, held)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Duration = Duration::from_millis(16);

    struct Rig {
        t: Turns,
        now: Instant,
        l: Look,
        ends: u32,
        valued: u32,
    }

    impl Rig {
        fn new() -> Rig {
            let l = Look {
                open: true,
                ..Look::default()
            };
            Rig {
                t: Turns::default(),
                now: Instant::now(),
                l,
                ends: 0,
                valued: 0,
            }
        }
        /// Looks for `span`, the plugin telling a value at every look when `values`.
        fn run(&mut self, span: Duration, values: bool) {
            let end = self.now + span;
            while self.now < end {
                self.now += T;
                self.l.values += u64::from(values);
                if let Some(valued) = self.t.step(self.now, self.l) {
                    self.ends += 1;
                    self.valued += u32::from(valued);
                }
            }
        }
        fn press(&mut self) {
            self.l.presses += 1;
            self.l.mouse_down = true;
        }
    }

    #[test]
    fn a_press_to_its_release_is_one_turn_however_long() {
        let mut r = Rig::new();
        r.press();
        r.run(Duration::from_secs(30), true);
        assert_eq!((r.ends, r.t.held()), (0, true));
        r.l.mouse_down = false;
        r.run(T * 2, false);
        assert_eq!((r.ends, r.t.held()), (1, false));
        r.run(Duration::from_secs(5), false);
        assert_eq!((r.ends, r.valued), (1, 1), "it told values: no second look");
    }

    #[test]
    fn values_after_the_release_belong_to_the_turn_and_never_hold_it_long() {
        let mut r = Rig::new();
        r.press();
        r.run(T * 4, true);
        r.l.mouse_down = false;
        r.run(T * 6, true);
        assert_eq!(r.ends, 0, "still bringing values");
        // A plugin that never stops telling values (its own movement) does not hold the turn.
        r.run(SETTLE, true);
        assert_eq!((r.ends, r.t.held()), (1, false));
        r.run(Duration::from_secs(5), true);
        assert_eq!(r.ends, 1, "values with no hand are no turn");
    }

    #[test]
    fn two_quick_presses_are_two_turns() {
        let mut r = Rig::new();
        for _ in 0..2 {
            r.press();
            r.run(T * 3, true);
            r.l.mouse_down = false;
            r.run(T, true);
        }
        r.run(T * 4, false);
        assert_eq!(r.ends, 2);
    }

    #[test]
    fn a_run_of_the_wheel_is_one_turn() {
        let mut r = Rig::new();
        for _ in 0..20 {
            r.l.others += 1;
            r.run(T * 4, true);
        }
        assert_eq!((r.ends, r.t.held()), (0, true));
        r.run(RUN_GAP + T, false);
        assert_eq!((r.ends, r.t.held()), (1, false));
    }

    #[test]
    fn a_silent_turn_is_told_again_once() {
        let mut r = Rig::new();
        r.press();
        r.run(T, false);
        r.l.mouse_down = false;
        r.run(T * 3, false);
        assert_eq!(r.ends, 1);
        r.run(SECOND_LOOK * 4, false);
        assert_eq!((r.ends, r.valued), (2, 0));
    }

    #[test]
    fn a_movement_that_never_ends_does_not_hold_for_ever() {
        // The mouse stays down with nothing coming: ended after QUIET, and its next value is a new turn.
        let mut r = Rig::new();
        r.press();
        r.run(T * 4, true);
        r.run(QUIET + T * 2, false);
        assert_eq!((r.ends, r.t.held()), (1, false));
        r.run(T, true);
        assert!(r.t.held(), "the same press goes on");
        r.l.mouse_down = false;
        r.run(T * 3, false);
        assert_eq!((r.ends, r.t.held()), (2, false));
        // The window goes in the middle of a press.
        r.press();
        r.run(T * 4, true);
        assert!(r.t.held());
        r.l.open = false;
        r.run(T, false);
        assert_eq!((r.ends, r.t.held()), (3, false));
        // A plugin that begins an edit and never ends it.
        r.l.open = true;
        r.l.mouse_down = false;
        r.run(T, false);
        r.l.begun += 1;
        r.run(T * 4, true);
        assert!(r.t.held(), "its own edit is a turn");
        r.run(EDIT_GAP + T * 2, false);
        assert_eq!((r.ends, r.t.held()), (4, false));
    }

    #[test]
    fn a_press_the_message_thread_has_not_looked_at_is_held() {
        let t = Told::default();
        assert_eq!(t.read(true), (0, 0, false));
        t.hand.press();
        assert_eq!(t.read(true), (0, 0, true));
        assert_eq!(t.read(false), (0, 0, false), "no window, no hand");
        let l = Look {
            presses: 1,
            ..Look::default()
        };
        t.store(&l, false, Some((7, true)));
        assert_eq!(t.read(true), (1, 7, false));
    }

    /// Between a window's close and the look that ends its turn, the turn is still held: never gone and uncounted.
    #[test]
    fn a_turn_outlives_its_window_until_it_is_counted() {
        let t = Told::default();
        t.store(&Look::default(), true, None);
        assert_eq!(t.read(false), (0, 0, true));
        t.store(&Look::default(), false, Some((9, false)));
        assert_eq!(t.read(false), (1, 9, false));
    }
}
