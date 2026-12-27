//! A phone's Bluetooth, for a watch that has a radio: the far end of the
//! link a Pebble Round 2's controller keeps ([`crate::sf32::bt`]), from
//! L2CAP up. It is the central, as a phone is: it finds the watch
//! advertising, connects, pairs with it ([`smp`]) or knows it from before,
//! encrypts the link, and has a GATT server for the watch to find Pebble's
//! service on.
//!
//! That service carries PPoGATT, Pebble Protocol over GATT: packets
//! numbered modulo 32, acknowledged, a window of them at a time (Pebble
//! OS's `subsys/pp/transports/gatt/ppogatt_internal.h` says how each is
//! laid out). What goes over it is for [`Phone`], as what goes over a
//! console is on the emulator's board.

pub mod p256;
pub mod smp;

use std::collections::VecDeque;

use crate::clock::PS;
use crate::phone::Phone;
use smp::{Bond, Pairing, Step};

/// The phone's address, a static random one, as it is sent; and the key of
/// its identity.
const ADDRESS: (u8, [u8; 6]) = (1, [0x5A, 0x51, 0x41, 0x52, 0x41, 0xDA]);
const IDENTITY: [u8; 16] = *b"this phone's key";
const NAME: &[u8] = b"Zaqaru Phone";

/// L2CAP's channels.
const ATT: u16 = 4;
const SIGNALLING: u16 = 5;
const SECURITY: u16 = 6;

/// The most an attribute's value may be, with what carries it: Android's.
const MTU: u16 = 517;

/// PPoGATT's window, each way, and how long a packet waits to be
/// acknowledged before it and those after it are sent again.
const WINDOW: u8 = 25;
const RESEND: u64 = 5 * PS;

/// What the phone would have its link do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wish {
    /// Encrypt it, with this key.
    Encrypt([u8; 16]),
    /// Take the parameters the watch asked for: the interval, in units of
    /// 1.25 ms, the events the watch may sleep through, and the timeout,
    /// in units of 10 ms.
    Parameters { interval: u16, latency: u16, timeout: u16 },
    /// End it, for this reason (Core Specification 1.F).
    End(u8),
}

/// An attribute of the phone's GATT server.
struct Attribute {
    uuid: Vec<u8>,
    value: Vec<u8>,
    /// The last handle of the service it begins, if it does.
    end: u16,
}

const PRIMARY: [u8; 2] = [0x00, 0x28];
const CHARACTERISTIC: [u8; 2] = [0x03, 0x28];
const CONFIGURATION: [u8; 2] = [0x02, 0x29];
/// The handles that matter: Pebble's data, how it is subscribed to, and
/// what the service says of itself. The service begins at the first.
const PEBBLE: u16 = 10;
const DATA: u16 = 12;
const DATA_CONFIGURATION: u16 = 13;
const CHANGED_CONFIGURATION: u16 = 9;

/// Pebble's UUIDs, as sent: a number, and what they have in common.
fn pebble(number: u32) -> Vec<u8> {
    let mut out = vec![0xDA, 0xDA, 0x9B, 0x69, 0xA6, 0x1A, 0x42, 0xC6, 0xBB, 0x0F, 0x8E, 0x32];
    out.extend(number.to_le_bytes());
    out
}

