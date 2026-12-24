//! The bit rate of a stream that follows its network.
//!
//! A stream that asks for more than the network carries does not look a
//! little worse: pictures are lost on the way, the next ones cannot be
//! decoded without them, and the stream stands still until a whole picture
//! came. The [`Governor`] watches what arrives twice a second, and asks for
//! less before it comes to that.
//!
//! Two signs tell it. Packets that are missing say that something on the
//! way is full. Answers that take longer than they did say that something
//! is filling up: that one comes first, and heeding it costs no picture.
//! How it reads them depends on the link. Wi-Fi loses a packet now and then
//! with nobody to blame, a cable does not; a mobile network takes its time
//! and changes from one second to the next. So one bad moment on those is an
//! accident, and only trouble that goes on is heeded. Neither is a stream
//! that hardly uses its rate blamed for what the network does.
//!
//! It goes up fast to what is known to work, or until it meets a limit, and
//! remembers the rate it had to leave: it comes near that one again only
//! after a while, and after a longer one each time it was wrong.
//!
//! A link that dies takes everything with it, and looks like one that
//! carries less and less. What was learnt then says nothing of the next one:
//! a stream that comes back starts as any other on its link.
//!
//! Leto's own host takes another rate while the stream plays. Sunshine and
//! Apollo take one only when a stream starts, so there it matters most to
//! start right, and a stream is started again at a lower rate only when it
//! has been unwatchable for a while.

use std::{
    collections::VecDeque,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

use leto_core::engine::{Link, LinkKind};

/// How often the governor looks at what arrived.
pub const LOOKS_EVERY: Duration = Duration::from_millis(500);

/// The least a stream is asked to make do with, in kilobits per second:
/// blurred at any size, and it moves.
const LEAST_KBPS: u32 = 1_000;

/// After it asked for less, how long the governor waits before it judges
/// again: what arrives until then was sent before, or waited on the way.
const SETTLES_IN: Duration = Duration::from_millis(1500);

/// Packets missing out of a hundred, and at least so many of them, between
/// two looks. Less than the first is nothing. From the last on, pictures
/// are lost: the recovery packets of a stream make up for a tenth at best.
const NOTHING_MISSING: f64 = 0.5;
const MUCH_MISSING: f64 = 5.0;
const SOME_PACKETS: u64 = 3;
const MANY_PACKETS: u64 = 5;

/// What is left of the rate when pictures are lost, when less than half of
/// what was sent arrives, and when the network only starts to fill up.
const LOST: f64 = 0.7;
const LOST_MOST: f64 = 0.5;
const FILLING: f64 = 0.85;

/// How much more is asked for at a time: more while no limit was met.
const MORE: f64 = 1.08;
const MORE_UNLIMITED: f64 = 1.25;

/// How near the rate that failed the steps get smaller, and the waits
/// longer.
const NEAR_LIMIT: f64 = 0.85;

/// The longest wait before the rate that failed is tried again.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// Over a link that has accidents, the last looks that are judged together,
/// how many of them have to be bad, and how many in a row have to find slow
/// answers.
const LOOKS_JUDGED: usize = 6;
const LOOKS_LOST: usize = 2;
const LOOKS_SLOW: u32 = 4;

/// Answers this much later than at their best are no trembling: something
/// is full, however little the stream sends just now.
const FAR_TOO_SLOW: Duration = Duration::from_millis(300);

/// Answers that are only a little late do not bring the rate below this
/// much of what a stream starts with on the link: when less did not help by
/// then, the stream is not what makes them late.
const FILLING_LEAVES: u32 = 3;

/// How many looks ago a stream may have used its rate, and still be what
/// fills the network.
const LOOKS_USED: u32 = 6;

/// The best round trip is that of the last while: twice this at most.
const BEST_KEPT: Duration = Duration::from_secs(30);

/// Pictures waiting in this computer for a browser that takes them more
/// slowly than they come: some, and far too many.
const SOME_WAITING: usize = 6;
const MANY_WAITING: usize = 30;

/// A stream that cannot be steered is started again when so many of its
/// last looks were bad, at this much of its rate, never sooner after the
/// last start than this, twice as long each time, and so many times.
const LOOKS_KEPT: usize = 20;
const LOOKS_BAD: usize = 10;
const STARTED_AT: f64 = 0.6;
const STARTED_AFTER: Duration = Duration::from_secs(20);
const STARTED_TIMES: u32 = 3;

/// What the governor starts with on a mobile network, and towards a PC
/// that is not on the local network, before it knows better.
const CELLULAR_START_KBPS: u32 = 15_000;
const DISTANT_START_KBPS: u32 = 20_000;

/// What arrived so far, each number counted from the start of the stream.
#[derive(Debug, Clone, Copy, Default)]
pub struct Look {
    pub packets: u64,
    /// Those that never came. One that comes late is taken off again.
    pub missing: u64,
    pub bytes: u64,
    /// How many times no picture could be put together in time.
    pub broken: u64,
    /// How long the PC takes to answer now.
    pub round_trip: Option<Duration>,
    /// Pictures that arrived and wait for the browser that shows them.
    pub waiting: usize,
}

/// What a look says of the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// Nothing wrong.
    Fine,
    /// Not well enough to ask for more.
    Unsure,
    /// Something on the way is filling up.
    Filling,
    /// Pictures are lost.
    Losing,
}

