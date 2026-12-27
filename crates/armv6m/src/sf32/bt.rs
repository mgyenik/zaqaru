//! The Bluetooth controller, from where HCPU sees it: HCI packets in a ring
//! each way, and a doorbell for each.
//!
//! In the chip this is LCPU, running its maker's ROM. Pebble OS loads its
//! configuration, lets it go, and from then on speaks HCI to it. The rings
//! are in memory both can reach: the host's packets in the last half
//! kilobyte of HCPU's SRAM, the controller's in LCPU's own. An index is an
//! offset in its upper half and in its lower a flag that turns over each
//! time round, which tells a full ring from an empty one.
//!
//! What it advertises a phone may hear, and connect to: [`super::link`] is
//! the air between them, and [`crate::ble`] the phone.

use std::collections::VecDeque;

use super::link::{self, Later, Link};
use crate::ble::{Central, Wish};
use crate::bus::DmaPort;

/// The host's ring, and the controller's.
const TO_CONTROLLER: u32 = 0x2007_FE00;
const TO_HOST: u32 = 0x2040_2800;
const TO_HOST_SIZE: u32 = (512 - 20) & !3;
/// The controller's configuration, which the host writes before starting it.
const NVDS: u32 = 0x2040_FE00;

/// What it can do of LE, as its peer can: encryption, the connection
/// parameters' request, longer packets, privacy, the 2M PHY.
const FEATURES: [u8; 8] = [0b0110_0011, 0x01, 0, 0, 0, 0, 0, 0];
/// Unknown Connection Identifier.
const NO_CONNECTION: u8 = 0x02;

const MS: u64 = 1_000_000_000;

mod h4 {
    pub const COMMAND: u8 = 1;
    pub const ACL: u8 = 2;
    pub const EVENT: u8 = 4;
}

#[derive(Clone, Debug, Default)]
pub struct Controller {
    /// Let go, it is up after its ROM has run.
    starting: Option<u64>,
    up: bool,
    /// The host rang, and has not been answered.
    rung: bool,
    /// Bytes from the host not yet a whole packet, and packets for it.
    partial: Vec<u8>,
    outgoing: VecDeque<Vec<u8>>,
    pub address: [u8; 6],
    /// Its advertisement, and its answer to a scan.
    pub advertisement: Vec<u8>,
    pub scan_response: Vec<u8>,
    pub advertising: bool,
    /// Commands it does not know, for whoever wonders.
    pub unknown: std::collections::BTreeSet<u16>,
    random: u64,
    /// Its random address, the kind it advertises with, and how often.
    random_address: [u8; 6],
    own_kind: u8,
    interval: u16,
    /// The LE events the host would hear of.
    le_events: u64,
    /// How many data packets the host has room for, if it said.
    room: Option<u32>,
    host_buffers: u32,
    link: Option<Link>,
    /// When a phone that would connect hears the next advertisement.
    heard: Option<u64>,
    /// The watch went without a word: when the phone notices.
    missed: Option<u64>,
    phone: Central,
    /// Something was asked of the phone.
    stirred: bool,
}

/// The connection's handle: there is one.
const HANDLE: u16 = 0;
/// Why a connection ended (Core Specification 1.F).
const BY_THIS_HOST: u8 = 0x16;
const WRONG_KEY: u8 = 0x3D;

fn advance(index: u32, len: u32, size: u32) -> u32 {
    let (mut at, mut turn) = ((index >> 16) + len, index & 0xFFFF);
    if at >= size {
        at -= size;
        turn ^= 0xFFFF;
    }
    at << 16 | turn
}

fn used(read: u32, write: u32, size: u32) -> u32 {
    let (r, w) = (read >> 16, write >> 16);
    match r.cmp(&w) {
        std::cmp::Ordering::Equal => if (read ^ write) & 0xFFFF == 0 { 0 } else { size },
        std::cmp::Ordering::Less => w - r,
        std::cmp::Ordering::Greater => size - (r - w),
    }
}

impl Controller {
    /// LCPU let go.
    pub fn start(&mut self, now: u64) {
        let old = std::mem::take(self);
        self.keep(old, now);
        self.starting = Some(now + 2 * MS);
        self.random |= 0x2545_F491_4F6C_DD1D;
    }