/// The server's attributes, by handle, from 1.
fn attributes() -> Vec<Attribute> {
    let mut out: Vec<Attribute> = Vec::new();
    let mut service = |uuid: Vec<u8>, characteristics: &[(u8, Vec<u8>, Vec<u8>)]| {
        let begins = out.len();
        out.push(Attribute { uuid: PRIMARY.to_vec(), value: uuid, end: 0 });
        for (properties, uuid, value) in characteristics {
            let handle = out.len() as u16 + 2;
            let mut declared = vec![*properties];
            declared.extend(handle.to_le_bytes());
            declared.extend(uuid);
            out.push(Attribute { uuid: CHARACTERISTIC.to_vec(), value: declared, end: 0 });
            out.push(Attribute { uuid: uuid.clone(), value: value.clone(), end: 0 });
            if properties & 0x30 != 0 {
                out.push(Attribute { uuid: CONFIGURATION.to_vec(), value: vec![0, 0], end: 0 });
            }
        }
        out[begins].end = out.len() as u16;
    };
    // What is read, written with no answer, notified, indicated.
    const READ: u8 = 0x02;
    const WRITE: u8 = 0x04;
    const NOTIFY: u8 = 0x10;
    const INDICATE: u8 = 0x20;
    service(vec![0x00, 0x18], &[(READ, vec![0x00, 0x2A], NAME.to_vec()), (READ, vec![0x01, 0x2A], vec![0x40, 0x00])]);
    service(vec![0x01, 0x18], &[(INDICATE, vec![0x05, 0x2A], vec![1, 0, 0xFF, 0xFF])]);
    // The versions it speaks, the system's UUID, and a session for both the
    // system and apps.
    let mut meta = vec![1, 1];
    meta.extend([0; 16]);
    meta.push(1);
    service(pebble(0x1000_0000), &[(WRITE | NOTIFY, pebble(0x1000_0001), vec![]), (READ, pebble(0x1000_0002), meta)]);
    out
}

/// PPoGATT's state, from the end that has the service.
#[derive(Clone, Debug, Default)]
struct Transport {
    /// A reset under way, or done.
    resetting: bool,
    open: bool,
    /// How many packets the watch takes unacknowledged.
    window: u8,
    /// The next number each way, and those sent and not acknowledged, with
    /// when the oldest was last sent.
    next: u8,
    expected: u8,
    unacknowledged: VecDeque<(u8, Vec<u8>)>,
    since: u64,
}

mod packet {
    pub const DATA: u8 = 0;
    pub const ACK: u8 = 1;
    pub const RESET: u8 = 2;
    pub const RESET_COMPLETE: u8 = 3;
}

/// The phone's end of a connection.
#[derive(Clone, Debug)]
struct Connection {
    watch: (u8, [u8; 6]),
    encrypted: bool,
    mtu: u16,
    subscribed: [bool; 2],
    transport: Transport,
}

/// The phone: its Bluetooth, and its app.
#[derive(Clone, Debug)]
pub struct Central {
    pub phone: Phone,
    /// Its Bluetooth is on.
    pub on: bool,
    /// It is close enough to hear and be heard.
    pub near: bool,
    pub bond: Option<Bond>,
    /// Its owner has asked it to pair with the watch.
    seeking: bool,
    pairing: Option<(Pairing, u64)>,
    /// The digits it shows, for its owner to compare with the watch's.
    pub digits: Option<u32>,
    connection: Option<Connection>,
    /// L2CAP frames for the watch, and what is wanted of the link.
    pub out: VecDeque<Vec<u8>>,
    pub wishes: VecDeque<Wish>,
    random: u64,
}

impl Default for Central {
    fn default() -> Central {
        Central {
            phone: Phone::by_air(),
            on: true,
            near: true,
            bond: None,
            seeking: false,
            pairing: None,
            digits: None,
            connection: None,
            out: VecDeque::new(),
            wishes: VecDeque::new(),
            random: 0x9E37_79B9_7F4A_7C15,
        }
    }
}

impl Central {
    /// Does as it is told, in words: `pair`, `forget`; `on`, `off`; `away`,
    /// out of the watch's reach, and `near`; `notify FROM: TEXT`; and
    /// `hours 12` or `24`.
    pub fn command(&mut self, words: &str, now: u64) -> Result<(), String> {
        let (verb, rest) = words.trim().split_once(' ').unwrap_or((words.trim(), ""));
        match (verb, rest.trim()) {
            ("pair", "") => self.pair(),
            ("forget", "") => self.forget(),
            ("on" | "off", "") => self.turn(verb == "on"),
            ("away" | "near", "") => self.near = verb == "near",
            ("hours", hours @ ("12" | "24")) => self.phone.set_hours(hours == "24", now),
            ("notify", said) if !said.is_empty() => {
                let (from, text) = said.split_once(": ").unwrap_or((said, ""));
                self.phone.notify(from, text, now);
            }
            _ if Phone::lives(words) => return self.phone.live(words, now),
            _ => return Err(format!("phone `{}`: expected `pair`, `forget`, `on`, `off`, `away`, `near`, `notify FROM: TEXT`, `hours 12|24`, `zone MINUTES [NAME]` or `install PATH`", words.trim())),
        }
        Ok(())
    }