/// The way to a PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Way {
    pub link: Link,
    /// The PC is not on the local network, or behind a tunnel.
    pub distant: bool,
}

/// How many looks in a row find a stream leaving from another address before
/// it is taken for moved: a card that just came up may still be settling.
const MOVED_LOOKS: u32 = 2;

/// The address of this device that a stream leaves from.
///
/// A PC sends a stream to the address it was asked from. When this device
/// goes over to another network, its cable pulled out while the Wi-Fi is on,
/// it gets another address and the PC goes on sending to the old one: the
/// protocol notices after ten seconds of a frozen picture at best.
#[derive(Debug, Clone, Copy)]
pub struct Exit {
    host: SocketAddr,
    from: IpAddr,
    elsewhere: u32,
}

impl Exit {
    /// Where what is sent to `host` leaves from now. `None` without a way
    /// there, and for the addresses streams do not use.
    pub fn towards(host: SocketAddr) -> Option<Self> {
        // The engine streams over the fourth version only.
        let from = host.is_ipv4().then(|| leaves_from(host)).flatten()?;
        Some(Self { host, from, elsewhere: 0 })
    }

    /// Asks the system again, and says whether the stream has to be started
    /// again from another address.
    pub fn moved(&mut self) -> bool {
        self.sees(leaves_from(self.host))
    }

    /// The same, once `from` is known. Without any way to the host there is
    /// nothing to start again yet: the way back may be the same one.
    fn sees(&mut self, from: Option<IpAddr>) -> bool {
        self.elsewhere = match from {
            Some(from) if from != self.from => self.elsewhere + 1,
            _ => 0,
        };
        self.elsewhere >= MOVED_LOOKS
    }
}

/// The address of this device that packets to `host` leave from. Nothing is
/// sent: the system only looks up the way.
fn leaves_from(host: SocketAddr) -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect(host).ok()?;
    let from = socket.local_addr().ok()?.ip();
    (!from.is_unspecified()).then_some(from)
}

impl Way {
    /// This way, then `link`: a stream that goes on from this device to the
    /// browser that shows it.
    pub fn then(self, link: Link) -> Self {
        // A mobile network is never at home, wherever this device is.
        let distant = self.distant || link.kind == LinkKind::Cellular;
        Self { link: self.link.weaker(link), distant }
    }

    /// Whether it loses packets and answers late now and then, with nobody
    /// to blame: everything but a cable at home.
    const fn trembles(self) -> bool {
        !matches!(self.link.kind, LinkKind::Wired) || self.distant
    }

    /// How long everything has to be fine before more is asked for.
    const fn calm(self) -> Duration {
        match self.link.kind {
            LinkKind::Wired if !self.distant => Duration::from_secs(2),
            LinkKind::Wired | LinkKind::Wifi | LinkKind::Cellular | LinkKind::Unknown => {
                Duration::from_secs(3)
            }
        }
    }

    /// Packets missing out of a hundred that are no accident.
    const fn telling(self) -> f64 {
        match self.link.kind {
            LinkKind::Wired if !self.distant => 1.0,
            _ => 2.0,
        }
    }

    /// How much longer than at its best an answer takes when something on
    /// the way fills up.
    fn slower(self, best: Duration) -> Duration {
        if self.distant || self.link.kind == LinkKind::Cellular {
            return Duration::from_millis(60).max(best * 3 / 4);
        }
        Duration::from_millis(15).max(best / 2)
    }

    /// The most this link carries of a stream, whatever is asked: half and
    /// a little of what a Wi-Fi card says, since both ways share the air,
    /// and nine tenths of a cable.
    fn carries(self) -> u32 {
        let of = |share: f64| {
            self.link.speed_kbps.map_or(u32::MAX, |speed| (f64::from(speed) * share) as u32)
        };
        match self.link.kind {
            LinkKind::Wired => of(0.9),
            LinkKind::Wifi => of(0.6),
            // What a phone is told of its mobile network is a guess.
            LinkKind::Cellular | LinkKind::Unknown => u32::MAX,
        }
    }

    /// What a stream starts with when nothing is known of this way yet, of
    /// `most`.
    fn start(self, most: u32) -> u32 {
        let half = self.link.speed_kbps.map_or(u32::MAX, |speed| speed / 2);
        let start = match self.link.kind {
            LinkKind::Cellular => half.min(CELLULAR_START_KBPS),
            LinkKind::Wifi => half,
            LinkKind::Wired | LinkKind::Unknown => u32::MAX,
        };
        let start = if self.distant { start.min(DISTANT_START_KBPS) } else { start };
        start.min(self.carries()).min(most)
    }
}

