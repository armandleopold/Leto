//! How finely each picture of the screen is encoded, for an encoder that
//! does not find out well by itself.
//!
//! Windows' own H.264 encoder, the one of a PC without a graphics card that
//! encodes, can be given a bit rate to keep. A page that scrolls takes more
//! than that, it goes down to the coarsest pictures there are, and stays
//! there: what stopped moving is never made clear again, however much of the
//! rate is left. So it is told how coarse each picture is to be instead.
//!
//! What a picture takes tells what the next one will, since every six steps
//! coarser halve it. While the screen moves, each is as fine as its share of
//! the rate allows. Once it stays still, the same picture is sent again a
//! little finer each time the rate has room, until it is clear.

use std::time::{Duration, Instant};

/// The finest a picture is made, and the finest while the screen moves, in
/// the steps of H.264: under the first nobody sees a difference.
const FINEST: f64 = 22.0;
const FINEST_MOVING: f64 = 26.0;
/// The coarsest there is.
const COARSEST: f64 = 51.0;

/// What the first picture is made with, when nothing is known yet, at this
/// rate or more. With less it is coarser, to arrive as soon, down to this.
const FIRST: f64 = 32.0;
const FIRST_KBPS: f64 = 8_000.0;
const FIRST_COARSEST: f64 = 44.0;

/// So many steps coarser, and a picture takes half as much.
const HALVES: f64 = 6.0;

/// The most steps finer from one picture to the next: while the screen
/// moves, a picture that is much finer than the last is seen as a flicker,
/// and one that stays still is sent ten times a second.
const FINER_MOVING: f64 = 4.0;
const FINER_STILL: f64 = 6.0;

/// How much of the rate may be on its way at once, in time: more would be
/// felt as a delay.
const AHEAD: Duration = Duration::from_millis(100);

/// What a whole picture may take of the rate, in time. It is worth more
/// than the others: all that follow start from it.
const WHOLE: Duration = Duration::from_millis(400);

/// The longest a picture is taken to have had the rate for itself.
const LONGEST: Duration = Duration::from_millis(100);

/// Steers the encoder of one stream.
#[derive(Debug)]
pub struct Steer {
    kbps: u32,
    /// How coarse the last picture was made.
    step: f64,
    /// Bits sent that the rate has not carried yet.
    owed: f64,
    last: Option<Instant>,
    /// What the last picture that moved, and the last whole one, would have
    /// taken at step zero, in bits.
    moving: Option<f64>,
    whole: Option<f64>,
    /// What the picture being encoded is.
    now: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Still,
    Moving,
    Whole,
}

impl Steer {
    pub fn new(kbps: u32) -> Self {
        let poor = HALVES * (FIRST_KBPS / f64::from(kbps.max(1))).log2();
        Self {
            kbps,
            step: (FIRST + poor).clamp(FIRST, FIRST_COARSEST),
            owed: 0.0,
            last: None,
            moving: None,
            whole: None,
            now: Kind::Whole,
        }
    }

    pub const fn set_bitrate(&mut self, kbps: u32) {
        self.kbps = kbps;
    }

    /// The bits the rate carries in `time`.
    fn carries(&self, time: Duration) -> f64 {
        f64::from(self.kbps) * 1000.0 * time.as_secs_f64()
    }

    /// How coarse to make the picture that is encoded `now`: from 0 to 51,
    /// finest first. `still` when it is the same as the one before, `whole`
    /// when it is to be decoded by itself.
    pub fn next(&mut self, now: Instant, still: bool, whole: bool) -> u32 {
        let had = self.last.map_or(Duration::ZERO, |last| now.duration_since(last));
        self.last = Some(now);
        self.owed = (self.owed - self.carries(had)).max(0.0);
        let share = self.carries(had.min(LONGEST));
        let ahead = self.carries(AHEAD);

        // The coarseness at which a picture that takes `cost` at step zero
        // takes `bits`.
        let fits = |cost: f64, bits: f64| HALVES * (cost / bits.max(1.0)).log2();
        self.now = match (whole, still) {
            (true, _) => Kind::Whole,
            (false, true) => Kind::Still,
            (false, false) => Kind::Moving,
        };
        self.step = match self.now {
            Kind::Whole => match self.whole {
                Some(cost) => fits(cost, self.carries(WHOLE)).max(FINEST_MOVING),
                None => self.step,
            },
            Kind::Still => {
                // What moved a while ago says less and less of what will.
                self.moving = self.moving.map(|cost| cost / 2.0);
                if self.owed < ahead { self.step - FINER_STILL } else { self.step }
            }
            Kind::Moving => {
                // What is owed is given back within a few pictures.
                let bits = share + (ahead - self.owed) / 4.0;
                let step = self
                    .moving
                    .map_or(self.step, |cost| fits(cost, bits.max(share / 4.0).max(1.0)));
                step.max(self.step - FINER_MOVING).max(FINEST_MOVING)
            }
        }
        .clamp(FINEST, COARSEST);
        self.step.round() as u32
    }