    /// The chip reset, which stops it too.
    pub fn keep(&mut self, old: Controller, now: u64) {
        self.random = old.random;
        self.phone = old.phone;
        // The phone finds out when the link has been silent too long.
        self.missed = old.missed.or(old.link.map(|link| now + u64::from(link.timeout) * link::TIMEOUT));
        self.stirred = true;
    }

    pub fn due(&self) -> Option<u64> {
        if self.stirred {
            return Some(0);
        }
        let link = self.link.as_ref().and_then(Link::due);
        [self.starting, self.heard, self.missed, link, self.phone.due()].into_iter().flatten().min()
    }

    /// The phone there is, if it has reached the watch or not.
    pub fn phone(&self) -> &Central {
        &self.phone
    }

    /// The phone, to be asked something of.
    pub fn phone_mut(&mut self) -> &mut Central {
        self.stirred = true;
        &mut self.phone
    }

    /// The host's doorbells, a bit each.
    pub fn ring(&mut self, bells: u32, _now: u64) {
        self.rung |= bells & 1 != 0;
    }

    pub fn bells_unanswered(&self) -> u32 {
        u32::from(self.rung)
    }

    /// What it can do now; whether it rang the host.
    pub fn run(&mut self, mem: &mut DmaPort, now: u64) -> bool {
        if self.starting.is_some_and(|at| at <= now) {
            self.starting = None;
            self.up = true;
            // The ring to the host, set up by its writer.
            for (i, word) in [TO_HOST + 20, TO_HOST + 20, 0, 0, TO_HOST_SIZE].into_iter().enumerate() {
                mem.write(TO_HOST + 4 * i as u32, &word.to_le_bytes());
            }
            self.configure(mem);
            // It says so by completing a command nobody sent.
            self.outgoing.push_back(vec![h4::EVENT, 0x0E, 4, 1, 0x11, 0xFC, 0]);
        }
        let rung = self.up && std::mem::take(&mut self.rung);
        if rung {
            self.take(mem, now);
        }
        if rung || self.due().is_some_and(|at| at <= now) {
            self.stirred = false;
            self.air(now);
        }
        self.up && self.give(mem)
    }

    /// The phone's turn, and the link's.
    fn air(&mut self, now: u64) {
        if self.missed.is_some_and(|at| at <= now) {
            self.missed = None;
            self.phone.disconnected(0x08, now);
        }
        if self.phone.due().is_some_and(|at| at <= now) {
            self.phone.tick(now);
        }
        if self.heard.is_some_and(|at| at <= now) {
            self.heard = None;
            self.connect(now);
        }
        for what in self.link.as_mut().map(|link| link.arrived(now)).unwrap_or_default() {
            self.happened(what, now);
        }
        if self.link.as_ref().is_some_and(|link| link.speaking(now)) {
            self.exchange(now);
        }
        self.phone.flush(now);
        if let Some(link) = &mut self.link {
            for wish in std::mem::take(&mut self.phone.wishes) {
                match wish {
                    Wish::Encrypt(key) => {
                        link.key = Some(key);
                        link.after(now, 1, Later::KeyWanted);
                    }
                    // The change is for an instant six events off.
                    Wish::Parameters { interval, latency, timeout } => link.after(now, 7, Later::Parameters { interval, latency, timeout }),
                    Wish::End(reason) => link.after(now, 2, Later::Over { watch: reason, phone: BY_THIS_HOST }),
                }
            }
            for frame in std::mem::take(&mut self.phone.out) {
                for (i, piece) in frame.chunks(link.octets).enumerate() {
                    link.to_watch.push_back((i == 0, piece.to_vec()));
                }
            }
            match (self.phone.near && self.phone.on, link.silent) {
                (false, None) if !self.phone.near => link.silent = Some(now),
                (true, Some(_)) => link.silent = None,
                _ => {}
            }
            link.stir(now);
        }
        // A phone that wants the watch hears it the next time it says it
        // is there, or the time after.
        let (kind, address) = self.identity();
        let sought = self.up && self.advertising && self.link.is_none() && self.missed.is_none() && kind < 2 && self.phone.would_connect(address);
        if !sought {
            self.heard = None;
        } else if self.heard.is_none() {
            let interval = u64::from(self.interval.max(0x20)) * link::ADVERTISING;
            let delay = self.rand() % (interval + 10 * MS);
            self.heard = Some(now + delay);
        }
    }

