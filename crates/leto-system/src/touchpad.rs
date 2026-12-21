//! What the fingers on this device's touchpad do, for the PC being watched.
//!
//! Windows turns a precision touchpad into a mouse for a window: one finger
//! moves the pointer, a tap clicks, two fingers scroll in fine steps, and
//! Leto already sends all of that. What a window never hears of is the
//! rest: two fingers pinching, and three or four fingers swiping or
//! tapping, which Windows keeps for itself or for programs that ask it in
//! ways a window of winit does not. Leto therefore reads the fingers on the
//! touchpad itself, from the device (`touchpad/windows.rs`), and tells the
//! stream which of those gestures they made, so that the PC does what its
//! own touchpad would have done.
//!
//! The gestures are recognised here, on every system, and tested
//! everywhere. Only Windows is read for now: elsewhere [`listen`] finds no
//! touchpad and [`take`] gives nothing.

#[cfg(windows)]
mod windows;

/// One finger on the touchpad: the number the touchpad gave it, and where
/// it is, in widths of the touchpad from its top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Contact {
    pub id: u32,
    pub at: [f32; 2],
}

/// Which way fingers swiped, as seen from above the touchpad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Up,
    Down,
    Left,
    Right,
}

/// What the fingers did that the PC should do too.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gesture {
    /// Two fingers moved apart, or together when negative, by this much: the
    /// natural logarithm of how many times further apart they are than
    /// when last told.
    Zoom(f32),
    /// Three or four fingers moved together, far enough one way.
    Swipe { fingers: u8, way: Way },
    /// Three or four fingers touched and lifted without going anywhere.
    Tap { fingers: u8 },
}

/// How much further apart, or closer, two fingers must get before they
/// pinch: a quarter of a logarithm is about a quarter further.
const PINCH_STARTS: f32 = 0.2;
/// How much more the space between two fingers must change than where they
/// are, for them to pinch: two fingers scrolling move together and keep
/// their space, give or take how hands are.
const PINCH_OVER_PAN: f32 = 1.5;
/// How far, in widths of the touchpad, three or four fingers must go
/// together to swipe.
const SWIPE_GOES: f32 = 0.12;
/// How far, in widths of the touchpad, three or four fingers may wander and
/// still tap, and for how long, in seconds, they may stay down.
const TAP_WANDER: f32 = 0.03;
const TAP_LASTS: f64 = 0.35;

/// Recognises gestures in what the touchpad tells, one picture of the
/// fingers on it at a time.
#[derive(Debug, Default)]
pub struct Recognizer {
    /// From the moment a finger touches until the last one lifts.
    touch: Option<Touch>,
}

#[derive(Debug)]
struct Touch {
    /// When the first finger touched, in seconds.
    since: f64,
    /// How many fingers are down, and the most that were.
    fingers: usize,
    most: usize,
    /// Where the fingers were together, and how far apart two were, when
    /// their number last changed.
    middle: [f32; 2],
    apart: f32,
    /// How far apart two pinching fingers were when last told.
    told_apart: f32,
    /// The furthest the fingers went together since their number last
    /// changed, the longest such stretch counting.
    wandered: f32,
    /// A gesture of three or four fingers was told: no other comes from
    /// this touch.
    decided: bool,
    /// Two fingers are pinching, until one lifts or another comes.
    pinching: bool,
}

impl Recognizer {
    /// The fingers touching the touchpad now, at `now` in seconds: what they
    /// did since the last call, if it is a gesture.
    pub fn fingers(&mut self, contacts: &[Contact], now: f64) -> Option<Gesture> {
        let count = contacts.len();
        if count == 0 {
            let touch = self.touch.take()?;
            let tapped = !touch.decided
                && touch.most >= 3
                && now - touch.since <= TAP_LASTS
                && touch.wandered <= TAP_WANDER;
            return tapped.then(|| Gesture::Tap { fingers: fingers(touch.most) });
        }
        let middle = middle(contacts);
        let apart = apart(contacts);
        let touch = self.touch.get_or_insert(Touch {
            since: now,
            fingers: 0,
            most: 0,
            middle,
            apart,
            told_apart: apart,
            wandered: 0.0,
            decided: false,
            pinching: false,
        });
        if count != touch.fingers {
            // Fingers coming down one after the other, or lifting, move the
            // middle of them all without anyone moving: everything is
            // measured from here again.
            touch.fingers = count;
            touch.most = touch.most.max(count);
            touch.middle = middle;
            touch.apart = apart;
            touch.told_apart = apart;
            touch.pinching = false;
            return None;
        }
        let went = [middle[0] - touch.middle[0], middle[1] - touch.middle[1]];
        let distance = went[0].hypot(went[1]);
        touch.wandered = touch.wandered.max(distance);
        if touch.decided {
            return None;
        }
        if count == 2 && touch.most == 2 {
            if touch.pinching {
                let zoom = ratio(apart, touch.told_apart);
                touch.told_apart = apart;
                return (zoom != 0.0).then_some(Gesture::Zoom(zoom));
            }
            let zoom = ratio(apart, touch.apart);
            if zoom.abs() > PINCH_STARTS && (apart - touch.apart).abs() > distance * PINCH_OVER_PAN
            {
                touch.pinching = true;
                touch.told_apart = apart;
                return Some(Gesture::Zoom(zoom));
            }
            return None;
        }
        if count >= 3 && distance > SWIPE_GOES {
            touch.decided = true;
            let way = if went[0].abs() > went[1].abs() {
                if went[0] > 0.0 { Way::Right } else { Way::Left }
            } else if went[1] > 0.0 {
                Way::Down
            } else {
                Way::Up
            };
            return Some(Gesture::Swipe { fingers: fingers(count), way });
        }
        None
    }