    /// Seeks the watch, to pair with it anew.
    pub fn pair(&mut self) {
        self.bond = None;
        self.seeking = true;
        if self.connection.is_some() {
            self.wishes.push_back(Wish::End(0x13));
        }
    }

    /// Forgets the watch, which is not told.
    pub fn forget(&mut self) {
        self.bond = None;
        self.seeking = false;
        if self.connection.is_some() {
            self.wishes.push_back(Wish::End(0x13));
        }
    }

    /// Turns its Bluetooth on or off.
    pub fn turn(&mut self, on: bool) {
        if !on && self.on && self.connection.is_some() {
            self.wishes.push_back(Wish::End(0x15));
        }
        self.on = on;
    }

    /// Whether it would connect to a watch it heard at `address`.
    pub fn would_connect(&self, address: [u8; 6]) -> bool {
        self.on && self.near && self.connection.is_none() && (self.seeking || self.bond.as_ref().is_some_and(|bond| bond.watch == address))
    }

    pub fn address(&self) -> (u8, [u8; 6]) {
        ADDRESS
    }

    /// When it next has something to do by itself.
    pub fn due(&self) -> Option<u64> {
        let resend = self.connection.as_ref().filter(|c| !c.transport.unacknowledged.is_empty()).map(|c| c.transport.since + RESEND);
        [self.phone.due(), self.pairing.as_ref().map(|&(_, since)| since + smp::TIMEOUT), resend].into_iter().flatten().min()
    }

    /// Time passing.
    pub fn tick(&mut self, now: u64) {
        if self.pairing.as_ref().is_some_and(|&(_, since)| now >= since + smp::TIMEOUT) {
            self.unpaired("the watch did not answer: it is accepted with its top button", now);
        }
        if let Some(connection) = &mut self.connection {
            let transport = &mut connection.transport;
            if !transport.unacknowledged.is_empty() && now >= transport.since + RESEND {
                transport.since = now;
                let again: Vec<Vec<u8>> = transport.unacknowledged.iter().map(|(_, bytes)| bytes.clone()).collect();
                again.iter().for_each(|bytes| self.notify(bytes));
            }
        }
        self.phone.tick(now);
        self.flush(now);
    }

    /// A connection made to the watch at `watch`.
    pub fn connected(&mut self, watch: (u8, [u8; 6]), now: u64) {
        self.out.clear();
        self.wishes.clear();
        self.connection = Some(Connection { watch, encrypted: false, mtu: 23, subscribed: [false; 2], transport: Transport::default() });
        match &self.bond {
            Some(bond) => self.wishes.push_back(Wish::Encrypt(bond.key)),
            None => {
                let mut random = self.random;
                let mut pairing = Pairing::new(&mut || xorshift(&mut random), ADDRESS, watch);
                self.random = random;
                let asked = std::mem::take(&mut pairing.out);
                self.pairing = Some((pairing, now));
                self.secure(asked);
            }
        }
    }

    /// The connection is gone, for `reason`.
    pub fn disconnected(&mut self, _reason: u8, now: u64) {
        self.connection = None;
        self.out.clear();
        self.wishes.clear();
        self.phone.closed("the watch went out of reach", now);
        if self.pairing.is_some() {
            self.unpaired("the watch went away", now);
        }
    }

    /// The link is encrypted, or — for `reason` — is not.
    pub fn encrypted(&mut self, made: Result<(), u8>) {
        let Some(connection) = &mut self.connection else { return };
        match made {
            Ok(()) => {
                connection.encrypted = true;
                let watch = connection.watch.1;
                if let Some((mut pairing, _)) = self.pairing.take() {
                    if let Some(key) = pairing.encrypted(&IDENTITY) {
                        self.secure(std::mem::take(&mut pairing.out));
                        self.bond = Some(Bond { watch, key });
                        self.seeking = false;
                        self.digits = None;
                        self.phone.outcome("paired with the watch".into());
                    }
                }
                let mut request = vec![0x02];
                request.extend(MTU.to_le_bytes());
                self.frame(ATT, &request);
            }
            Err(_) => {
                // It has been reset, or made to forget: so does the phone,
                // or it would ask forever.
                self.bond = None;
                self.phone.outcome("could not connect: the watch has forgotten this phone, and is to be paired with again".into());
                self.wishes.push_back(Wish::End(0x13));
            }
        }
    }