    /// What the picture [`Self::next`] was asked about took.
    pub fn took(&mut self, bytes: usize) {
        let bits = bytes as f64 * 8.0;
        self.owed += bits;
        let cost = bits * (self.step / HALVES).exp2();
        match self.now {
            Kind::Still => {}
            Kind::Moving => self.moving = Some(cost),
            Kind::Whole => self.whole = Some(cost),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screen whose pictures take `page` bits at step zero when they are
    /// whole, watched at `kbps`.
    struct Watched {
        steer: Steer,
        now: Instant,
        page: f64,
        /// The bits of each picture, and how coarse it was.
        sent: Vec<(f64, u32)>,
        shown: u32,
    }

    impl Watched {
        fn new(kbps: u32, page: f64) -> Self {
            let mut watched = Self {
                steer: Steer::new(kbps),
                now: Instant::now(),
                page,
                sent: Vec::new(),
                shown: 51,
            };
            watched.sees(0, 1.0, true);
            watched
        }

        /// A picture `millis` after the last, `part` of which changed.
        fn sees(&mut self, millis: u64, part: f64, whole: bool) {
            self.now += Duration::from_millis(millis);
            let still = part == 0.0 && !whole;
            let step = self.steer.next(self.now, still, whole);
            // What stays is only sent again when it gets finer.
            let sent = if still && step < self.shown { 0.6 } else { part };
            let bits = (self.page * sent * (-f64::from(step) / HALVES).exp2()).max(500.0);
            self.steer.took((bits / 8.0) as usize);
            self.shown = step;
            self.sent.push((bits, step));
        }

        /// The rate of the last `pictures`, `millis` apart.
        fn rate(&self, pictures: usize, millis: u64) -> f64 {
            let bits: f64 = self.sent.iter().rev().take(pictures).map(|sent| sent.0).sum();
            bits / (pictures as u64 * millis) as f64
        }
    }

    /// A page of small letters at 1280 by 720: 240 kB at step 26.
    const LETTERS: f64 = 240_000.0 * 8.0 * 20.0;

    #[test]
    fn a_page_that_stopped_is_clear_within_a_second() {
        for kbps in [6_000, 10_000, 20_000] {
            let mut watched = Watched::new(kbps, LETTERS);
            for _ in 0..120 {
                watched.sees(17, 0.5, false);
            }
            let coarse = watched.shown;
            assert!(coarse > 30, "{coarse} is more than {kbps} kbit/s carry");
            for _ in 0..10 {
                watched.sees(100, 0.0, false);
            }
            assert!(watched.shown <= 26, "{} a second later, at {kbps}", watched.shown);
        }
    }

    #[test]
    fn a_screen_that_moves_keeps_to_the_rate() {
        for kbps in [3_000, 10_000, 40_000] {
            let mut watched = Watched::new(kbps, LETTERS);
            for _ in 0..300 {
                watched.sees(17, 0.1, false);
            }
            let rate = watched.rate(200, 17);
            assert!(rate <= f64::from(kbps) * 1.05, "{rate:.0} of {kbps} kbit/s");
            // And uses it, unless the pictures are as fine as they get.
            assert!(
                rate >= f64::from(kbps) * 0.6 || f64::from(watched.shown) <= FINEST_MOVING,
                "{rate:.0} of {kbps} kbit/s at {}",
                watched.shown
            );
        }
    }

    #[test]
    fn a_still_screen_takes_next_to_nothing() {
        let mut watched = Watched::new(10_000, LETTERS);
        for _ in 0..60 {
            watched.sees(100, 0.0, false);
        }
        assert_eq!(watched.shown, FINEST as u32);
        assert!(watched.rate(30, 100) < 10.0);
    }

    #[test]
    fn a_word_typed_after_a_long_scroll_is_soon_clear() {
        let mut watched = Watched::new(10_000, LETTERS);
        for _ in 0..60 {
            watched.sees(17, 1.0, false);
        }
        for _ in 0..10 {
            watched.sees(50, 0.001, false);
        }
        assert!(f64::from(watched.shown) <= FINEST_MOVING + 1.0, "{}", watched.shown);
    }

    #[test]
    fn less_is_sent_at_once_when_the_network_carries_less() {
        let mut watched = Watched::new(20_000, LETTERS);
        for _ in 0..100 {
            watched.sees(17, 0.2, false);
        }
        watched.steer.set_bitrate(4_000);
        for _ in 0..60 {
            watched.sees(17, 0.2, false);
        }
        let rate = watched.rate(30, 17);
        assert!(rate <= 4_400.0, "{rate:.0} kbit/s");
    }
}