    /// Whether two fingers are pinching: the wheel Windows makes of them is
    /// not to scroll the PC meanwhile.
    pub fn pinching(&self) -> bool {
        self.touch.as_ref().is_some_and(|touch| touch.pinching)
    }
}

/// Where the fingers are together: the middle of them all.
fn middle(contacts: &[Contact]) -> [f32; 2] {
    let count = contacts.len().max(1) as f32;
    let sum = contacts
        .iter()
        .fold([0.0, 0.0], |sum, contact| [sum[0] + contact.at[0], sum[1] + contact.at[1]]);
    [sum[0] / count, sum[1] / count]
}

/// How far apart the first two fingers are, or nothing for fewer.
fn apart(contacts: &[Contact]) -> f32 {
    match contacts {
        [a, b, ..] => (a.at[0] - b.at[0]).hypot(a.at[1] - b.at[1]),
        _ => 0.0,
    }
}

/// How many times `now` is `then`, as a natural logarithm, or nothing where
/// either is too small to tell.
fn ratio(now: f32, then: f32) -> f32 {
    const SMALLEST: f32 = 1e-4;
    if now < SMALLEST || then < SMALLEST { 0.0 } else { (now / then).ln() }
}

/// Four fingers at most: a fifth does what four do, as on Windows.
fn fingers(count: usize) -> u8 {
    count.min(4) as u8
}

/// Reads this device's touchpad while `on`, or stops. Returns whether a
/// touchpad is read: Windows only, and only one it can tell is a precision
/// touchpad. Cheap to call every frame: only a change does anything.
///
/// The touchpad is read whatever window is in front: ask for it only while
/// Leto's window is.
pub fn listen(on: bool) -> bool {
    #[cfg(windows)]
    return windows::listen(on);
    #[cfg(not(windows))]
    {
        let _ = on;
        false
    }
}

/// The gestures made since the last call, in order.
pub fn take() -> Vec<Gesture> {
    #[cfg(windows)]
    return windows::take();
    #[cfg(not(windows))]
    Vec::new()
}

/// Whether two fingers are pinching now. See [`Recognizer::pinching`].
pub fn pinching() -> bool {
    #[cfg(windows)]
    return windows::pinching();
    #[cfg(not(windows))]
    false
}

/// Opens Windows' own touchpad settings, where its three- and four-finger
/// gestures are turned off for this device. Nothing elsewhere.
pub fn open_settings() {
    #[cfg(windows)]
    windows::open_settings();
}