/// A rate that turned out to be too much.
#[derive(Debug, Clone, Copy)]
struct Limit {
    kbps: u32,
    /// How many times in a row it was met.
    times: u32,
}

/// Decides the bit rate of one stream, through all its reconnections.
#[derive(Debug)]
pub struct Governor {
    way: Way,
    /// The most and the least it asks for.
    most: u32,
    least: u32,
    kbps: u32,
    /// The PC takes another rate while the stream plays.
    live: bool,
    /// What the last look saw, and when. `None` before the first look at a
    /// stream that just connected.
    last: Option<(Instant, Look)>,
    /// The best round trips of this while and of the one before.
    best: (Option<Duration>, Option<Duration>),
    best_since: Option<Instant>,
    /// Looks in a row at which answers were slow.
    slow: u32,
    /// How much later than at its best the last answer came.
    late: Duration,
    /// Nothing is judged before this moment.
    settles: Option<Instant>,
    /// Since when everything is fine, and whether the stream has used most
    /// of its rate meanwhile.
    calm: Option<Instant>,
    used: bool,
    /// Looks since the stream last sent at least half of its rate, and
    /// whether less than half of the rate arrived of that.
    unused_for: u32,
    choked: bool,
    limit: Option<Limit>,
    /// Whether pictures were lost, at each of the last looks.
    bad: VecDeque<bool>,
    /// How many times the stream was started again for a lower rate, and
    /// when it last connected.
    started_again: u32,
    connected: Option<Instant>,
    /// The stream is being started again for the rate it has now.
    on_purpose: bool,
}

impl Governor {
    /// For a stream that may reach `most` kilobits per second on `way`.
    /// `known` is what this way carried last time.
    pub fn new(way: Way, most: u32, known: Option<u32>) -> Self {
        let least = LEAST_KBPS.min(most);
        let start = way.start(most);
        // What was too much an hour ago may have been so for a minute only:
        // it makes for a careful start, not for a blurred one.
        let start = known.map_or(start, |known| known.min(way.carries()).max(start / 2));
        Self {
            way,
            most,
            least,
            kbps: start.clamp(least, most),
            live: false,
            last: None,
            best: (None, None),
            best_since: None,
            slow: 0,
            late: Duration::ZERO,
            settles: None,
            calm: None,
            used: false,
            unused_for: 0,
            choked: false,
            limit: None,
            bad: VecDeque::new(),
            started_again: 0,
            connected: None,
            on_purpose: false,
        }
    }

    /// What to ask for now, for the whole stream.
    pub const fn kbps(&self) -> u32 {
        self.kbps
    }

    /// The most it ever asks for.
    pub const fn most(&self) -> u32 {
        self.most
    }

    pub const fn way(&self) -> Way {
        self.way
    }

    pub const fn live(&self) -> bool {
        self.live
    }

    /// Something on the way is filling up, or worse: what can wait, waits.
    pub const fn crowded(&self) -> bool {
        self.slow > 0 || (self.calm.is_none() && self.last.is_some())
    }

    /// The stream is asked for, on `way`, for the first time or again. What a link carried as it
    /// died is not what this one carries: the stream starts no lower than a
    /// new one, unless it was stopped for that very rate.
    pub fn again(&mut self, way: Way, now: Instant) {
        self.moved(way, now);
        if !std::mem::take(&mut self.on_purpose) && self.connected.is_some() {
            self.limit = None;
            self.set(self.kbps.max(way.start(self.most)));
        }
    }

    /// The stream connected, for the first time or again. `live` when its
    /// PC changes the rate as it plays.
    pub fn connected(&mut self, now: Instant, live: bool) {
        self.live = live;
        self.last = None;
        self.slow = 0;
        self.settles = None;
        self.calm = Some(now);
        self.used = false;
        self.unused_for = 0;
        self.bad.clear();
        self.connected = Some(now);
    }

    /// The device is on another link now, or the same one got faster or
    /// slower. Returns the rate when it changed.
    pub fn moved(&mut self, way: Way, now: Instant) -> Option<u32> {
        if way == self.way {
            return None;
        }
        let other = way.link.kind != self.way.link.kind || way.distant != self.way.distant;
        self.way = way;
        if other {
            // What was learnt was about the other link.
            self.limit = None;
            self.best = (None, None);
            self.best_since = None;
            self.slow = 0;
            self.calm = Some(now);
            return self.set(way.start(self.most));
        }
        self.set(self.kbps.min(way.carries()))
    }

