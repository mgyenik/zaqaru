//! The air between the watch's Bluetooth controller and a phone: when the
//! watch advertises, when a phone hears it, and — once connected — when
//! each has its turn to speak (Core Specification 6.B.4.5).
//!
//! A connection is a meeting kept every so often: at each connection event
//! the phone speaks and the watch answers, a packet each way, for as long
//! as either has more and the next event is not due. The watch may sleep
//! through some of them if it has nothing to say, and the phone's packets
//! wait for one it wakes for. That schedule is what how fast an app
//! installs, and how soon a notification comes, are made of.
//!
//! Packets are neither lost nor garbled, and are not really encrypted: a
//! key each end has is compared with the other's, which is all there is to
//! see of it.

use std::collections::VecDeque;

const US: u64 = 1_000_000;
/// The unit of a connection's interval, 1.25 ms, and of its timeout.
pub const INTERVAL: u64 = 1250 * US;
pub const TIMEOUT: u64 = 10_000 * US;
/// The unit of an advertising interval.
pub const ADVERTISING: u64 = 625 * US;
/// What is left idle between two packets.
const SPACE: u64 = 150 * US;

/// What a connection comes to, once the time it takes has passed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Later {
    /// The phone wants the link encrypted: the host is asked for its key.
    KeyWanted,
    Encrypted,
    Parameters { interval: u16, latency: u16, timeout: u16 },
    Features,
    Version,
    /// Longer packets agreed on; the 2M PHY.
    Length,
    Phy,
    /// The end: why, as the watch's host is told, and as the phone is.
    Over { watch: u8, phone: u8 },
}

#[derive(Clone, Debug)]
pub struct Link {
    pub interval: u16,
    pub latency: u16,
    pub timeout: u16,
    /// A connection event's start, from which the rest are counted.
    anchor: u64,
    /// The next packet each way goes at this instant, in the event that
    /// closes at the other.
    next: Option<u64>,
    closes: u64,
    /// What the phone sends, in the packets it goes in, each with whether
    /// it begins an L2CAP frame; and the watch's host's packets.
    pub to_watch: VecDeque<(bool, Vec<u8>)>,
    pub to_phone: VecDeque<Vec<u8>>,
    /// As much of an L2CAP frame of the watch's as has come.
    pub partial: Vec<u8>,
    /// The most a packet carries, and whether it is sent at 2 Mb/s.
    pub octets: usize,
    pub fast: bool,
    pub encrypted: bool,
    /// The key the phone has, while the watch's is asked for; nothing else
    /// is said meanwhile.
    pub key: Option<[u8; 16]>,
    pub later: Vec<(u64, Later)>,
    /// When the two last heard each other, if they no longer do.
    pub silent: Option<u64>,
}

impl Link {
    /// A connection as a phone asks for one, at the instant `now`: every
    /// 30 ms, nothing slept through, and over after 5 s of silence.
    pub fn new(now: u64) -> Link {
        Link {
            interval: 24,
            latency: 0,
            timeout: 500,
            anchor: now + 2 * INTERVAL,
            next: None,
            closes: 0,
            to_watch: VecDeque::new(),
            to_phone: VecDeque::new(),
            partial: Vec::new(),
            octets: 27,
            fast: false,
            encrypted: false,
            key: None,
            later: Vec::new(),
            silent: None,
        }
    }

    /// The first event at or after `at`; the first the watch is sure to be
    /// awake for, if `surely`.
    fn event(&self, at: u64, surely: bool) -> u64 {
        let interval = u64::from(self.interval) * INTERVAL;
        let mut n = at.saturating_sub(self.anchor).div_ceil(interval);
        if surely {
            n = n.next_multiple_of(u64::from(self.latency) + 1);
        }
        self.anchor + n * interval
    }

    /// `what`, once `events` more have gone by.
    pub fn after(&mut self, now: u64, events: u64, what: Later) {
        let at = self.event(now + 1, true) + events.saturating_sub(1) * u64::from(self.interval) * INTERVAL;
        self.later.push((at, what));
    }

    /// Something new to say: when it can be.
    pub fn stir(&mut self, now: u64) {
        if self.key.is_some() || self.silent.is_some() || self.to_watch.is_empty() && self.to_phone.is_empty() {
            self.next = None;
        } else if self.next.is_none_or(|at| !self.to_phone.is_empty() && at > self.closes) {
            self.next = Some(self.event(now + 1, self.to_phone.is_empty()));
        }
    }