/// Has `wake` called whenever a gesture is made, from another thread, so
/// that whoever calls [`take`] does so soon.
pub fn set_wake(wake: impl Fn() + Send + Sync + 'static) {
    #[cfg(windows)]
    windows::set_wake(wake);
    #[cfg(not(windows))]
    let _ = wake;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(points: &[[f32; 2]]) -> Vec<Contact> {
        (0..).zip(points).map(|(id, &at)| Contact { id, at }).collect()
    }

    /// Feeds `steps` pictures of the fingers, a hundredth of a second
    /// apart from `from`, and gives every gesture recognised.
    fn feed(recognizer: &mut Recognizer, from: f64, steps: &[Vec<Contact>]) -> Vec<Gesture> {
        (0..)
            .zip(steps)
            .filter_map(|(step, contacts)| {
                recognizer.fingers(contacts, from + f64::from(step) * 0.01)
            })
            .collect()
    }

    #[test]
    fn two_fingers_moving_apart_zoom_in_and_together_zoom_out() {
        let mut recognizer = Recognizer::default();
        let mut steps = vec![at(&[[0.4, 0.5]]), at(&[[0.4, 0.5], [0.6, 0.5]])];
        // Apart by a hundredth of the touchpad on each side, ten times.
        for step in 1..=10 {
            let out = step as f32 * 0.01;
            steps.push(at(&[[0.4 - out, 0.5], [0.6 + out, 0.5]]));
        }
        steps.push(vec![]);
        let gestures = feed(&mut recognizer, 0.0, &steps);
        let zoomed: f32 = gestures
            .iter()
            .map(|gesture| match gesture {
                Gesture::Zoom(by) => *by,
                other => panic!("{other:?}"),
            })
            .sum();
        // From 0.2 apart to 0.4: twice as far, all of it told once the
        // pinch is recognised.
        assert!((zoomed - 2f32.ln()).abs() < 1e-4, "{zoomed}");
        assert!(!recognizer.pinching());

        let mut steps = vec![at(&[[0.2, 0.5], [0.8, 0.5]])];
        for step in 1..=10 {
            let r#in = step as f32 * 0.02;
            steps.push(at(&[[0.2 + r#in, 0.5], [0.8 - r#in, 0.5]]));
        }
        let gestures = feed(&mut recognizer, 1.0, &steps);
        assert!(recognizer.pinching());
        let zoomed: f32 = gestures
            .iter()
            .map(|gesture| match gesture {
                Gesture::Zoom(by) => *by,
                other => panic!("{other:?}"),
            })
            .sum();
        assert!((zoomed - (0.2f32 / 0.6).ln()).abs() < 1e-4, "{zoomed}");
    }

    #[test]
    fn two_fingers_scrolling_do_not_pinch() {
        let mut recognizer = Recognizer::default();
        let mut steps = vec![at(&[[0.4, 0.2], [0.55, 0.2]])];
        // Down the touchpad, drifting a little apart as hands do.
        for step in 1..=40 {
            let down = step as f32 * 0.015;
            let drift = step as f32 * 0.0008;
            steps.push(at(&[[0.4 - drift, 0.2 + down], [0.55 + drift, 0.2 + down]]));
        }
        assert_eq!(feed(&mut recognizer, 0.0, &steps), []);
        assert!(!recognizer.pinching());
    }

    #[test]
    fn three_and_four_fingers_swipe_once_each_way() {
        let cases = [
            (3, [0.0, -0.2], Way::Up),
            (3, [0.0, 0.2], Way::Down),
            (3, [-0.2, 0.02], Way::Left),
            (4, [0.2, -0.05], Way::Right),
            (4, [0.0, -0.2], Way::Up),
        ];
        for (count, [dx, dy], way) in cases {
            let mut recognizer = Recognizer::default();
            let start: Vec<[f32; 2]> =
                (0..count).map(|finger| [0.3 + finger as f32 * 0.1, 0.5]).collect();
            // The fingers come down one after the other.
            let mut steps: Vec<Vec<Contact>> = (1..=count).map(|down| at(&start[..down])).collect();
            for step in 1..=10 {
                let part = step as f32 / 10.0;
                let moved: Vec<[f32; 2]> =
                    start.iter().map(|[x, y]| [x + dx * part, y + dy * part]).collect();
                steps.push(at(&moved));
            }
            steps.push(vec![]);
            let gestures = feed(&mut recognizer, 0.0, &steps);
            assert_eq!(gestures, [Gesture::Swipe { fingers: count as u8, way }], "{way:?}");
        }
    }

    #[test]
    fn three_and_four_fingers_tap_when_quick_and_still() {
        for count in [3, 4] {
            let mut recognizer = Recognizer::default();
            let start: Vec<[f32; 2]> =
                (0..count).map(|finger| [0.3 + finger as f32 * 0.1, 0.5]).collect();
            let mut steps: Vec<Vec<Contact>> = (1..=count).map(|down| at(&start[..down])).collect();
            steps.extend((0..5).map(|_| at(&start)));
            // And they lift one after the other.
            steps.extend((1..count).rev().map(|left| at(&start[..left])));
            steps.push(vec![]);
            let gestures = feed(&mut recognizer, 0.0, &steps);
            assert_eq!(gestures, [Gesture::Tap { fingers: count as u8 }]);
        }

        // Left down too long, it is no tap.
        let mut recognizer = Recognizer::default();
        let three = at(&[[0.3, 0.5], [0.4, 0.5], [0.5, 0.5]]);
        assert_eq!(recognizer.fingers(&three, 0.0), None);
        assert_eq!(recognizer.fingers(&three, 0.5), None);
        assert_eq!(recognizer.fingers(&[], 0.6), None);

        // Nor are two fingers, which Windows itself makes a right click of.
        let two = at(&[[0.3, 0.5], [0.4, 0.5]]);
        assert_eq!(recognizer.fingers(&two, 1.0), None);
        assert_eq!(recognizer.fingers(&[], 1.1), None);
    }

    #[test]
    fn fingers_that_were_three_never_pinch() {
        let mut recognizer = Recognizer::default();
        let mut steps =
            vec![at(&[[0.3, 0.5], [0.4, 0.5], [0.5, 0.5]]), at(&[[0.3, 0.5], [0.4, 0.5]])];
        for step in 1..=10 {
            let out = step as f32 * 0.02;
            steps.push(at(&[[0.3 - out, 0.5], [0.4 + out, 0.5]]));
        }
        assert_eq!(feed(&mut recognizer, 0.0, &steps), []);
        assert!(!recognizer.pinching());
    }
}