    fn unpaired(&mut self, why: &str, _now: u64) {
        self.pairing = None;
        self.digits = None;
        self.seeking = false;
        self.phone.outcome(format!("could not pair: {why}"));
        if self.connection.is_some() {
            self.wishes.push_back(Wish::End(0x13));
        }
    }

    fn secure(&mut self, messages: Vec<Vec<u8>>) {
        messages.iter().for_each(|message| self.frame(SECURITY, message));
    }

    /// An L2CAP frame for the watch.
    fn frame(&mut self, channel: u16, payload: &[u8]) {
        let mut out = Vec::with_capacity(payload.len() + 4);
        out.extend((payload.len() as u16).to_le_bytes());
        out.extend(channel.to_le_bytes());
        out.extend(payload);
        self.out.push_back(out);
    }

    /// Pebble's data, for the watch.
    fn notify(&mut self, bytes: &[u8]) {
        let mut out = vec![0x1B];
        out.extend(DATA.to_le_bytes());
        out.extend(bytes);
        self.frame(ATT, &out);
    }

    /// An L2CAP frame from the watch, whole.
    pub fn receive(&mut self, frame: &[u8], now: u64) {
        let Some((header, payload)) = frame.split_at_checked(4) else { return };
        match u16::from_le_bytes([header[2], header[3]]) {
            ATT => self.attribute(payload, now),
            SIGNALLING => self.signal(payload),
            SECURITY => {
                let Some((pairing, since)) = &mut self.pairing else { return };
                *since = now;
                let step = pairing.receive(payload);
                let answers = std::mem::take(&mut pairing.out);
                self.secure(answers);
                match step {
                    Step::Nothing => {}
                    Step::Compare(digits) => self.digits = Some(digits),
                    Step::Encrypt(key) => self.wishes.push_back(Wish::Encrypt(key)),
                    Step::Failed(why) => self.unpaired(&why, now),
                }
            }
            _ => {}
        }
        self.flush(now);
    }

    /// L2CAP's own messages (Core Specification 3.A.4).
    fn signal(&mut self, message: &[u8]) {
        let [code, id, _, _, body @ ..] = message else { return };
        let half = |at: usize| u16::from_le_bytes([body[at], body[at + 1]]);
        match code {
            // The watch would have other connection parameters: it may.
            0x12 if body.len() >= 8 => {
                self.frame(SIGNALLING, &[0x13, *id, 2, 0, 0, 0]);
                self.wishes.push_back(Wish::Parameters { interval: half(2), latency: half(4), timeout: half(6) });
            }
            // An answer.
            0x01 | 0x13 => {}
            // Not understood.
            _ => self.frame(SIGNALLING, &[0x01, *id, 2, 0, 0, 0]),
        }
    }