    pub fn due(&self) -> Option<u64> {
        let over = self.silent.map(|since| since + u64::from(self.timeout) * TIMEOUT);
        self.later.iter().map(|&(at, _)| at).chain(self.next).chain(over).min()
    }

    /// What is due of what was to come.
    pub fn arrived(&mut self, now: u64) -> Vec<Later> {
        if self.silent.is_some_and(|since| since + u64::from(self.timeout) * TIMEOUT <= now) {
            return vec![Later::Over { watch: 0x08, phone: 0x08 }];
        }
        let (due, later) = std::mem::take(&mut self.later).into_iter().partition(|&(at, _)| at <= now);
        self.later = later;
        let mut due: Vec<(u64, Later)> = due;
        due.sort_by_key(|&(at, _)| at);
        due.into_iter().map(|(_, what)| what).collect()
    }

    /// Whether it is time to exchange packets.
    pub fn speaking(&self, now: u64) -> bool {
        self.next.is_some_and(|at| at <= now)
    }

    fn air(&self, len: usize) -> u64 {
        // A preamble, an address, a header, what tells it is whole, and
        // once encrypted, what tells it is whose.
        let (preamble, bit) = if self.fast { (2, US / 2) } else { (1, US) };
        (len + preamble + 9 + if self.encrypted && len > 0 { 4 } else { 0 }) as u64 * 8 * bit
    }

    /// Packets of these lengths were exchanged at `now`: when the next can
    /// be.
    pub fn spoke(&mut self, now: u64, down: usize, up: usize) {
        if now > self.closes {
            self.closes = now + u64::from(self.interval) * INTERVAL - SPACE;
        }
        // A host's packet may take several of the link's.
        let answers = up.div_ceil(self.octets).max(1);
        let took = self.air(down) + self.air(up.min(self.octets)) * answers as u64 + (self.air(0) + 2 * SPACE) * (answers as u64 - 1) + 2 * SPACE;
        let again = now + took;
        self.next = None;
        if self.to_watch.is_empty() && self.to_phone.is_empty() {
            return;
        }
        let longest = 2 * (self.air(self.octets) + SPACE);
        self.next = Some(if again + longest <= self.closes { again } else { self.event(self.closes, false) });
    }

    /// The watch's host cannot take more now: the next event.
    pub fn wait(&mut self, now: u64) {
        self.next = Some(self.event(now + 1, false));
    }

    /// The new parameters, from an event of the old.
    pub fn retimed(&mut self, now: u64, interval: u16, latency: u16, timeout: u16) {
        self.anchor = now;
        (self.interval, self.latency, self.timeout) = (interval, latency, timeout);
        self.closes = 0;
        self.next = None;
        self.stir(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sleeping_watch_is_spoken_to_when_it_wakes_and_speaks_when_it_likes() {
        let mut link = Link::new(0);
        link.retimed(0, 24, 3, 500);
        let event = 24 * INTERVAL;
        link.to_watch.push_back((true, vec![0; 20]));
        link.stir(event);
        assert_eq!(link.due(), Some(4 * event));
        // Its own to say, it wakes sooner; and hears what there is.
        link.to_phone.push_back(vec![0; 20]);
        link.stir(event);
        assert_eq!(link.due(), Some(2 * event));
    }

    #[test]
    fn an_event_holds_as_much_as_there_is_time_for() {
        let mut link = Link::new(0);
        (link.octets, link.fast) = (251, true);
        link.to_watch.extend(vec![(true, vec![0; 251]); 100]);
        link.stir(0);
        let first = link.due().unwrap();
        let mut sent = 0;
        while link.due().unwrap() < first + 24 * INTERVAL {
            let now = link.due().unwrap();
            let len = link.to_watch.pop_front().unwrap().1.len();
            link.spoke(now, len, 0);
            sent += 1;
        }
        // 251 bytes at 2 Mb/s are a millisecond, and the answer and the
        // spaces near half another: some twenty in thirty.
        assert!((18..=22).contains(&sent), "{sent}");
        assert_eq!(link.due(), Some(first + 24 * INTERVAL));
    }
}