    /// Looks at what arrived. Returns the rate to ask for when it is
    /// another than before: with [`Self::live`] the PC is told, and without
    /// the stream is to be started again.
    pub fn look(&mut self, now: Instant, look: Look) -> Option<u32> {
        let verdict = self.judge(now, look)?;
        if !self.live {
            return self.start_again(now, verdict);
        }
        if self.settles.is_some_and(|settles| now < settles) {
            return None;
        }
        match verdict {
            Verdict::Losing | Verdict::Filling => {
                let left = match verdict {
                    Verdict::Losing if self.choked => LOST_MOST,
                    Verdict::Losing => LOST,
                    _ => FILLING,
                };
                let mut next = share(self.kbps, left);
                if verdict == Verdict::Filling && self.late < FAR_TOO_SLOW {
                    let enough = self.way.start(self.most) / FILLING_LEAVES;
                    next = next.max(enough.min(self.kbps));
                }
                if next == self.kbps {
                    self.calm = None;
                    return None;
                }
                self.limit = Some(Limit {
                    kbps: self.kbps,
                    times: match self.limit {
                        Some(limit) if near(limit.kbps, self.kbps) => limit.times + 1,
                        _ => 1,
                    },
                });
                self.calm = None;
                self.settles = Some(now + SETTLES_IN);
                self.slow = 0;
                self.set(next)
            }
            Verdict::Unsure => {
                self.calm = None;
                None
            }
            Verdict::Fine => {
                let calm = *self.calm.get_or_insert(now);
                let next = self.next();
                if next <= self.kbps || now.duration_since(calm) < self.wait(next) {
                    return None;
                }
                self.calm = Some(now);
                self.used = false;
                if self.limit.is_some_and(|limit| self.kbps >= limit.kbps) {
                    // It holds what was too much before.
                    self.limit = None;
                }
                self.set(next)
            }
        }
    }

    /// What to ask for once everything is fine: a big step up to where a
    /// limit was met, and small ones from there.
    fn next(&self) -> u32 {
        let near = self.limit.map(|limit| share(limit.kbps, NEAR_LIMIT));
        let next = match near {
            Some(near) if self.kbps >= near => share(self.kbps, MORE),
            Some(near) => share(self.kbps, MORE_UNLIMITED).min(near.max(self.kbps + 100)),
            None => share(self.kbps, MORE_UNLIMITED),
        };
        next.min(self.way.carries()).min(self.most)
    }

    /// How long everything has to be fine before `next` is asked for.
    fn wait(&self, next: u32) -> Duration {
        let mut wait = self.way.calm();
        if !self.used {
            // A still screen proves nothing: what it does not use was not
            // tried.
            wait *= 2;
        }
        if let Some(limit) = self.limit
            && next > share(limit.kbps, NEAR_LIMIT)
        {
            wait *= 2 << limit.times.saturating_sub(1).min(5);
        }
        wait.min(LONGEST_WAIT)
    }

    /// What `look` says of the network since the last one. `None` for the
    /// first one, and while nothing arrives, which says nothing.
    fn judge(&mut self, now: Instant, look: Look) -> Option<Verdict> {
        let (before, last) = self.last.replace((now, look))?;
        let packets = look.packets.saturating_sub(last.packets);
        if packets == 0 {
            return None;
        }
        let missing = look.missing.saturating_sub(last.missing);
        let broken = look.broken > last.broken;
        let part = missing as f64 * 100.0 / (packets + missing) as f64;

        // Bits by milliseconds make kilobits a second.
        let bits = look.bytes.saturating_sub(last.bytes) as f64 * 8.0;
        let arrived = bits / (now.duration_since(before).as_secs_f64() * 1000.0).max(1.0);
        let sent = arrived * (packets + missing) as f64 / packets as f64;
        let half = f64::from(self.kbps) / 2.0;
        self.used |= arrived >= half;
        self.unused_for = if sent >= half { 0 } else { self.unused_for.saturating_add(1) };
        self.choked = sent >= half && arrived < half;

        let late = look.round_trip.map_or(Duration::ZERO, |took| self.late(now, took));
        self.late = late;
        let best = look.round_trip.unwrap_or_default().saturating_sub(late);
        let slow = late > self.way.slower(best);
        self.slow = if slow { self.slow + 1 } else { 0 };

        let losing = (broken && missing > 0)
            || (part > MUCH_MISSING && missing >= MANY_PACKETS)
            || look.waiting >= MANY_WAITING;
        self.bad.push_back(losing);
        if self.bad.len() > LOOKS_KEPT {
            self.bad.pop_front();
        }
        if self.way.trembles() && look.waiting < SOME_WAITING {
            return Some(self.judge_trembling(losing, part));
        }
        Some(if losing {
            Verdict::Losing
        } else if (part > self.way.telling() && missing >= SOME_PACKETS)
            // Once is an accident, and a stream that hardly sends anything
            // fills no cable: the PC is busy, and less would not help it.
            || (self.slow >= 2 && (self.unused_for <= LOOKS_USED || self.late >= FAR_TOO_SLOW))
            || look.waiting >= SOME_WAITING
        {
            Verdict::Filling
        } else if part > NOTHING_MISSING || slow {
            Verdict::Unsure
        } else {
            Verdict::Fine
        })
    }