    /// The attribute protocol (3.F.3): what the watch asks of the server,
    /// or answers.
    fn attribute(&mut self, request: &[u8], now: u64) {
        let Some(connection) = &mut self.connection else { return };
        let Some((&opcode, body)) = request.split_first() else { return };
        let half = |at: usize| body.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        let room = usize::from(connection.mtu);
        let table = attributes();
        // Those from one handle to another, with their handles.
        let within = |from: u16, to: u16| {
            table.iter().enumerate().map(|(i, a)| (i as u16 + 1, a)).filter(move |(handle, _)| (from..=to).contains(handle)).collect::<Vec<_>>()
        };
        const NOT_FOUND: u8 = 0x0A;
        let mut refused = (half(0).unwrap_or(0), NOT_FOUND);
        // Entries of a list, all as long as the first, while there is room.
        let list = |mut out: Vec<u8>, entries: Vec<Vec<u8>>| -> Option<Vec<u8>> {
            let len = entries.first()?.len();
            for entry in entries.iter().take_while(|entry| entry.len() == len) {
                if out.len() + len > room {
                    break;
                }
                out.extend(entry);
            }
            Some(out)
        };
        let secret = |handle: u16| handle > PEBBLE && !connection.encrypted;
        let answer = match (opcode, half(0), half(2)) {
            // Exchange MTU: a request, and an answer to the phone's.
            (0x02 | 0x03, Some(theirs), _) => {
                connection.mtu = theirs.clamp(23, MTU);
                let mut out = vec![0x03];
                out.extend(MTU.to_le_bytes());
                if opcode == 0x03 {
                    return;
                }
                Some(out)
            }
            // Find Information: which types are where.
            (0x04, Some(from), Some(to)) => {
                let found = within(from, to);
                let short = found.first().is_some_and(|(_, a)| a.uuid.len() == 2);
                list(vec![0x05, if short { 1 } else { 2 }], found.iter().map(|(handle, a)| [&handle.to_le_bytes()[..], &a.uuid].concat()).collect())
            }
            // Find By Type Value: which services are of a kind.
            (0x06, Some(from), Some(to)) => {
                let (kind, value) = (body.get(4..6).unwrap_or(&[]), body.get(6..).unwrap_or(&[]));
                let found = within(from, to).into_iter().filter(|(_, a)| a.uuid == kind && a.value == value);
                list(vec![0x07], found.map(|(handle, a)| [handle.to_le_bytes(), a.end.to_le_bytes()].concat()).collect())
            }
            // Read By Type, and By Group Type.
            (0x08 | 0x10, Some(from), Some(to)) => {
                let kind = body.get(4..).unwrap_or(&[]);
                let found: Vec<Vec<u8>> = within(from, to)
                    .into_iter()
                    .filter(|(_, a)| a.uuid == kind)
                    .map(|(handle, a)| {
                        let mut entry = handle.to_le_bytes().to_vec();
                        if opcode == 0x10 {
                            entry.extend(a.end.to_le_bytes());
                        }
                        entry.extend(&a.value);
                        entry.truncate(room - 2);
                        entry
                    })
                    .collect();
                let len = found.first().map_or(0, Vec::len) as u8;
                list(vec![opcode + 1, len], found)
            }
            // Read, and Read Blob: the rest of one.
            (0x0A | 0x0C, Some(handle), _) => {
                let from = if opcode == 0x0C { usize::from(half(2).unwrap_or(0)) } else { 0 };
                refused = (handle, if secret(handle) { 0x0F } else { 0x01 });
                let value = match handle {
                    DATA_CONFIGURATION => Some(vec![u8::from(connection.subscribed[1]), 0]),
                    CHANGED_CONFIGURATION => Some(vec![u8::from(connection.subscribed[0]) << 1, 0]),
                    _ => within(handle, handle).first().map(|(_, a)| a.value.clone()),
                };
                value.filter(|_| !secret(handle)).map(|value| {
                    let mut out = vec![opcode + 1];
                    out.extend(value.get(from..).unwrap_or(&[]).iter().take(room - 1));
                    out
                })
            }
            // Write, which is answered, and Write Command, which is not.
            (0x12 | 0x52, Some(handle), _) => {
                refused = (handle, if secret(handle) { 0x0F } else { 0x03 });
                let value = body[2..].to_vec();
                let taken = !secret(handle)
                    && match handle {
                        DATA => {
                            self.packet(&value, now);
                            true
                        }
                        DATA_CONFIGURATION | CHANGED_CONFIGURATION => {
                            let on = value.first().is_some_and(|&v| v & 3 != 0);
                            connection.subscribed[usize::from(handle == DATA_CONFIGURATION)] = on;
                            if handle == DATA_CONFIGURATION && !on {
                                connection.transport = Transport::default();
                                self.phone.closed("the watch let go of the phone's app", now);
                            }
                            true
                        }
                        _ => false,
                    };
                if opcode == 0x52 {
                    return;
                }
                taken.then(|| vec![0x13])
            }
            // An error, for what the phone asked; a confirmation; and what
            // the watch notifies, which nobody subscribed to.
            (0x01 | 0x1B | 0x1E, ..) => return,
            _ => {
                refused.1 = 0x06;
                None
            }
        };
        let answer = answer.unwrap_or_else(|| {
            let mut out = vec![0x01, opcode];
            out.extend(refused.0.to_le_bytes());
            out.push(refused.1);
            out
        });
        self.frame(ATT, &answer);
    }