    fn rand(&mut self) -> u64 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        self.random
    }

    /// The address it goes by, and its kind.
    fn identity(&self) -> (u8, [u8; 6]) {
        let kind = self.own_kind & 1;
        (kind, if kind == 1 { self.random_address } else { self.address })
    }

    fn connect(&mut self, now: u64) {
        self.advertising = false;
        let link = Link::new(now);
        let (kind, address) = self.phone.address();
        let enhanced = self.le_events >> 9 & 1 != 0;
        let mut told = vec![0];
        told.extend(HANDLE.to_le_bytes());
        told.extend([1, kind]); // the watch is the peripheral
        told.extend(address);
        if enhanced {
            told.extend([0; 12]);
        }
        for half in [link.interval, link.latency, link.timeout] {
            told.extend(half.to_le_bytes());
        }
        told.push(1); // the phone's clock, to 250 parts in a million
        self.le_event(if enhanced { 0x0A } else { 0x01 }, &told);
        self.link = Some(link);
        let watch = self.identity();
        self.phone.connected(watch, now);
        // Phones ask for these themselves, soon after.
        if let Some(link) = &mut self.link {
            link.after(now, 3, Later::Length);
            link.after(now, 5, Later::Phy);
        }
    }

    /// A packet each way.
    fn exchange(&mut self, now: u64) {
        let full = self.outgoing.len() > 8 || self.room == Some(0);
        let Some(link) = &mut self.link else { return };
        let up = link.to_phone.pop_front();
        let down = if full { None } else { link.to_watch.pop_front() };
        if up.is_none() && down.is_none() {
            return link.wait(now);
        }
        link.spoke(now, down.as_ref().map_or(0, |(_, bytes)| bytes.len()), up.as_ref().map_or(0, Vec::len));
        let mut frames = Vec::new();
        if let Some(bytes) = &up {
            link.partial.extend(bytes);
            while let [low, high, _, _, ..] = link.partial[..] {
                let len = 4 + usize::from(u16::from_le_bytes([low, high]));
                if link.partial.len() < len {
                    break;
                }
                frames.push(link.partial.drain(..len).collect::<Vec<u8>>());
            }
        }
        if let Some((begins, bytes)) = down {
            let mut packet = vec![h4::ACL];
            packet.extend((HANDLE | if begins { 2 << 12 } else { 1 << 12 }).to_le_bytes());
            packet.extend((bytes.len() as u16).to_le_bytes());
            packet.extend(bytes);
            self.outgoing.push_back(packet);
            self.room = self.room.map(|room| room - 1);
        }
        if up.is_some() {
            // Number Of Completed Packets: the host may send another.
            let [low, high] = HANDLE.to_le_bytes();
            self.event(0x13, &[1, low, high, 1, 0]);
        }
        for frame in frames {
            self.phone.receive(&frame, now);
        }
    }

    /// Something the link was to come to.
    fn happened(&mut self, what: Later, now: u64) {
        let Some(link) = &mut self.link else { return };
        let mut told = vec![0];
        told.extend(HANDLE.to_le_bytes());
        match what {
            Later::KeyWanted => {
                // No number and no diversifier: the key is Secure Connections'.
                told.remove(0);
                told.extend([0; 10]);
                if self.le_events >> 4 & 1 != 0 {
                    self.le_event(0x05, &told);
                } else {
                    self.keyed(None, now);
                }
            }
            Later::Encrypted => {
                let before = std::mem::replace(&mut link.encrypted, true);
                link.key = None;
                if before {
                    self.event(0x30, &told); // Encryption Key Refresh Complete
                } else {
                    told.push(1);
                    self.event(0x08, &told);
                }
                self.phone.encrypted(Ok(()));
            }
            Later::Parameters { interval, latency, timeout } => {
                link.retimed(now, interval, latency, timeout);
                for half in [interval, latency, timeout] {
                    told.extend(half.to_le_bytes());
                }
                self.le_event(0x03, &told);
            }
            Later::Features => {
                told.extend(FEATURES);
                self.le_event(0x04, &told);
            }
            Later::Version => {
                told.extend([0x0C, 0xFF, 0xFF, 0, 0]);
                self.event(0x0C, &told);
            }
            Later::Length => {
                if link.octets != 251 {
                    link.octets = 251;
                    told.remove(0);
                    told.extend([251, 0, 0x48, 0x08, 251, 0, 0x48, 0x08]);
                    self.le_event(0x07, &told);
                }
            }
            Later::Phy => {
                if !link.fast {
                    link.fast = true;
                    told.extend([2, 2]);
                    self.le_event(0x0C, &told);
                }
            }
            Later::Over { watch, phone } => {
                self.link = None;
                told.push(watch);
                self.event(0x05, &told);
                self.phone.disconnected(phone, now);
            }
        }
    }

    /// The host's key for the link, or that it has none.
    fn keyed(&mut self, ours: Option<[u8; 16]>, now: u64) {
        let Some(link) = &mut self.link else { return };
        match ours {
            Some(ours) if link.key == Some(ours) => link.after(now, 3, Later::Encrypted),
            // Each takes the other's first packet for a forgery.
            Some(_) => link.after(now, 3, Later::Over { watch: WRONG_KEY, phone: WRONG_KEY }),
            None => {
                link.key = None;
                self.phone.encrypted(Err(0x06));
            }
        }
    }

    fn le_event(&mut self, sub: u8, parameters: &[u8]) {
        if self.le_events >> (sub - 1) & 1 != 0 {
            self.event(0x3E, &[&[sub], parameters].concat());
        }
    }

    /// A command begun, whose end is another event.
    fn begun(&mut self, opcode: u16, link: bool) {
        let [low, high] = opcode.to_le_bytes();
        self.event(0x0F, &[if link { 0 } else { NO_CONNECTION }, 1, low, high]);
    }

    /// Its address, from the tags the host left it: each an identity, a
    /// status, a length and that many bytes.
    fn configure(&mut self, mem: &DmaPort) {
        let Some(nvds) = mem.read(NVDS, 256) else { return };
        let len = usize::from(u16::from_le_bytes([nvds[4], nvds[5]]));
        let mut tags = nvds.get(8..8 + len).unwrap_or(&[]);
        while let [tag, _, len, rest @ ..] = tags {
            let Some((value, after)) = rest.split_at_checked(usize::from(*len)) else { break };
            if let (1, Ok(address)) = (*tag, value.try_into()) {
                self.address = address;
            }
            tags = after;
        }
    }

    /// The host's ring, emptied.
    fn take(&mut self, mem: &mut DmaPort, now: u64) {
        let (Some(read), Some(write), Some(size)) = (mem.word(TO_CONTROLLER + 8), mem.word(TO_CONTROLLER + 12), mem.word(TO_CONTROLLER + 16)) else { return };
        let size = size & 0xFFFF;
        if size == 0 || size > 512 || read >> 16 >= size || write >> 16 >= size {
            return;
        }
        let len = used(read, write, size);
        let pool = mem.read(TO_CONTROLLER + 20, size as usize).unwrap_or_default();
        self.partial.extend((0..len).map(|i| pool[((read >> 16) + i) as usize % size as usize]));
        mem.write(TO_CONTROLLER + 8, &advance(read, len, size).to_le_bytes());
        while let Some(need) = self.packet() {
            let packet: Vec<u8> = self.partial.drain(..need).collect();
            match packet[0] {
                h4::COMMAND => self.command(u16::from_le_bytes([packet[1], packet[2]]), &packet[4..], now),
                h4::ACL => {
                    if let Some(link) = &mut self.link {
                        link.to_phone.push_back(packet[5..].to_vec());
                    }
                }
                _ => {}
            }
        }
    }

    /// The length of the first packet, if it is all here.
    fn packet(&mut self) -> Option<usize> {
        let p = &self.partial;
        let need = match *p.first()? {
            h4::COMMAND => 4 + usize::from(*p.get(3)?),
            h4::ACL => 5 + usize::from(u16::from_le_bytes([*p.get(3)?, *p.get(4)?])),
            _ => 1,
        };
        (p.len() >= need).then_some(need)
    }

    /// As much for the host as there is room for; whether there was any.
    fn give(&mut self, mem: &mut DmaPort) -> bool {
        let mut gave = false;
        while let Some(packet) = self.outgoing.front() {
            let (Some(read), Some(write)) = (mem.word(TO_HOST + 8), mem.word(TO_HOST + 12)) else { break };
            let len = packet.len() as u32;
            if TO_HOST_SIZE - used(read, write, TO_HOST_SIZE) < len {
                break;
            }
            let at = write >> 16;
            let first = (TO_HOST_SIZE - at).min(len) as usize;
            mem.write(TO_HOST + 20 + at, &packet[..first]);
            mem.write(TO_HOST + 20, &packet[first..]);
            mem.write(TO_HOST + 12, &advance(write, len, TO_HOST_SIZE).to_le_bytes());
            self.outgoing.pop_front();
            gave = true;
        }
        gave
    }

    fn event(&mut self, code: u8, parameters: &[u8]) {
        let mut packet = vec![h4::EVENT, code, parameters.len() as u8];
        packet.extend_from_slice(parameters);
        self.outgoing.push_back(packet);
    }

    /// A command's completion: what it returns, its status first.
    fn complete(&mut self, opcode: u16, returned: &[u8]) {
        let mut parameters = vec![1];
        parameters.extend_from_slice(&opcode.to_le_bytes());
        parameters.extend_from_slice(returned);
        self.event(0x0E, &parameters);
    }

    /// A command from the host (Core Specification 4.E.7).
    fn command(&mut self, opcode: u16, p: &[u8], now: u64) {
        let half = |at: usize| p.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        let linked = self.link.is_some() && half(0) == HANDLE;
        // Ends a command about the connection: that there is one, or not,
        // whose, and more.
        let about = |more: &[u8]| {
            let mut returned = vec![if linked { 0 } else { NO_CONNECTION }];
            returned.extend(half(0).to_le_bytes());
            returned.extend(more);
            returned
        };
        match opcode {
            // Disconnect.
            0x0406 => {
                self.begun(opcode, linked);
                if let Some(link) = self.link.as_mut().filter(|_| linked) {
                    link.after(now, 2, Later::Over { watch: BY_THIS_HOST, phone: p.get(2).copied().unwrap_or(0x13) });
                }
            }
            // Read Remote Version Information; LE Read Remote Features, Set
            // PHY and Connection Update, which the phone goes along with.
            0x041D | 0x2016 | 0x2032 | 0x2013 => {
                self.begun(opcode, linked);
                if let Some(link) = self.link.as_mut().filter(|_| linked) {
                    let (events, what) = match opcode {
                        0x041D => (2, Later::Version),
                        0x2016 => (2, Later::Features),
                        0x2032 => (3, Later::Phy),
                        _ => (8, Later::Parameters { interval: half(4), latency: half(6), timeout: half(8) }),
                    };
                    link.after(now, events, what);
                }
            }
            // LE Long Term Key Request Reply, and Negative Reply.
            0x201A | 0x201B => {
                self.complete(opcode, &about(&[]));
                let key = p.get(2..18).filter(|_| opcode == 0x201A).map(|key| std::array::from_fn(|i| key[15 - i]));
                self.keyed(key, now);
            }
            // LE Set Data Length.
            0x2022 => {
                self.complete(opcode, &about(&[]));
                if let Some(link) = &mut self.link {
                    link.after(now, 2, Later::Length);
                }
            }
            // LE Read PHY, Read Channel Map; Read RSSI, Read Transmit Power
            // Level: a phone an arm's length off.
            0x2030 => {
                let phy = if self.link.as_ref().is_some_and(|link| link.fast) { 2 } else { 1 };
                self.complete(opcode, &about(&[phy, phy]));
            }
            0x2015 => self.complete(opcode, &about(&[0xFF, 0xFF, 0xFF, 0xFF, 0x1F])),
            0x1405 => self.complete(opcode, &about(&[-52i8 as u8])),
            0x0C2D => self.complete(opcode, &about(&[0])),
            // Set Event Mask of LE's, and LE's random address.
            0x2001 => {
                self.le_events = p.get(..8).map_or(0, |mask| u64::from_le_bytes(mask.try_into().unwrap()));
                self.complete(opcode, &[0]);
            }
            0x2005 => {
                self.random_address = p.get(..6).and_then(|a| a.try_into().ok()).unwrap_or_default();
                self.complete(opcode, &[0]);
            }
            // Host Buffer Size, and Set Controller To Host Flow Control;
            // Host Number Of Completed Packets, which nothing answers.
            0x0C33 => {
                self.host_buffers = u32::from(half(3));
                self.complete(opcode, &[0]);
            }
            0x0C31 => {
                self.room = (p.first().is_some_and(|on| on & 1 != 0)).then_some(self.host_buffers);
                self.complete(opcode, &[0]);
            }
            0x0C35 => {
                let freed: u32 = p.get(1..).unwrap_or(&[]).chunks_exact(4).map(|c| u32::from(u16::from_le_bytes([c[2], c[3]]))).sum();
                self.room = self.room.map(|room| (room + freed).min(self.host_buffers));
            }
            // Reset.
            0x0C03 => {
                self.advertising = false;
                self.le_events = 0x1F;
                self.room = None;
                if let Some(link) = self.link.take() {
                    self.missed = Some(now + u64::from(link.timeout) * link::TIMEOUT);
                }
                self.complete(opcode, &[0]);
            }
            // Read Local Version: 5.3, and a company that is nobody's.
            0x1001 => self.complete(opcode, &[0, 0x0C, 0, 0, 0x0C, 0xFF, 0xFF, 0, 0]),
            // Read Local Supported Commands: all there are.
            0x1002 => {
                let mut returned = vec![0xFF; 65];
                returned[0] = 0;
                self.complete(opcode, &returned);
            }
            // Read Local Supported Features: LE, and with it BR/EDR.
            0x1003 => self.complete(opcode, &[0, 0, 0, 0, 0, 0x40, 0, 0, 0]),
            // Read BD_ADDR.
            0x1009 => {
                let mut returned = vec![0];
                returned.extend_from_slice(&self.address.clone());
                self.complete(opcode, &returned);
            }
            // Read Buffer Size: BR/EDR's, 251 bytes, eight of them.
            0x1005 => self.complete(opcode, &[0, 251, 0, 0, 8, 0, 0, 0]),
            // LE Read Buffer Size.
            0x2002 => self.complete(opcode, &[0, 251, 0, 8]),
            // LE Read Local Supported Features: encryption, the connection
            // parameters' request, longer packets, privacy, the 2M PHY.
            0x2003 => {
                let mut returned = vec![0];
                returned.extend(FEATURES);
                self.complete(opcode, &returned);
            }
            // LE Set Advertising Parameters, Data, Scan Response, Enable.
            0x2006 => {
                self.interval = half(0);
                self.own_kind = p.get(5).copied().unwrap_or(0);
                self.complete(opcode, &[0]);
            }
            0x2007 => self.complete(opcode, &[0, 0]),
            0x2008 | 0x2009 => {
                let len = usize::from(p.first().copied().unwrap_or(0));
                let data = p.get(1..1 + len).unwrap_or(&[]).to_vec();
                if opcode == 0x2008 { self.advertisement = data } else { self.scan_response = data }
                self.complete(opcode, &[0]);
            }
            0x200A => {
                self.advertising = p.first() == Some(&1);
                self.complete(opcode, &[0]);
            }
            // LE Read Filter Accept List Size, LE Read Resolving List Size.
            0x200F | 0x202A => self.complete(opcode, &[0, 8]),
            // LE Encrypt: the key and the data most significant byte last.
            0x2017 if p.len() >= 32 => {
                let turned = |bytes: &[u8]| -> [u8; 16] { std::array::from_fn(|i| bytes[15 - i]) };
                let mut block = turned(&p[16..32]);
                super::crypto::Aes::new(&turned(&p[..16])).encrypt(&mut block);
                let mut returned = vec![0];
                returned.extend(block.iter().rev());
                self.complete(opcode, &returned);
            }
            // LE Rand.
            0x2018 => {
                let mut returned = vec![0];
                returned.extend_from_slice(&self.rand().to_le_bytes());
                self.complete(opcode, &returned);
            }
            // LE Read Supported States: all of them.
            0x201C => self.complete(opcode, &[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x03, 0, 0]),
            // LE Read Suggested Default Data Length, and Maximum.
            0x2023 => self.complete(opcode, &[0, 27, 0, 0x48, 0x01]),
            0x202F => self.complete(opcode, &[0, 251, 0, 0x48, 0x08, 251, 0, 0x48, 0x08]),
            // Those that set something, and return only that they have: event
            // masks, flow control, names and scans of BR/EDR; LE's random
            // address, scan, lists, data length, PHY, resolution.
            0x0C01 | 0x0C63 | 0x0C13 | 0x0C18 | 0x0C1A | 0x0C24 | 0x0C45 | 0x0C52 | 0x0C56 | 0x0C6D | 0x0C7A | 0x080F
            | 0x200B | 0x200C | 0x2010 | 0x2011 | 0x2012 | 0x2024 | 0x2027 | 0x2028 | 0x2029 | 0x202D | 0x202E | 0x204E | 0x2031 => self.complete(opcode, &[0]),
            _ => {
                self.unknown.insert(opcode);
                // Unknown HCI Command.
                self.complete(opcode, &[1]);
            }
        }
    }
}