    /// The verdict on a link that has accidents: only what goes on counts,
    /// and only while the stream can be what causes it.
    fn judge_trembling(&self, losing: bool, part: f64) -> Verdict {
        let lately = self.bad.iter().rev().take(LOOKS_JUDGED).filter(|bad| **bad).count();
        let to_blame = self.unused_for <= LOOKS_USED;
        if losing && lately >= if to_blame { LOOKS_LOST } else { LOOKS_JUDGED - 1 } {
            Verdict::Losing
        } else if self.slow >= LOOKS_SLOW && (to_blame || self.late >= FAR_TOO_SLOW) {
            Verdict::Filling
        } else if part > self.way.telling() || self.slow >= 2 {
            Verdict::Unsure
        } else {
            Verdict::Fine
        }
    }

    /// How much later than the best ones lately an answer that `took` this
    /// long came.
    fn late(&mut self, now: Instant, took: Duration) -> Duration {
        let since = *self.best_since.get_or_insert(now);
        if now.duration_since(since) >= BEST_KEPT {
            self.best = (None, self.best.0);
            self.best_since = Some(now);
        }
        self.best.0 = Some(self.best.0.map_or(took, |best| best.min(took)));
        let best = self.best.0.into_iter().chain(self.best.1).min().unwrap_or(took);
        took.saturating_sub(best)
    }

    /// For a PC that cannot be steered: the rate to start the stream again
    /// with, when it has been unwatchable for long enough. That interrupts
    /// it for a second or two, so it is never done to ask for more.
    fn start_again(&mut self, now: Instant, verdict: Verdict) -> Option<u32> {
        self.calm = match verdict {
            Verdict::Fine => self.calm.or(Some(now)),
            _ => None,
        };
        let bad = self.bad.iter().filter(|bad| **bad).count();
        let waits = STARTED_AFTER * 2_u32.pow(self.started_again.min(8));
        if bad < LOOKS_BAD
            || self.started_again >= STARTED_TIMES
            || self.connected.is_none_or(|since| now.duration_since(since) < waits)
        {
            return None;
        }
        self.started_again += 1;
        self.on_purpose = true;
        self.bad.clear();
        self.set(share(self.kbps, STARTED_AT))
    }

    fn set(&mut self, kbps: u32) -> Option<u32> {
        // Nobody sees less than a hundred kilobits.
        let kbps = (kbps / 100 * 100).clamp(self.least, self.most);
        (std::mem::replace(&mut self.kbps, kbps) != kbps).then_some(kbps)
    }
}

fn share(kbps: u32, of: f64) -> u32 {
    (f64::from(kbps) * of) as u32
}