    /// A PPoGATT packet from the watch.
    fn packet(&mut self, bytes: &[u8], now: u64) {
        let Some(connection) = &mut self.connection else { return };
        let transport = &mut connection.transport;
        let Some((&header, payload)) = bytes.split_first() else { return };
        let number = header >> 3;
        match header & 7 {
            // The watch would begin: the phone says how much it takes.
            packet::RESET => {
                let was_open = transport.open;
                *transport = Transport { resetting: true, ..Transport::default() };
                if was_open {
                    self.phone.closed("the watch began again", now);
                }
                self.notify(&[packet::RESET_COMPLETE, WINDOW, WINDOW]);
            }
            packet::RESET_COMPLETE if transport.resetting => {
                transport.resetting = false;
                transport.open = true;
                transport.window = payload.first().copied().unwrap_or(4).clamp(1, WINDOW);
                self.phone.opened(now);
            }
            packet::DATA if transport.open => {
                // One out of turn is told what was last taken in it.
                let taken = number == transport.expected;
                if taken {
                    transport.expected = (number + 1) % 32;
                }
                let last = (transport.expected + 31) % 32;
                self.notify(&[packet::ACK | last << 3]);
                if taken {
                    self.phone.take(payload, now);
                }
            }
            // Those up to a number, all at once.
            packet::ACK if transport.open => {
                if let Some(at) = transport.unacknowledged.iter().position(|&(sent, _)| sent == number) {
                    transport.unacknowledged.drain(..=at);
                    transport.since = now;
                }
            }
            _ => {}
        }
    }

    /// Sends as much of what the phone's app has to say as the window has
    /// room for.
    pub fn flush(&mut self, now: u64) {
        while let Some(connection) = &mut self.connection {
            let transport = &mut connection.transport;
            if !transport.open || !connection.subscribed[1] || transport.unacknowledged.len() >= usize::from(transport.window) || self.phone.stream_out.is_empty() {
                break;
            }
            let room = (usize::from(connection.mtu) - 4).min(self.phone.stream_out.len());
            let mut bytes = vec![packet::DATA | transport.next << 3];
            bytes.extend(self.phone.stream_out.drain(..room));
            if transport.unacknowledged.is_empty() {
                transport.since = now;
            }
            transport.unacknowledged.push_back((transport.next, bytes.clone()));
            transport.next = (transport.next + 1) % 32;
            self.notify(&bytes);
        }
    }

    /// How the phone stands with the watch, and what it is doing.
    pub fn status(&self) -> String {
        let mut out = String::from("phone: ");
        out += &match (&self.connection, self.digits) {
            _ if !self.on => "its Bluetooth is off".to_string(),
            _ if !self.near => "out of the watch's reach".to_string(),
            (Some(_), Some(digits)) => format!("pairing: it shows {digits:06}; if the watch does too, accept on the watch, with its top button"),
            (Some(_), None) if self.pairing.is_some() => "pairing with the watch".to_string(),
            (Some(connection), None) if !connection.encrypted => "connected to the watch".to_string(),
            (Some(connection), None) if !connection.transport.open => "connected to the watch, which has not opened a session".to_string(),
            (Some(_), None) => "connected to the watch, and in session with it".to_string(),
            (None, _) if self.seeking => "looking for the watch, to pair with it".to_string(),
            (None, _) if self.bond.is_some() => "paired with the watch, and looking for it".to_string(),
            (None, _) => "not paired with the watch".to_string(),
        };
        out.push('\n');
        out + &self.phone.status_of_work()
    }

    /// Whether the watch and the phone's app are in session.
    pub fn in_session(&self) -> bool {
        self.connection.as_ref().is_some_and(|connection| connection.transport.open)
    }
}

fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state >> 24
}

/// A bond, as a file keeps it: the watch's address and the key, in hex.
impl std::fmt::Display for Bond {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.watch.iter().rev().chain(&self.key).enumerate().try_for_each(|(i, byte)| write!(f, "{}{byte:02x}", if i == 6 { " " } else { "" }))
    }
}

impl std::str::FromStr for Bond {
    type Err = String;

    fn from_str(text: &str) -> Result<Bond, String> {
        let bytes: Option<Vec<u8>> = text.trim().split_once(' ').filter(|(watch, key)| text.is_ascii() && (watch.len(), key.len()) == (12, 32)).and_then(|(watch, key)| {
            let digits = [watch, key].concat();
            (0..22).map(|i| u8::from_str_radix(&digits[2 * i..2 * i + 2], 16).ok()).collect()
        });
        let bytes = bytes.ok_or("a phone's bond is the watch's address and a key, in hex")?;
        Ok(Bond { watch: std::array::from_fn(|i| bytes[5 - i]), key: bytes[6..].try_into().unwrap() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(central: &mut Central, request: &[u8]) -> Vec<u8> {
        central.out.clear();
        central.attribute(request, 0);
        central.out.pop_front().map(|frame| frame[4..].to_vec()).unwrap_or_default()
    }

    /// The service is found as the watch looks for it: by its UUID, then
    /// its characteristics, then their descriptors.
    #[test]
    fn the_watch_finds_pebbles_service() {
        let mut central = Central::default();
        central.connected((0, [1; 6]), 0);
        let mut find = vec![0x06, 1, 0, 0xFF, 0xFF, 0x00, 0x28];
        find.extend(pebble(0x1000_0000));
        assert_eq!(asked(&mut central, &find), [0x07, 10, 0, 15, 0]);
        // On an MTU of 23, one 128-bit characteristic at a time.
        let found = asked(&mut central, &[0x08, 10, 0, 15, 0, 0x03, 0x28]);
        assert_eq!(found[..7], [0x09, 21, 11, 0, 0x14, 12, 0]);
        assert_eq!(asked(&mut central, &[0x04, 13, 0, 13, 0]), [0x05, 1, 13, 0, 0x02, 0x29]);
        // There is nothing after it.
        assert_eq!(asked(&mut central, &[0x10, 16, 0, 0xFF, 0xFF, 0x00, 0x28]), [0x01, 0x10, 16, 0, 0x0A]);
        // What it says of itself is for an encrypted link only.
        assert_eq!(asked(&mut central, &[0x0A, 15, 0]), [0x01, 0x0A, 15, 0, 0x0F]);
        central.encrypted(Ok(()));
        assert_eq!(asked(&mut central, &[0x0A, 15, 0]).len(), 20);
        assert_eq!(asked(&mut central, &[0x0A, 99, 0]), [0x01, 0x0A, 99, 0, 0x01]);
    }

    /// A window's worth at a time, and an acknowledgment lets more go.
    #[test]
    fn packets_wait_for_the_window() {
        let mut central = Central::default();
        central.connected((0, [1; 6]), 0);
        central.encrypted(Ok(()));
        assert_eq!(asked(&mut central, &[0x12, 13, 0, 1, 0]), [0x13]);
        central.packet(&[packet::RESET, 1], 0);
        central.packet(&[packet::RESET_COMPLETE, 2, 2], 0);
        assert!(central.in_session());
        central.phone.stream_out.clear();
        central.phone.stream_out.extend([7; 19 * 3]);
        central.out.clear();
        central.flush(0);
        assert_eq!((central.out.len(), central.phone.stream_out.len()), (2, 19));
        central.packet(&[packet::ACK | 1 << 3], 0);
        central.flush(0);
        assert_eq!((central.out.len(), central.phone.stream_out.len()), (3, 0));
        // One never acknowledged is sent again.
        central.tick(RESEND);
        assert_eq!(central.out.len(), 4);
        assert_eq!(central.out[2], central.out[3]);
    }

    #[test]
    fn a_bond_is_kept_as_text() {
        let bond = Bond { watch: [6, 5, 4, 3, 2, 1], key: [0xAB; 16] };
        assert_eq!(bond.to_string(), format!("010203040506 {}", "ab".repeat(16)));
        assert_eq!(bond.to_string().parse(), Ok(bond));
        assert!("010203040506".parse::<Bond>().is_err());
    }
}