/// Whether two rates are the same limit, met twice.
fn near(one: u32, two: u32) -> bool {
    let (one, two) = (f64::from(one), f64::from(two));
    one / two < 1.25 && two / one < 1.25
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: Way =
        Way { link: Link { kind: LinkKind::Wired, speed_kbps: Some(1_000_000) }, distant: false };
    const WIFI: Way =
        Way { link: Link { kind: LinkKind::Wifi, speed_kbps: Some(400_000) }, distant: false };
    const MOBILE: Way =
        Way { link: Link { kind: LinkKind::Cellular, speed_kbps: None }, distant: true };

    #[test]
    fn a_device_moved_once_it_keeps_leaving_from_another_address() {
        let host: SocketAddr = "127.0.0.1:47989".parse().expect("an address");
        let cable = IpAddr::from([127, 0, 0, 1]);
        let wifi = Some(IpAddr::from([192, 168, 1, 20]));
        let mut exit = Exit::towards(host).expect("a way to this computer");
        assert_eq!(exit.from, cable);
        assert!(!exit.moved() && !exit.moved() && !exit.moved());
        // No way at all says nothing, and neither does one look.
        assert!(!exit.sees(None) && !exit.sees(None) && !exit.sees(None));
        assert!(!exit.sees(wifi) && !exit.sees(Some(cable)));
        assert!(!exit.sees(wifi) && !exit.sees(None));
        // The cable is out, and the Wi-Fi stays.
        assert!(!exit.sees(wifi) && exit.sees(wifi));
        // Streams do not go over the sixth version.
        assert!(Exit::towards("[::1]:47989".parse().expect("an address")).is_none());
    }

    /// A network that carries `carries` kilobits per second, keeps what
    /// comes on top for `keeps`, and loses the rest.
    struct Network {
        carries: f64,
        keeps: Duration,
        answers: Duration,
        /// Bits that wait.
        waiting: f64,
        /// Packets lost by accident, out of a hundred.
        accidents: f64,
        look: Look,
        lost: f64,
        now: Instant,
    }

    impl Network {
        fn new(carries: u32, answers: u64) -> Self {
            Self {
                carries: f64::from(carries),
                keeps: Duration::from_millis(100),
                answers: Duration::from_millis(answers),
                waiting: 0.0,
                accidents: 0.0,
                look: Look::default(),
                lost: 0.0,
                now: Instant::now(),
            }
        }

        /// A stream of `kbps` plays until the next look.
        fn plays(&mut self, kbps: f64) -> Look {
            const PACKET: f64 = 1400.0 * 8.0;
            let millis = LOOKS_EVERY.as_secs_f64() * 1000.0;
            let mut left = self.waiting + (kbps - self.carries) * millis;
            left = left.max(0.0);
            let room = self.carries * self.keeps.as_secs_f64() * 1000.0;
            let lost = (left - room).max(0.0);
            self.waiting = left - lost;
            let sent = kbps * millis;
            self.lost += lost;
            let missing = lost / PACKET + sent / PACKET * self.accidents / 100.0;
            self.look.missing += missing as u64;
            self.look.packets += (sent / PACKET - missing).max(1.0) as u64;
            self.look.bytes += ((sent - lost) / 8.0).max(1.0) as u64;
            if lost > sent * 0.1 {
                self.look.broken += 1;
            }
            let waits = Duration::from_secs_f64(self.waiting / self.carries / 1000.0);
            self.look.round_trip = Some(self.answers + waits);
            self.now += LOOKS_EVERY;
            self.look
        }

        /// The governor steers a stream over it for `seconds`, one that
        /// always uses all it is given.
        fn steered(&mut self, governor: &mut Governor, seconds: u32) {
            for _ in 0..seconds * 2 {
                let look = self.plays(f64::from(governor.kbps()));
                governor.look(self.now, look);
            }
        }
    }

    /// Ten minutes over a mobile network that is stable and carries far more
    /// than is asked, as a phone in bed on 5G. Its answers take 40 ms and,
    /// for a second and a half of every seven, 45 ms longer; every eleventh
    /// second the radio loses a few packets at once, and a picture with
    /// them. The screen is `busy` that many seconds of twenty. Returns the
    /// average rate of the last nine minutes, and the lowest.
    fn over_steady_mobile(way: Way, busy: usize) -> (f64, u32) {
        let mut network = Network::new(150_000, 40);
        let mut governor = started(way, 40_000, &network);
        let (mut sum, mut lowest, mut looks) = (0.0, u32::MAX, 0.0);
        for look in 0..1_200_usize {
            let uses = if look / 2 % 20 < busy { 1.0 } else { 0.1 };
            let mut seen = network.plays(f64::from(governor.kbps()) * uses);
            if look % 14 >= 11 {
                seen.round_trip = seen.round_trip.map(|took| took + Duration::from_millis(45));
            }
            if look % 22 == 5 {
                network.look.missing += 12;
                network.look.broken += 1;
                (seen.missing, seen.broken) = (network.look.missing, network.look.broken);
            }
            governor.look(network.now, seen);
            if look >= 120 {
                sum += f64::from(governor.kbps());
                lowest = lowest.min(governor.kbps());
                looks += 1.0;
            }
        }
        (sum / looks, lowest)
    }

    #[test]
    fn a_link_that_dies_says_nothing_of_the_next_one() {
        // At home on Wi-Fi, which is turned off: less and less of the stream
        // comes, and what the PC is asked no longer reaches it.
        let mut network = Network::new(100_000, 5);
        let mut governor = started(WIFI, 15_600, &network);
        network.steered(&mut governor, 20);
        network.carries = 200.0;
        for _ in 0..20 {
            let seen = network.plays(15_600.0);
            governor.look(network.now, seen);
        }
        assert_eq!(governor.kbps(), LEAST_KBPS);
        // The stream comes back over 5G as a new one would.
        governor.again(MOBILE, network.now);
        assert_eq!(governor.kbps(), 15_000);
        // Over the same link too: it was away for a moment.
        let mut network = Network::new(300, 5);
        let mut governor = started(MOBILE, 30_000, &network);
        network.steered(&mut governor, 30);
        governor.again(MOBILE, network.now);
        assert_eq!(governor.kbps(), 15_000);
    }

    #[test]
    fn it_climbs_back_within_two_minutes_once_a_mobile_network_recovers() {
        let mut network = Network::new(150_000, 40);
        let mut governor = started(MOBILE, 33_000, &network);
        network.carries = 4_000.0;
        network.steered(&mut governor, 20);
        assert!(governor.kbps() < 4_100, "{}", governor.kbps());
        network.carries = 150_000.0;
        network.steered(&mut governor, 60);
        assert!(governor.kbps() > 12_000, "{}", governor.kbps());
        network.steered(&mut governor, 60);
        assert_eq!(governor.kbps(), 33_000);
    }

    #[test]
    fn answers_that_stay_a_little_late_do_not_blur_the_picture() {
        let mut network = Network::new(150_000, 40);
        let mut governor = started(MOBILE, 33_000, &network);
        network.steered(&mut governor, 20);
        // Every other half minute they are late, whatever the stream sends.
        for look in 0..600 {
            let mut seen = network.plays(f64::from(governor.kbps()));
            if look / 60 % 2 == 0 {
                seen.round_trip = seen.round_trip.map(|took| took + Duration::from_millis(90));
            }
            governor.look(network.now, seen);
            assert!(governor.kbps() >= 5_000, "{}", governor.kbps());
        }
    }

    #[test]
    fn a_busy_pc_at_the_end_of_a_cable_is_not_a_full_network() {
        // A PC that encodes on its processor, and answers 25 ms late for
        // twenty seconds, while a tenth of the rate is used.
        let mut network = Network::new(900_000, 1);
        let mut governor = started(HOME, 13_300, &network);
        for look in 0..80 {
            let mut seen = network.plays(1_300.0);
            if (20..60).contains(&look) {
                seen.round_trip = Some(Duration::from_millis(26));
            }
            governor.look(network.now, seen);
            assert_eq!(governor.kbps(), 13_300, "look {look}");
        }
    }

    #[test]
    fn a_mobile_network_that_only_trembles_is_not_to_blame() {
        // Through a tunnel of the system the kind of link is not known.
        let tunnel = Way { link: Link::default(), distant: true };
        for way in [MOBILE, tunnel] {
            for busy in [20, 10, 2] {
                let (average, lowest) = over_steady_mobile(way, busy);
                assert!(average > 36_000.0, "{way:?}, {busy}: {average}, {lowest}");
                assert!(lowest > 25_000, "{way:?}, {busy}: {average}, {lowest}");
            }
        }
    }

    fn started(way: Way, most: u32, network: &Network) -> Governor {
        let mut governor = Governor::new(way, most, None);
        governor.connected(network.now, true);
        governor
    }

    #[test]
    fn a_stream_starts_with_what_its_link_can_be_expected_to_carry() {
        let start = |way, most| Governor::new(way, most, None).kbps();
        // A cable at home carries whatever a stream asks.
        assert_eq!(start(HOME, 80_000), 80_000);
        // Unless it is an old one.
        let old = Way { link: Link { speed_kbps: Some(10_000), ..HOME.link }, ..HOME };
        assert_eq!(start(old, 80_000), 9_000);
        // Half of what Wi-Fi promises.
        assert_eq!(start(WIFI, 80_000), 80_000);
        let weak = Way { link: Link { speed_kbps: Some(72_000), ..WIFI.link }, ..WIFI };
        assert_eq!(start(weak, 80_000), 36_000);
        assert_eq!(start(MOBILE, 80_000), 15_000);
        assert_eq!(start(Way { distant: true, ..HOME }, 80_000), 20_000);
        // Nothing is known of the link: as before.
        let unknown = Way { link: Link::default(), distant: false };
        assert_eq!(start(unknown, 80_000), 80_000);
        // Never more than the person chose, nor than was seen last time.
        assert_eq!(start(MOBILE, 5_000), 5_000);
        assert_eq!(start(MOBILE, 700), 700);
        assert_eq!(Governor::new(MOBILE, 80_000, Some(30_000)).kbps(), 30_000);
        assert_eq!(Governor::new(MOBILE, 80_000, Some(9_000)).kbps(), 9_000);
        // Which was a bad minute when it was next to nothing.
        assert_eq!(Governor::new(MOBILE, 80_000, Some(1_000)).kbps(), 7_500);
        assert_eq!(Governor::new(HOME, 20_000, Some(30_000)).kbps(), 20_000);
    }

    #[test]
    fn a_network_that_carries_it_all_is_left_alone() {
        let mut network = Network::new(500_000, 2);
        let mut governor = started(HOME, 80_000, &network);
        network.steered(&mut governor, 600);
        assert_eq!(governor.kbps(), 80_000);
        assert!(!governor.crowded());
    }

    #[test]
    fn a_stream_settles_below_what_the_network_carries() {
        for (way, carries, answers) in [(WIFI, 30_000, 4), (MOBILE, 12_000, 45), (HOME, 50_000, 1)]
        {
            let mut network = Network::new(carries, answers);
            let mut governor = started(way, 80_000, &network);
            // It finds its place.
            network.steered(&mut governor, 60);
            let before = network.lost;
            // Then loses next to nothing, and uses most of what there is.
            let (mut sum, minutes) = (0.0, 10);
            for _ in 0..minutes * 120 {
                network.steered(&mut governor, 1);
                sum += f64::from(governor.kbps());
            }
            let average = sum / f64::from(minutes * 120);
            let carries = f64::from(carries);
            assert!((carries * 0.7..=carries).contains(&average), "{way:?}: {average}");
            let sent = average * f64::from(minutes * 120) * 1000.0;
            let lost = (network.lost - before) / sent;
            assert!(lost < 0.005, "{way:?}: {lost}");
        }
    }

    #[test]
    fn a_network_that_gets_worse_is_followed_within_seconds_and_back_up_slowly() {
        let mut network = Network::new(100_000, 5);
        let mut governor = started(WIFI, 60_000, &network);
        network.steered(&mut governor, 30);
        assert_eq!(governor.kbps(), 60_000);

        network.carries = 15_000.0;
        network.steered(&mut governor, 10);
        assert!(governor.kbps() <= 15_000, "{}", governor.kbps());

        network.carries = 100_000.0;
        network.steered(&mut governor, 10);
        assert!(governor.kbps() < 25_000, "{}", governor.kbps());
        network.steered(&mut governor, 400);
        assert_eq!(governor.kbps(), 60_000);
    }

    #[test]
    fn it_goes_down_before_a_picture_is_lost() {
        // A little more than the network carries, and room to wait in.
        let mut network = Network::new(19_000, 5);
        network.keeps = Duration::from_millis(400);
        let mut governor = started(WIFI, 20_000, &network);
        network.steered(&mut governor, 20);
        assert!(governor.kbps() < 19_000);
        assert_eq!(network.look.missing, 0);
    }

    #[test]
    fn wifi_that_loses_a_packet_now_and_then_is_not_to_blame() {
        let mut network = Network::new(200_000, 4);
        network.accidents = 1.0;
        let mut governor = started(WIFI, 40_000, &network);
        network.steered(&mut governor, 120);
        assert_eq!(governor.kbps(), 40_000);
        // On a cable it means something.
        let mut network = Network::new(200_000, 1);
        network.accidents = 1.5;
        let mut governor = started(HOME, 40_000, &network);
        network.steered(&mut governor, 10);
        assert!(governor.kbps() < 40_000);
    }

    #[test]
    fn it_never_leaves_its_bounds() {
        let mut network = Network::new(300, 40);
        let mut governor = started(MOBILE, 20_000, &network);
        network.steered(&mut governor, 120);
        assert_eq!(governor.kbps(), LEAST_KBPS);
        assert!(governor.crowded());
        // A person who chose less than that is given what they chose.
        let mut governor = started(MOBILE, 600, &network);
        network.steered(&mut governor, 20);
        assert_eq!(governor.kbps(), 600);
    }

    #[test]
    fn a_still_screen_proves_little() {
        let mut network = Network::new(500_000, 40);
        let mut still = started(MOBILE, 80_000, &network);
        for _ in 0..60 {
            let look = network.plays(300.0);
            still.look(network.now, look);
        }
        let mut busy = started(MOBILE, 80_000, &network);
        network.steered(&mut busy, 30);
        assert!(still.kbps() < busy.kbps(), "{} and {}", still.kbps(), busy.kbps());
    }

    #[test]
    fn a_browser_that_falls_behind_is_sent_less() {
        let mut network = Network::new(500_000, 1);
        let mut governor = started(HOME, 40_000, &network);
        for _ in 0..10 {
            let look = Look { waiting: 12, ..network.plays(40_000.0) };
            governor.look(network.now, look);
        }
        assert!(governor.kbps() < 35_000, "{}", governor.kbps());
    }

    #[test]
    fn another_link_is_another_start() {
        let mut network = Network::new(500_000, 4);
        let mut governor = started(WIFI, 60_000, &network);
        network.steered(&mut governor, 10);
        // Out of the house with a phone.
        assert_eq!(governor.moved(MOBILE, network.now), Some(15_000));
        assert_eq!(governor.moved(MOBILE, network.now), None);
        // The same Wi-Fi, further away.
        let mut governor = started(WIFI, 60_000, &network);
        let far = Way { link: Link { speed_kbps: Some(30_000), ..WIFI.link }, ..WIFI };
        assert_eq!(governor.moved(far, network.now), Some(18_000));
    }

    #[test]
    fn a_pc_that_cannot_be_steered_is_asked_again_only_when_nothing_else_helps() {
        let mut network = Network::new(100_000, 5);
        let mut governor = Governor::new(WIFI, 40_000, None);
        governor.connected(network.now, false);
        // Fine, then slow answers: watchable, and left alone.
        network.steered(&mut governor, 30);
        network.keeps = Duration::from_secs(60);
        network.carries = 39_000.0;
        network.steered(&mut governor, 30);
        assert_eq!(governor.kbps(), 40_000);

        // Pictures lost for five seconds of ten.
        network.keeps = Duration::from_millis(50);
        network.carries = 20_000.0;
        let mut starts = Vec::new();
        for look in 0..2_000 {
            let seen = network.plays(f64::from(governor.kbps()));
            if let Some(kbps) = governor.look(network.now, seen) {
                starts.push((look, kbps));
                governor.connected(network.now, false);
            }
        }
        let rates: Vec<u32> = starts.iter().map(|(_, kbps)| *kbps).collect();
        assert_eq!(rates, [24_000, 14_400]);
        assert!(starts[0].0 < 20, "{starts:?}");
        // The second waited longer: twenty seconds and twenty more.
        assert!(starts[1].0 - starts[0].0 >= 80, "{starts:?}");

        // A network nothing helps is given up on after three.
        network.carries = 100.0;
        let mut times = 0;
        for _ in 0..4_000 {
            let seen = network.plays(f64::from(governor.kbps()));
            if governor.look(network.now, seen).is_some() {
                times += 1;
                governor.connected(network.now, false);
            }
        }
        assert_eq!(times, 1);
    }

    #[test]
    fn a_stream_that_brings_nothing_says_nothing() {
        let network = Network::new(1, 1);
        let mut governor = started(HOME, 40_000, &network);
        for look in 1..100 {
            assert_eq!(governor.look(network.now + LOOKS_EVERY * look, Look::default()), None);
        }
        assert_eq!(governor.kbps(), 40_000);
    }
}
