//! A phone, for a watch that has none: the other end of Pebble Protocol,
//! spoken over the watch's console.
//!
//! Pebble OS as built for its emulator board takes Pebble Protocol — what a
//! phone's app speaks to a watch over Bluetooth — in frames on its console
//! UART, among the text of its log and its shell (its `subsys/console/
//! frame.c` and `subsys/pp/transports/console.c`):
//!
//! ```text
//! ESC _ <channel> <base64(seq, payload, crc32)> ESC \
//! ```
//!
//! A frame with a sequence number other than zero is acknowledged, by a
//! frame on channel `A` that carries the number, and sent again until it
//! is; one is sent at a time. Channel `P` is Pebble Protocol's: a payload's
//! first byte opens a session, closes it, or says the rest is the session's
//! data — a stream of Pebble Protocol messages, each a length, an endpoint
//! and that many bytes.
//!
//! [`Phone`] is that far end: fed the console's bytes, it takes the frames
//! out of them and leaves the text; asked, it opens a session, says what
//! kind of phone it is, sets the watch's time and time zone, and installs
//! an app — as a phone's app does, a message at a time (libpebble2 is the
//! reference for which messages, and in what order).

use std::collections::{BTreeMap, VecDeque};

use crate::clock::PS;

/// The most a frame's payload may be.
pub const FRAME_MTU: usize = 512;
const ESC: u8 = 0x1B;
const CHANNEL_ACK: u8 = b'A';
const CHANNEL_PROTOCOL: u8 = b'P';
const OP_DATA: u8 = 1;
const OP_OPEN: u8 = 2;
const OP_CLOSE: u8 = 3;
/// The most a frame is in base64, its channel before it.
const FRAME_MOST: usize = 1 + (1 + FRAME_MTU + 4).div_ceil(3) * 4;

/// How long a frame waits for its acknowledgment before it is sent again,
/// and how long before the watch is given up on.
const RESEND: u64 = PS;
const GIVE_UP: u64 = 20 * PS;
/// How long the watch has to answer a message that wants an answer.
const ANSWER: u64 = 30 * PS;

mod life;
pub mod voice;

/// How many lines apps have logged are kept for whoever takes them.
const LOGGED_KEPT: usize = 1000;

/// Pebble Protocol's endpoints, of those a phone needs here.
pub mod endpoint {
    pub const TIME: u16 = 0x000B;
    pub const PHONE_VERSION: u16 = 0x0011;
    pub const APP_RUN_STATE: u16 = 0x0034;
    pub const APP_FETCH: u16 = 0x1771;
    pub const PING: u16 = 0x07D1;
    pub const BLOB_DB: u16 = 0xB1DB;
    pub const BLOB_DB_BACK: u16 = 0xB2DB;
    pub const MUSIC: u16 = 0x0020;
    pub const PHONE: u16 = 0x0021;
    pub const AUDIO: u16 = 0x2710;
    pub const VOICE: u16 = 0x2AF8;
    pub const TIMELINE_ACTION: u16 = 0x2CB0;
    pub const APP_MESSAGE: u16 = 0x0030;
    pub const APP_LOG: u16 = 0x07D6;
    pub const PUT_BYTES: u16 = 0xBEEF;
}

/// CRC-32 as zlib has it, carried on from `crc`.
pub fn crc32(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    for &byte in data {
        c ^= u32::from(byte);
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// The checksum Pebble's transfers end with: an STM32's CRC unit fed the
/// data a little-endian word at a time, the last word's bytes — if it is
/// short — the other way round and from its low end.
pub fn stm32_crc(data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for chunk in data.chunks(4) {
        let word = if chunk.len() == 4 {
            u32::from_le_bytes(chunk.try_into().unwrap())
        } else {
            chunk.iter().fold(0, |word, &byte| word << 8 | u32::from(byte))
        };
        crc ^= word;
        for _ in 0..32 {
            crc = if crc & 0x8000_0000 != 0 { crc << 1 ^ 0x04C1_1DB7 } else { crc << 1 };
        }
    }
    crc
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &byte)| n | u32::from(byte) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { BASE64[(n >> (18 - 6 * i) & 63) as usize] } else { b'=' });
        }
    }
    out
}

fn base64_decode(text: &[u8]) -> Option<Vec<u8>> {
    if text.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    for (at, chunk) in text.chunks(4).enumerate() {
        let padding = chunk.iter().rev().take_while(|&&c| c == b'=').count();
        if padding > 2 || padding > 0 && at != text.len() / 4 - 1 {
            return None;
        }
        let mut n = 0u32;
        for &c in &chunk[..4 - padding] {
            n = n << 6 | BASE64.iter().position(|&b| b == c)? as u32;
        }
        n <<= 6 * padding;
        out.extend(&n.to_be_bytes()[1..4 - padding]);
    }
    Some(out)
}

/// A frame: `payload` on `channel`, numbered `seq`.
pub fn frame(channel: u8, seq: u8, payload: &[u8]) -> Vec<u8> {
    let mut body = vec![seq];
    body.extend(payload);
    let crc = crc32(crc32(0, &[channel]), &body);
    body.extend(crc.to_le_bytes());
    let mut out = vec![ESC, b'_', channel];
    out.extend(base64_encode(&body));
    out.extend([ESC, b'\\']);
    out
}

/// What is inside a frame's delimiters, if it is whole: its channel, its
/// number and its payload.
fn unframe(inside: &[u8]) -> Option<(u8, u8, Vec<u8>)> {
    let (&channel, encoded) = inside.split_first()?;
    let mut raw = base64_decode(encoded)?;
    if raw.len() < 5 {
        return None;
    }
    let crc = u32::from_le_bytes(raw[raw.len() - 4..].try_into().unwrap());
    raw.truncate(raw.len() - 4);
    (crc == crc32(crc32(0, &[channel]), &raw)).then(|| (channel, raw[0], raw[1..].to_vec()))
}

/// A Pebble Protocol message: its length, its endpoint, and it.
pub fn message(endpoint: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 4);
    out.extend((payload.len() as u16).to_be_bytes());
    out.extend(endpoint.to_be_bytes());
    out.extend(payload);
    out
}

/// An app, as a phone sends one: what the watch's app database is told of
/// it, and its parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub name: String,
    pub uuid: [u8; 16],
    /// Its entry in the watch's app database.
    pub metadata: Vec<u8>,
    /// Its parts, each with the kind of thing a transfer says it is: the
    /// binary, then its resources and its worker if it has them.
    pub parts: Vec<(u8, Vec<u8>)>,
    /// Its other half, if it has one, which runs on the phone.
    pub companion: Option<Companion>,
}

/// An app's JavaScript half (PebbleKit JS), as its `.pbw` has it, and what
/// the `.pbw` says of the app: `appinfo.json`, with its messages' keys. The
/// phone runs neither: whoever holds the phone does (see [`Phone::news`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Companion {
    pub script: Vec<u8>,
    pub info: Vec<u8>,
}

/// The kinds of thing a transfer carries, of those an app is made of.
pub const PART_RESOURCES: u8 = 4;
pub const PART_BINARY: u8 = 5;
pub const PART_WORKER: u8 = 7;

/// The platform directories of a `.pbw` a Pebble Round 2 takes its binary
/// from, best first: its own, then — as its firmware scales their apps to
/// its screen — the first Pebble Round's.
pub const ROUND_2_PLATFORMS: [&str; 2] = ["gabbro", "chalk"];

impl App {
    /// An app out of its binary — whose header says what it is — and what
    /// else it has.
    pub fn new(binary: Vec<u8>, resources: Option<Vec<u8>>, worker: Option<Vec<u8>>) -> Result<App, String> {
        // The header, as the SDK lays it out: a sentinel; the versions of
        // the structure, the SDK and the app, a pair of bytes each; the
        // size, an offset and a checksum; the app's name and its maker's,
        // 32 bytes each; then the icon, the symbol table, the flags, the
        // relocations' count, and the UUID.
        if binary.len() < 120 || &binary[..8] != b"PBLAPP\0\0" {
            return Err("the binary does not begin as a Pebble app does".into());
        }
        let word = |at: usize| u32::from_le_bytes(binary[at..at + 4].try_into().unwrap());
        let name_bytes = &binary[24..56];
        let name = String::from_utf8_lossy(&name_bytes[..name_bytes.iter().position(|&b| b == 0).unwrap_or(32)]).into_owned();
        let uuid: [u8; 16] = binary[104..120].try_into().unwrap();
        let mut metadata = Vec::with_capacity(126);
        metadata.extend(uuid);
        metadata.extend(word(96).to_le_bytes()); // flags
        metadata.extend(word(88).to_le_bytes()); // icon
        metadata.extend([binary[12], binary[13]]); // the app's version
        metadata.extend([binary[10], binary[11]]); // the SDK's
        metadata.extend([0, 0]); // a watchface's background and template
        let mut fixed = [0u8; 96];
        fixed[..name.len().min(95)].copy_from_slice(&name.as_bytes()[..name.len().min(95)]);
        metadata.extend(fixed);
        let mut parts = vec![(PART_BINARY, binary)];
        parts.extend(resources.map(|bytes| (PART_RESOURCES, bytes)));
        parts.extend(worker.map(|bytes| (PART_WORKER, bytes)));
        Ok(App { name, uuid, metadata, parts, companion: None })
    }

    /// The app in a `.pbw` — a zip, a directory a platform — for a watch
    /// that takes `platforms`' binaries, the best first.
    pub fn from_pbw(pbw: &[u8], platforms: &[&str]) -> Result<App, String> {
        let names = crate::zip::names(pbw);
        if names.is_empty() {
            return Err("not a .pbw: it is not a zip, or an empty one".into());
        }
        let has = |name: &str| names.iter().any(|n| n == name);
        let Some(directory) = platforms.iter().map(|p| format!("{p}/")).find(|d| has(&format!("{d}manifest.json"))) else {
            let mut built: Vec<&str> = names.iter().filter_map(|n| n.strip_suffix("/manifest.json")).filter(|d| !d.contains('/')).collect();
            if has("manifest.json") {
                built.push("aplite (the first Pebbles)");
            }
            return Err(format!(
                "this .pbw has no binary for {} — it is built for {}",
                platforms.join(" or "),
                if built.is_empty() { "nothing".to_string() } else { built.join(", ") }
            ));
        };
        let manifest = crate::zip::entry(pbw, &format!("{directory}manifest.json")).ok_or("the .pbw's manifest cannot be read")?;
        let manifest = String::from_utf8_lossy(&manifest);
        let part = |key: &str, default: Option<&str>| -> Option<Vec<u8>> {
            let name = named(&manifest, key).or(default.map(String::from))?;
            crate::zip::entry(pbw, &format!("{directory}{name}"))
        };
        let binary = part("application", Some("pebble-app.bin")).ok_or("the .pbw has no app binary for this watch")?;
        let mut app = App::new(binary, part("resources", None), part("worker", None))?;
        app.companion = crate::zip::entry(pbw, "pebble-js-app.js").map(|script| Companion { script, info: crate::zip::entry(pbw, "appinfo.json").unwrap_or_default() });
        Ok(app)
    }

    pub fn size(&self) -> usize {
        self.parts.iter().map(|(_, bytes)| bytes.len()).sum()
    }
}

/// In a manifest's JSON, the `name` of the object `key` names:
/// `"application": {"name": "pebble-app.bin", …}`.
fn named(manifest: &str, key: &str) -> Option<String> {
    let after = &manifest[manifest.find(&format!("\"{key}\""))? + key.len() + 2..];
    let object = &after[after.find('{')? + 1..];
    let object = &object[..object.find('}')?];
    let value = &object[object.find("\"name\"")? + 6..];
    let value = &value[value.find('"')? + 1..];
    Some(value[..value.find('"')?].to_string())
}

/// Something the phone has been asked to do.
#[derive(Clone, Debug)]
enum Job {
    /// Tell the watch the time: `utc` seconds since 1970 at the instant
    /// `at`, and the zone — minutes east of UTC, and its name.
    Time { utc: u64, at: u64, offset: i16, zone: String },
    Install(App),
    /// Show a notification: who it is from, and what it says.
    Notify { title: String, body: String },
    /// A setting of the watch's, by its key.
    Setting { key: &'static str, value: Vec<u8>, told: String },
    /// A record of one of its databases, put there or, with no value, taken
    /// out: what that is to do, for if it fails, and what is said when it is
    /// done, if anything.
    Record { database: u8, key: Vec<u8>, value: Option<Vec<u8>>, what: String, told: String },
}

/// How far an install has got: what the watch is being waited on for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Waiting {
    /// Its app database, to say it has the app's entry.
    Database { token: u16 },
    /// It, to ask for the app it was told to start.
    Fetch,
    /// A transfer's answer: to its start, a piece of it, its checksum or
    /// its end.
    Transfer { part: usize, sent: usize, cookie: Option<u32>, phase: Phase },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Init,
    Put,
    Commit,
    Install,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Session {
    #[default]
    Closed,
    /// Asked for, last at the instant given.
    Opening(u64),
    Open,
}

#[derive(Clone, Debug, Default)]
enum Hearing {
    #[default]
    Text,
    Escape,
    Frame(Vec<u8>),
    FrameEscape(Vec<u8>),
}

/// Something for an app's JavaScript half, or whoever runs it, to know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// The watch has started an app that has one, or stopped it.
    Started([u8; 16]),
    Stopped([u8; 16]),
    /// The app has sent a message: a dictionary, as Pebble lays one out.
    Message(Vec<u8>),
    /// What became of the message sent to it that was given this number.
    Answered { id: u8, taken: bool },
    /// What the watch heard, in the session of this number, is over: its
    /// Speex frames, each after its length, and whether anyone who can make
    /// out the words is wanted to say them ([`Phone::heard`]).
    Dictated { id: u16, frames: Vec<u8>, wanted: bool },
}

/// How much news is kept for whoever runs the JavaScript halves.
const NEWS_KEPT: usize = 256;

/// The phone: see the module.
#[derive(Clone, Debug, Default)]
pub struct Phone {
    /// It reaches the watch by radio ([`crate::ble`]), not its console: the
    /// session is that link's, and what is for the watch goes to
    /// `stream_out` rather than in frames.
    by_air: bool,
    pub stream_out: VecDeque<u8>,
    hearing: Hearing,
    /// The end of the console's text, to know the shell's prompt by.
    tail: Vec<u8>,
    /// The firmware's shell has shown its prompt: it is up, and listening.
    pub ready: bool,
    /// Bytes for the watch's console, in order.
    out: VecDeque<u8>,
    /// Frames' payloads for channel `P` not yet sent.
    queue: VecDeque<Vec<u8>>,
    /// The frame sent and not acknowledged: its number, its bytes, when it
    /// was last sent and first.
    unacknowledged: Option<(u8, Vec<u8>, u64, u64)>,
    seq: u8,
    /// The last frame of the watch's handled, as a lost acknowledgment
    /// has it sent again.
    heard: Option<u8>,
    session: Session,
    /// The session's stream, as far as it does not yet make a message.
    stream: Vec<u8>,
    jobs: VecDeque<Job>,
    waiting: Option<(Waiting, u64)>,
    app_id: u32,
    /// How many notifications there have been, which number them, and the
    /// time as it was last told: seconds since 1970, and when.
    notified: u16,
    clock: Option<(u64, u64)>,
    /// The zone it is in, once it has been told: minutes east of UTC, and
    /// its name.
    zone: Option<(i16, String)>,
    token: u16,
    /// What has come of what was asked, oldest first, and how many of
    /// those there have ever been.
    pub outcomes: Vec<String>,
    pub outcomes_ever: u64,
    /// The apps installed since power-on, by UUID: the watch may ask for
    /// one again.
    installed: Vec<App>,
    /// Messages the watch sent that the phone has no answer to, by
    /// endpoint: how many.
    pub unanswered: BTreeMap<u16, u32>,
    /// The lines apps have logged, not yet taken (see `take_logged`): only
    /// over the air, as on a console the firmware writes them there itself.
    logged: Vec<String>,
    /// The app the watch says it is running.
    running: Option<[u8; 16]>,
    /// The running app's JavaScript half has been said to have started.
    started: bool,
    /// News for the JavaScript halves, the oldest first, and how much there
    /// has ever been.
    news: VecDeque<News>,
    news_ever: u64,
    /// Messages sent to the app and not answered: their numbers, and when.
    messages: Vec<(u8, u64)>,
    /// The music, the calls and the rest that goes on on it.
    life: life::Life,
    /// Its dictation, and the notifications it can be answered about.
    voice: voice::Voice,
    pub frames_sent: u64,
    pub frames_resent: u64,
}

/// How many outcomes are kept.
const OUTCOMES_KEPT: usize = 16;

impl Phone {
    /// One that reaches the watch by radio.
    pub fn by_air() -> Phone {
        Phone { by_air: true, ..Phone::default() }
    }

    /// A byte of the watch's console. What of it is text — not part of a
    /// frame — is pushed to `text`.
    pub fn hear(&mut self, byte: u8, now: u64, text: &mut Vec<u8>) {
        match std::mem::take(&mut self.hearing) {
            Hearing::Text => {
                if byte == ESC {
                    self.hearing = Hearing::Escape;
                } else {
                    self.said(byte, text);
                }
            }
            Hearing::Escape => match byte {
                b'_' => self.hearing = Hearing::Frame(Vec::new()),
                // The escape was text's: a clear-to-end-of-line, say.
                ESC => {
                    self.said(ESC, text);
                    self.hearing = Hearing::Escape;
                }
                _ => {
                    self.said(ESC, text);
                    self.said(byte, text);
                }
            },
            Hearing::Frame(mut inside) => {
                if byte == ESC {
                    self.hearing = Hearing::FrameEscape(inside);
                } else if inside.len() < FRAME_MOST && (inside.is_empty() || byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=')) {
                    inside.push(byte);
                    self.hearing = Hearing::Frame(inside);
                } else {
                    // Not a frame after all, or a damaged one.
                    self.said(byte, text);
                }
            }
            Hearing::FrameEscape(inside) => match byte {
                b'\\' => {
                    if let Some((channel, seq, payload)) = unframe(&inside) {
                        self.framed(channel, seq, &payload, now);
                    }
                }
                // A frame cut short, and the start of the next.
                b'_' => self.hearing = Hearing::Frame(Vec::new()),
                _ => {}
            },
        }
    }

    fn said(&mut self, byte: u8, text: &mut Vec<u8>) {
        text.push(byte);
        self.tail.push(byte);
        if self.tail.len() > 8 {
            self.tail.remove(0);
        }
        if self.tail.ends_with(b"pbl> ") {
            self.ready = true;
        }
    }

    /// The watch has reset: whatever was under way is over.
    pub fn reset(&mut self) {
        let failed = self.session != Session::Closed && (self.waiting.is_some() || self.unacknowledged.is_some());
        self.hearing = Hearing::Text;
        self.tail.clear();
        self.ready = false;
        self.out.clear();
        self.queue.clear();
        self.unacknowledged = None;
        self.heard = None;
        self.session = Session::Closed;
        self.stream.clear();
        if failed {
            self.fail("the watch reset");
        }
        self.runs(None);
    }

    /// Bytes for the watch's console, if there are any to send now.
    pub fn say(&mut self) -> Vec<u8> {
        self.out.drain(..).collect()
    }

    /// The link has a session with the watch.
    pub fn opened(&mut self, now: u64) {
        self.session = Session::Open;
        self.stream.clear();
        self.stream_out.clear();
        self.introduce();
        self.send(endpoint::APP_LOG, &[1]);
        self.ask_what_runs();
        // A phone sets the time of a watch it meets, if it knows its zone.
        if let (Some((utc, at)), Some((offset, zone))) = (self.clock, self.zone.clone()) {
            if !self.jobs.iter().any(|job| matches!(job, Job::Time { .. })) {
                self.jobs.push_front(Job::Time { utc, at, offset, zone });
            }
        }
        self.work(now);
    }

    /// The link's session is over. What was asked for and not begun waits
    /// for the next.
    pub fn closed(&mut self, why: &str, now: u64) {
        self.stream_out.clear();
        if self.session == Session::Open {
            self.lost(now, why);
        }
    }

    /// Whether a session with the watch is open.
    pub fn connected(&self) -> bool {
        self.session == Session::Open
    }

    /// Whether anything asked for is still to be done.
    pub fn busy(&self) -> bool {
        !self.jobs.is_empty()
    }

    /// Sets the watch's clock: to `utc`, seconds since 1970, as of the
    /// instant `now`; in the zone `offset` minutes east of UTC, called
    /// `zone` — `America/New_York`.
    pub fn set_time(&mut self, utc: u64, offset: i16, zone: &str, now: u64) {
        self.set_clock(utc, now);
        let zone: String = zone.chars().take(63).collect();
        self.zone = Some((offset, zone.clone()));
        self.jobs.push_back(Job::Time { utc, at: now, offset, zone });
        self.work(now);
    }

    /// The app running, if it has a JavaScript half, and that.
    pub fn companion(&self) -> Option<&App> {
        self.installed.iter().find(|app| self.started && Some(app.uuid) == self.running)
    }

    /// The news after the first `since` there ever was, and how much there
    /// has been. Some is missing if it was left too long.
    pub fn news(&self, since: u64) -> (u64, impl Iterator<Item = &News>) {
        let kept = self.news_ever - self.news.len() as u64;
        (self.news_ever, self.news.iter().skip(since.saturating_sub(kept) as usize))
    }

    fn tell(&mut self, news: News) {
        self.news.push_back(news);
        self.news_ever += 1;
        if self.news.len() > NEWS_KEPT {
            self.news.pop_front();
        }
    }

    /// Asks the watch what it is running, which it may have begun before
    /// there was a session to say so in.
    fn ask_what_runs(&mut self) {
        let mut status = vec![0x03];
        status.extend([0; 16]);
        self.send(endpoint::APP_RUN_STATE, &status);
    }

    /// Gives up on the messages `lost` says to, sent and not answered.
    fn unanswered_messages(&mut self, lost: impl Fn(u64) -> bool) {
        for (id, at) in std::mem::take(&mut self.messages) {
            if lost(at) {
                self.tell(News::Answered { id, taken: false });
            } else {
                self.messages.push((id, at));
            }
        }
    }

    /// The watch runs `app` now, or nothing the phone knows of.
    fn runs(&mut self, app: Option<[u8; 16]>) {
        if self.started {
            self.started = false;
            self.messages.clear();
            self.tell(News::Stopped(self.running.unwrap()));
        }
        self.running = app;
        self.start_companion();
    }

    /// Says the running app's JavaScript half has started, if it has one.
    /// The watch can say it runs an app before it is known to be installed.
    fn start_companion(&mut self) {
        let Some(uuid) = self.running.filter(|_| !self.started) else { return };
        if self.installed.iter().any(|app| app.uuid == uuid && app.companion.is_some()) {
            self.started = true;
            self.tell(News::Started(uuid));
        }
    }

    /// Sends the running app a message from its JavaScript half: `words`
    /// are the app's UUID, a number to know the answer by, and a dictionary,
    /// the first and last in hex.
    pub fn message_app(&mut self, words: &str, now: u64) -> Result<(), String> {
        let bytes = |hex: &str| -> Option<Vec<u8>> {
            (hex.len() % 2 == 0 && hex.is_ascii()).then(|| (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok()).collect())?
        };
        let expected = "phone message: expected an app's UUID, a number to 255 and a dictionary, in hex";
        let [uuid, id, dictionary] = words.split_whitespace().collect::<Vec<_>>()[..] else { return Err(expected.into()) };
        let (Some(uuid), Ok(id), Some(dictionary)) = (bytes(uuid), id.parse::<u8>(), bytes(dictionary)) else { return Err(expected.into()) };
        let open = self.by_air || self.session == Session::Open;
        if !self.started || !open || self.running.map(Vec::from) != Some(uuid.clone()) || uuid.len() + dictionary.len() + 2 > usize::from(u16::MAX) {
            self.tell(News::Answered { id, taken: false });
            return Ok(());
        }
        let mut push = vec![0x01, id];
        push.extend(uuid);
        push.extend(dictionary);
        self.send(endpoint::APP_MESSAGE, &push);
        self.messages.push((id, now));
        self.work(now);
        Ok(())
    }

    /// Whether apps have logged anything since it was last taken.
    pub fn has_logged(&self) -> bool {
        !self.logged.is_empty()
    }

    /// Takes the lines apps have logged.
    pub fn take_logged(&mut self) -> Vec<String> {
        std::mem::take(&mut self.logged)
    }

    /// Sets the phone's own clock.
    pub fn set_clock(&mut self, utc: u64, now: u64) {
        self.clock = Some((utc, now));
    }

    /// Installs an app, and has the watch start it.
    pub fn install(&mut self, app: App, now: u64) {
        self.jobs.push_back(Job::Install(app));
        self.work(now);
    }

    /// Passes a notification on, as it does those its own apps show.
    pub fn notify(&mut self, title: &str, body: &str, now: u64) {
        let short = |text: &str, most: usize| text.chars().take(most).collect();
        self.jobs.push_back(Job::Notify { title: short(title, 60), body: short(body, 400) });
        self.work(now);
    }

    /// Has the watch tell the time by 24 hours, or by 12.
    pub fn set_hours(&mut self, by_24: bool, now: u64) {
        let told = format!("set a {}-hour clock", if by_24 { 24 } else { 12 });
        self.jobs.push_back(Job::Setting { key: "clock24h", value: vec![u8::from(by_24)], told });
        self.work(now);
    }

    /// When the phone next has something to do by itself.
    pub fn due(&self) -> Option<u64> {
        let resend = self.unacknowledged.as_ref().map(|&(_, _, last, _)| last + RESEND);
        let open = match self.session {
            Session::Opening(since) => Some(since + RESEND),
            _ => None,
        };
        let answer = self.waiting.as_ref().map(|&(_, since)| since + ANSWER);
        let message = self.messages.first().map(|&(_, at)| at + ANSWER);
        [resend, open, answer, message, self.life_due(), self.voice_due()].into_iter().flatten().min()
    }

    /// Time passing: frames not acknowledged are sent again, a session not
    /// opened is asked for again, and a watch that does not answer is
    /// given up on.
    pub fn tick(&mut self, now: u64) {
        if let Some((seq, bytes, last, first)) = self.unacknowledged.clone() {
            if now >= first + GIVE_UP {
                self.lost(now, "the watch stopped acknowledging");
            } else if now >= last + RESEND {
                self.out.extend(&bytes);
                self.frames_resent += 1;
                self.unacknowledged = Some((seq, bytes, now, first));
            }
        }
        if self.waiting.as_ref().is_some_and(|&(_, since)| now >= since + ANSWER) {
            self.waiting = None;
            self.fail("the watch did not answer; its screen may say why");
        }
        self.unanswered_messages(|at| now >= at + ANSWER);
        self.life_tick(now);
        self.voice_tick(now);
        self.work(now);
    }

    /// The session is gone without being asked to go.
    fn lost(&mut self, now: u64, why: &str) {
        self.unacknowledged = None;
        self.queue.clear();
        self.stream.clear();
        self.session = Session::Closed;
        self.unanswered_messages(|_| true);
        if self.waiting.take().is_some() || !self.by_air && matches!(self.jobs.front(), Some(Job::Install(_))) {
            self.fail(why);
        }
        self.work(now);
    }

    /// The job in hand has failed: it is dropped, and why is kept.
    fn fail(&mut self, why: &str) {
        self.waiting = None;
        match self.jobs.pop_front() {
            Some(Job::Install(app)) => self.outcome(format!("could not install {}: {why}", app.name)),
            Some(Job::Time { .. }) => self.outcome(format!("could not set the time: {why}")),
            Some(Job::Notify { title, .. }) => self.outcome(format!("could not pass on the notification from {title}: {why}")),
            Some(Job::Setting { key, .. }) => self.outcome(format!("could not change the setting {key}: {why}")),
            Some(Job::Record { what, .. }) => self.outcome(format!("could not {what}: {why}")),
            None => {}
        }
    }

    pub(crate) fn outcome(&mut self, what: String) {
        self.outcomes.push(what);
        self.outcomes_ever += 1;
        if self.outcomes.len() > OUTCOMES_KEPT {
            self.outcomes.remove(0);
        }
    }

    /// A frame from the watch.
    fn framed(&mut self, channel: u8, seq: u8, payload: &[u8], now: u64) {
        if channel == CHANNEL_ACK {
            if self.unacknowledged.as_ref().is_some_and(|&(waiting, ..)| payload.first() == Some(&waiting)) {
                self.unacknowledged = None;
                self.work(now);
            }
            return;
        }
        if seq != 0 {
            self.out.extend(frame(CHANNEL_ACK, 0, &[seq]));
            if self.heard == Some(seq) {
                return;
            }
            self.heard = Some(seq);
        }
        if channel != CHANNEL_PROTOCOL {
            return;
        }
        match payload.split_first() {
            Some((&OP_OPEN, _)) => {
                if matches!(self.session, Session::Opening(_)) {
                    self.session = Session::Open;
                    self.stream.clear();
                    self.introduce();
                    self.ask_what_runs();
                }
            }
            Some((&OP_CLOSE, _)) => {
                if self.session == Session::Open {
                    self.lost(now, "the watch ended the session");
                }
            }
            Some((&OP_DATA, data)) => return self.take(data, now),
            _ => {}
        }
        self.work(now);
    }

    /// More of the session's stream, from the watch.
    pub fn take(&mut self, data: &[u8], now: u64) {
        self.stream.extend(data);
        while self.stream.len() >= 4 {
            let length = usize::from(u16::from_be_bytes([self.stream[0], self.stream[1]]));
            if self.stream.len() < 4 + length {
                break;
            }
            let endpoint = u16::from_be_bytes([self.stream[2], self.stream[3]]);
            let body: Vec<u8> = self.stream.drain(..4 + length).skip(4).collect();
            self.received(endpoint, &body, now);
        }
        self.work(now);
    }

    /// A message for the watch, in as many frames as it takes.
    fn send(&mut self, endpoint: u16, payload: &[u8]) {
        if self.by_air {
            return self.stream_out.extend(message(endpoint, payload));
        }
        for chunk in message(endpoint, payload).chunks(FRAME_MTU - 1) {
            let mut data = vec![OP_DATA];
            data.extend(chunk);
            self.queue.push_back(data);
        }
    }

    /// Says what the phone is: an Android phone's app, with every
    /// capability the protocol has. The firmware asks once a session, and
    /// is told without being asked, as the session outlives the question.
    fn introduce(&mut self) {
        let mut version = vec![0x01];
        version.extend(u32::MAX.to_be_bytes()); // the protocol's version, unused
        version.extend(0x8000_0000u32.to_be_bytes()); // the session's capabilities, unused
        version.extend(2u32.to_be_bytes()); // the platform: Android
        version.extend([2, 3, 0, 0]); // this response's version, and the app's
        version.extend(u64::MAX.to_be_bytes()); // what the protocol can do: all of it
        self.send(endpoint::PHONE_VERSION, &version);
    }

    /// A message from the watch.
    fn received(&mut self, endpoint: u16, body: &[u8], now: u64) {
        match (endpoint, body) {
            (endpoint::PHONE_VERSION, [0x00, ..]) => self.introduce(),
            (endpoint::PING, [0x00, cookie @ ..]) if cookie.len() >= 4 => {
                let mut pong = vec![0x01];
                pong.extend(&cookie[..4]);
                self.send(endpoint::PING, &pong);
            }
            (endpoint::BLOB_DB, [low, high, status]) => {
                let token = u16::from_le_bytes([*low, *high]);
                if matches!(self.waiting, Some((Waiting::Database { token: waited }, _)) if waited == token) {
                    self.waiting = None;
                    if *status != 1 {
                        return self.fail(&format!("the watch's database refused it ({status})"));
                    }
                    if let Some(Job::Record { database, key, value, told, .. }) = self.jobs.front().cloned() {
                        self.jobs.pop_front();
                        if database == DATABASE_APPS && value.is_none() {
                            self.installed.retain(|app| app.uuid[..] != key[..]);
                        }
                        if !told.is_empty() {
                            self.outcome(told);
                        }
                        return;
                    }
                    let done = match self.jobs.front() {
                        Some(Job::Notify { title, .. }) => format!("passed on the notification from {title}"),
                        Some(Job::Setting { told, .. }) => told.clone(),
                        _ => String::new(),
                    };
                    if !done.is_empty() {
                        self.jobs.pop_front();
                        return self.outcome(done);
                    }
                    let Some(Job::Install(app)) = self.jobs.front() else { return };
                    // The app, started: which has the watch ask for it.
                    let mut start = vec![0x01];
                    start.extend(app.uuid);
                    self.send(endpoint::APP_RUN_STATE, &start);
                    self.waiting = Some((Waiting::Fetch, now));
                }
            }
            (endpoint::APP_FETCH, [0x01, rest @ ..]) if rest.len() >= 20 => {
                let uuid: [u8; 16] = rest[..16].try_into().unwrap();
                let app_id = u32::from_le_bytes(rest[16..20].try_into().unwrap());
                let asked_for = matches!(self.jobs.front(), Some(Job::Install(app)) if app.uuid == uuid);
                if asked_for && matches!(self.waiting, Some((Waiting::Fetch, _))) {
                    self.send(endpoint::APP_FETCH, &[0x01, 0x01]);
                    self.app_id = app_id;
                    self.transfer(0, now);
                } else if let Some(app) = self.installed.iter().find(|app| app.uuid == uuid).cloned().filter(|_| self.jobs.is_empty()) {
                    // An app sent before, which the watch has since made
                    // room without: sent again.
                    self.send(endpoint::APP_FETCH, &[0x01, 0x01]);
                    self.app_id = app_id;
                    self.jobs.push_back(Job::Install(app));
                    self.transfer(0, now);
                } else {
                    // Busy, or no such app here.
                    self.send(endpoint::APP_FETCH, &[0x01, if self.jobs.is_empty() { 0x03 } else { 0x02 }]);
                }
            }
            (endpoint::PUT_BYTES, [result, cookie @ ..]) if cookie.len() >= 4 => {
                let Some((Waiting::Transfer { part, sent, cookie: ours, phase }, _)) = self.waiting.clone() else { return };
                self.waiting = None;
                if *result != 1 {
                    return self.fail("the watch refused the transfer");
                }
                let cookie = ours.unwrap_or(u32::from_be_bytes(cookie[..4].try_into().unwrap()));
                self.transferred(part, sent, cookie, phase, now);
            }
            (endpoint::APP_RUN_STATE, [0x01, uuid @ ..]) if uuid.len() >= 16 => {
                let uuid: [u8; 16] = uuid[..16].try_into().unwrap();
                self.runs(Some(uuid));
            }
            (endpoint::APP_RUN_STATE, [0x02, uuid @ ..]) if uuid.len() >= 16 => {
                if self.running.is_some_and(|running| running == uuid[..16]) {
                    self.runs(None);
                }
            }
            // A message from an app is for its JavaScript half; one with
            // none here to take it is refused, as a phone refuses it.
            (endpoint::APP_MESSAGE, [0x01, id, rest @ ..]) if rest.len() >= 16 => {
                let ours = self.started && self.running.is_some_and(|running| running == rest[..16]);
                self.send(endpoint::APP_MESSAGE, &[if ours { 0xFF } else { 0x7F }, *id]);
                if ours {
                    self.tell(News::Message(rest[16..].to_vec()));
                }
            }
            (endpoint::APP_MESSAGE, [answer @ (0xFF | 0x7F), id, ..]) => {
                if let Some(at) = self.messages.iter().position(|(sent, _)| sent == id) {
                    self.messages.remove(at);
                    self.tell(News::Answered { id: *id, taken: *answer == 0xFF });
                }
            }
            (endpoint::MUSIC, [command, ..]) => self.music_asked(*command, now),
            (endpoint::PHONE, [command, ..]) => self.call_asked(*command),
            (endpoint::VOICE, _) => self.voice_asked(body),
            (endpoint::AUDIO, _) => self.audio(body, now),
            (endpoint::TIMELINE_ACTION, _) => self.action_asked(body),
            // What the watch says of an app's state, and of the time, wants
            // no answer.
            (endpoint::APP_RUN_STATE | endpoint::TIME, _) => {}
            // What the watch has changed itself, a record at a time, and
            // that there are no more: taken.
            (endpoint::BLOB_DB_BACK, [command @ (0x08 | 0x09 | 0x0A), low, high, ..]) => self.send(endpoint::BLOB_DB_BACK, &[command | 0x80, *low, *high, 1]),
            (endpoint::BLOB_DB_BACK, _) => {}
            // The app's UUID; when, how bad, how long the text is, the line,
            // and the file, its name ended by a zero if it is short.
            (endpoint::APP_LOG, body) if body.len() >= 40 => {
                let text = |bytes: &[u8]| String::from_utf8_lossy(bytes.split(|&b| b == 0).next().unwrap_or(&[])).trim_end().to_string();
                let level = match body[20] {
                    1 => "error",
                    50 => "warning",
                    100 => "info",
                    _ => "debug",
                };
                let line = u16::from_be_bytes([body[22], body[23]]);
                if self.logged.len() < LOGGED_KEPT {
                    self.logged.push(format!("app {level} {}:{line}> {}", text(&body[24..40]), text(&body[40..])));
                }
            }
            _ => *self.unanswered.entry(endpoint).or_default() += 1,
        }
    }

    /// Starts sending part `part` of the app being installed.
    fn transfer(&mut self, part: usize, now: u64) {
        let Some(Job::Install(app)) = self.jobs.front() else { return };
        let (kind, bytes) = &app.parts[part];
        // With the top bit, the transfer is for an app the watch numbered.
        let mut init = vec![0x01];
        init.extend((bytes.len() as u32).to_be_bytes());
        init.push(kind | 0x80);
        init.extend(self.app_id.to_be_bytes());
        self.send(endpoint::PUT_BYTES, &init);
        self.waiting = Some((Waiting::Transfer { part, sent: 0, cookie: None, phase: Phase::Init }, now));
    }

    /// The watch has taken a step of a transfer: the next.
    fn transferred(&mut self, part: usize, sent: usize, cookie: u32, phase: Phase, now: u64) {
        let Some(Job::Install(app)) = self.jobs.front().cloned() else { return };
        let bytes = &app.parts[part].1;
        let waiting = |sent, phase| Some((Waiting::Transfer { part, sent, cookie: Some(cookie), phase }, now));
        match phase {
            Phase::Init | Phase::Put if sent < bytes.len() => {
                let piece = &bytes[sent..(sent + PIECE).min(bytes.len())];
                let mut put = vec![0x02];
                put.extend(cookie.to_be_bytes());
                put.extend((piece.len() as u32).to_be_bytes());
                put.extend(piece);
                self.send(endpoint::PUT_BYTES, &put);
                self.waiting = waiting(sent + piece.len(), Phase::Put);
            }
            Phase::Init | Phase::Put => {
                let mut commit = vec![0x03];
                commit.extend(cookie.to_be_bytes());
                commit.extend(stm32_crc(bytes).to_be_bytes());
                self.send(endpoint::PUT_BYTES, &commit);
                self.waiting = waiting(sent, Phase::Commit);
            }
            Phase::Commit => {
                let mut install = vec![0x05];
                install.extend(cookie.to_be_bytes());
                self.send(endpoint::PUT_BYTES, &install);
                self.waiting = waiting(sent, Phase::Install);
            }
            Phase::Install if part + 1 < app.parts.len() => self.transfer(part + 1, now),
            Phase::Install => {
                self.jobs.pop_front();
                self.outcome(format!("installed {}: {} bytes, in {} part{}", app.name, app.size(), app.parts.len(), if app.parts.len() == 1 { "" } else { "s" }));
                // The watch can say it runs an app before it says it has the
                // last of it: a new JavaScript half for one begins then.
                let another = self.installed.iter().any(|known| known.uuid == app.uuid && known.companion != app.companion);
                let restart = another && self.running == Some(app.uuid);
                self.installed.retain(|known| known.uuid != app.uuid);
                self.installed.push(app);
                if restart {
                    self.runs(self.running);
                }
                self.start_companion();
            }
        }
    }

    /// Does what can be done now: opens the session if there is something
    /// to do in it, starts the next job, and sends the next frame.
    fn work(&mut self, now: u64) {
        if self.ready && !self.by_air && !self.jobs.is_empty() {
            match self.session {
                Session::Closed => self.open(now),
                Session::Opening(since) if now >= since + RESEND => self.open(now),
                _ => {}
            }
        }
        if self.session == Session::Open && self.waiting.is_none() {
            match self.jobs.front().cloned() {
                Some(Job::Time { utc, at, offset, zone }) => {
                    let seconds = utc + now.saturating_sub(at) / PS;
                    let mut set = vec![0x03];
                    set.extend((seconds as u32).to_be_bytes());
                    set.extend(offset.to_be_bytes());
                    set.push(zone.len() as u8);
                    set.extend(zone.as_bytes());
                    self.send(endpoint::TIME, &set);
                    self.jobs.pop_front();
                    let (sign, minutes) = (if offset < 0 { '-' } else { '+' }, offset.unsigned_abs());
                    self.outcome(format!("set the time, in {zone} (UTC{sign}{}:{:02})", minutes / 60, minutes % 60));
                }
                // Not under way yet: its entry in the app database first.
                Some(Job::Install(app)) => self.insert(DATABASE_APPS, &app.uuid, &app.metadata, now),
                Some(Job::Notify { title, body }) => {
                    self.notified += 1;
                    let mut id = *b"zaqaru's note \0\0";
                    id[14..].copy_from_slice(&self.notified.to_be_bytes());
                    self.voice.notes.push((id, title.clone()));
                    let seconds = self.clock.map_or(0, |(utc, at)| utc + now.saturating_sub(at) / PS);
                    self.insert(DATABASE_NOTIFICATIONS, &id, &notification(&id, seconds as u32, &title, &body), now);
                }
                Some(Job::Record { database, key, value: Some(value), .. }) => self.insert(database, &key, &value, now),
                Some(Job::Record { database, key, value: None, .. }) => self.delete(database, &key, now),
                Some(Job::Setting { key, value, .. }) => self.insert(DATABASE_SETTINGS, key.as_bytes(), &value, now),
                _ => {}
            }
        }
        if self.session == Session::Open && self.unacknowledged.is_none() {
            if let Some(payload) = self.queue.pop_front() {
                self.seq = self.seq % 255 + 1;
                let bytes = frame(CHANNEL_PROTOCOL, self.seq, &payload);
                self.out.extend(&bytes);
                self.frames_sent += 1;
                self.unacknowledged = Some((self.seq, bytes, now, now));
            }
        }
    }

    /// Puts something in one of the watch's databases.
    fn insert(&mut self, database: u8, key: &[u8], value: &[u8], now: u64) {
        self.token = self.token.wrapping_add(1).max(1);
        let mut insert = vec![0x01];
        insert.extend(self.token.to_le_bytes());
        insert.extend([database, key.len() as u8]);
        insert.extend(key);
        insert.extend((value.len() as u16).to_le_bytes());
        insert.extend(value);
        self.send(endpoint::BLOB_DB, &insert);
        self.waiting = Some((Waiting::Database { token: self.token }, now));
    }

    /// Takes something out of one.
    fn delete(&mut self, database: u8, key: &[u8], now: u64) {
        self.token = self.token.wrapping_add(1).max(1);
        let mut delete = vec![0x04];
        delete.extend(self.token.to_le_bytes());
        delete.extend([database, key.len() as u8]);
        delete.extend(key);
        self.send(endpoint::BLOB_DB, &delete);
        self.waiting = Some((Waiting::Database { token: self.token }, now));
    }

    fn open(&mut self, now: u64) {
        // Number zero: one that does no harm if it is taken twice.
        self.out.extend(frame(CHANNEL_PROTOCOL, 0, &[OP_OPEN]));
        self.session = Session::Opening(now);
        self.seq = 0;
        self.heard = None;
    }

    /// What the phone is doing, a line each: the session, what is under
    /// way, and what came of what was asked, numbered as `outcomes_ever`
    /// counts them.
    pub fn status(&self) -> String {
        let mut out = String::from("phone: ");
        out += match self.session {
            Session::Open => "a session with the watch is open",
            Session::Opening(_) => "asking the watch for a session",
            Session::Closed if !self.ready => "waiting for the watch to come up",
            Session::Closed => "no session with the watch",
        };
        if self.frames_sent > 0 {
            out += &format!("; {} frames sent, {} again", self.frames_sent, self.frames_resent);
        }
        out.push('\n');
        out + &self.status_of_work()
    }

    /// What is under way, and what came of what was asked.
    pub fn status_of_work(&self) -> String {
        let mut out = String::new();
        if let Some(Job::Install(app)) = self.jobs.front() {
            let progress = match &self.waiting {
                Some((Waiting::Transfer { part, sent, .. }, _)) => {
                    let before: usize = app.parts[..*part].iter().map(|(_, bytes)| bytes.len()).sum();
                    format!("{} of {} bytes", before + sent, app.size())
                }
                _ => "starting".to_string(),
            };
            out += &format!("phone: installing {}, {progress}\n", app.name);
        }
        if !self.installed.is_empty() {
            let names: Vec<&str> = self.installed.iter().map(|app| app.name.as_str()).collect();
            out += &format!("phone: has installed {}\n", names.join(", "));
        }
        for (&endpoint, count) in &self.unanswered {
            out += &format!("phone: the watch sent {count} message{} to endpoint 0x{endpoint:04x}, which went unanswered\n", if *count == 1 { "" } else { "s" });
        }
        let first = self.outcomes_ever - self.outcomes.len() as u64;
        for (n, outcome) in self.outcomes.iter().enumerate() {
            out += &format!("phone #{} {outcome}\n", first + 1 + n as u64);
        }
        out
    }
}

/// The watch's databases, of those the phone writes.
const DATABASE_APPS: u8 = 2;
const DATABASE_NOTIFICATIONS: u8 = 4;
const DATABASE_SETTINGS: u8 = 12;

/// A notification, as the watch keeps one: an item of its timeline, whose
/// attributes are its title and its body, and which can be replied to.
fn notification(id: &[u8; 16], seconds: u32, title: &str, body: &str) -> Vec<u8> {
    let attributes: Vec<(u8, &str)> = [(1, title), (3, body)].into_iter().filter(|(_, text)| !text.is_empty()).collect();
    let (actions, acts) = voice::actions();
    let mut payload: Vec<u8> = attributes
        .iter()
        .flat_map(|(id, text)| [&[*id][..], &(text.len() as u16).to_le_bytes(), text.as_bytes()].concat())
        .collect();
    payload.extend(acts);
    let mut out = id.to_vec();
    out.extend([0; 16]); // no parent
    out.extend(seconds.to_le_bytes());
    out.extend([0, 0]); // it does not last
    out.extend([1, 0, 0, 4]); // a notification, no flags, nothing done with it yet, laid out as one
    out.extend((payload.len() as u16).to_le_bytes());
    out.extend([attributes.len() as u8, actions]);
    out.extend(payload);
    out
}

/// How much of a part a transfer's message carries.
const PIECE: usize = 2000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksums_are_zlibs_and_an_stm32s() {
        assert_eq!(crc32(0, b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(crc32(0, b"1234"), b"56789"), 0xCBF4_3926);
        // A whole word, and one short of it.
        assert_eq!(stm32_crc(&[0x78, 0x56, 0x34, 0x12]), 0xDF8A_8A2B);
        assert_eq!(stm32_crc(&[]), u32::MAX);
        assert_ne!(stm32_crc(&[1, 2, 3]), stm32_crc(&[3, 2, 1]));
    }

    #[test]
    fn a_frame_is_base64_between_escapes_and_comes_apart_again() {
        for payload in [&b""[..], b"\x02", b"ab", b"abc", &[0xFF; FRAME_MTU]] {
            let bytes = frame(b'P', 7, payload);
            assert_eq!(bytes[..3], [ESC, b'_', b'P']);
            assert_eq!(bytes[bytes.len() - 2..], [ESC, b'\\']);
            assert!(bytes.len() - 4 <= FRAME_MOST);
            assert_eq!(unframe(&bytes[2..bytes.len() - 2]), Some((b'P', 7, payload.to_vec())));
        }
        // The firmware's own acknowledgment of frame 1, as it sends it.
        assert_eq!(frame(b'A', 0, &[1]), b"\x1b_AAAFzDh75\x1b\\");
        let mut damaged = frame(b'P', 1, b"hello");
        damaged[6] ^= 1;
        assert_eq!(unframe(&damaged[2..damaged.len() - 2]), None);
    }

    /// The watch's end, as far as a phone can tell: it acknowledges, opens
    /// a session, and answers an install's messages.
    #[derive(Default)]
    struct Watch {
        seq: u8,
        stream: Vec<u8>,
        messages: Vec<(u16, Vec<u8>)>,
        put: Vec<u8>,
        deaf: bool,
    }

    impl Watch {
        /// Takes what the phone said — whole frames — and answers into it.
        fn turn(&mut self, phone: &mut Phone, now: u64) {
            let said = phone.say();
            let mut replies = Vec::new();
            for inside in said.split(|&byte| byte == ESC).filter_map(|piece| piece.strip_prefix(b"_")) {
                let (channel, seq, payload) = unframe(inside).expect("a whole frame");
                if !self.deaf {
                    self.frame(channel, seq, &payload, &mut replies);
                }
            }
            let mut text = Vec::new();
            for byte in replies {
                phone.hear(byte, now, &mut text);
            }
            assert_eq!(text, b"", "frames are not text");
        }

        fn frame(&mut self, channel: u8, seq: u8, payload: &[u8], replies: &mut Vec<u8>) {
            if channel != b'P' {
                return;
            }
            if seq != 0 {
                replies.extend(frame(b'A', 0, &[seq]));
            }
            match payload[0] {
                OP_OPEN => replies.extend(frame(b'P', 0, &[OP_OPEN])),
                OP_DATA => {
                    self.stream.extend(&payload[1..]);
                    while self.stream.len() >= 4 {
                        let length = usize::from(u16::from_be_bytes([self.stream[0], self.stream[1]]));
                        if self.stream.len() < 4 + length {
                            break;
                        }
                        let endpoint = u16::from_be_bytes([self.stream[2], self.stream[3]]);
                        let body: Vec<u8> = self.stream.drain(..4 + length).skip(4).collect();
                        if let Some(answer) = self.answer(endpoint, &body) {
                            self.seq += 1;
                            let mut data = vec![OP_DATA];
                            data.extend(answer);
                            replies.extend(frame(b'P', self.seq, &data));
                        }
                        self.messages.push((endpoint, body));
                    }
                }
                _ => {}
            }
        }

        fn answer(&mut self, endpoint: u16, body: &[u8]) -> Option<Vec<u8>> {
            match (endpoint, body[0]) {
                (endpoint::BLOB_DB, 0x01) => Some(message(endpoint::BLOB_DB, &[body[1], body[2], 1])),
                (endpoint::APP_RUN_STATE, 0x01) => {
                    let mut fetch = vec![0x01];
                    fetch.extend(&body[1..17]);
                    fetch.extend(9u32.to_le_bytes());
                    Some(message(endpoint::APP_FETCH, &fetch))
                }
                (endpoint::PUT_BYTES, command) => {
                    if command == 0x02 {
                        self.put.extend(&body[9..]);
                    }
                    Some(message(endpoint::PUT_BYTES, &[1, 0, 0, 0x12, 0x34]))
                }
                _ => None,
            }
        }
    }

    fn an_app() -> App {
        let mut binary = vec![0u8; 5000];
        binary[..8].copy_from_slice(b"PBLAPP\0\0");
        binary[10..14].copy_from_slice(&[5, 86, 1, 2]);
        binary[24..31].copy_from_slice(b"Fixture");
        binary[88..92].copy_from_slice(&3u32.to_le_bytes());
        binary[96..100].copy_from_slice(&0x41u32.to_le_bytes());
        binary[104..120].copy_from_slice(&[0xAB; 16]);
        for (i, byte) in binary.iter_mut().enumerate().skip(120) {
            *byte = i as u8;
        }
        App::new(binary, Some(vec![7; 300]), None).unwrap()
    }

    #[test]
    fn an_app_and_its_javascript_half_pass_messages_while_it_runs() {
        let news = |phone: &Phone, since| phone.news(since).1.cloned().collect::<Vec<_>>();
        let sent = |phone: &mut Phone| phone.stream_out.drain(..).collect::<Vec<u8>>();
        let mut app = an_app();
        app.companion = Some(Companion { script: b"one".to_vec(), info: b"{}".to_vec() });
        let mut phone = Phone::by_air();
        phone.opened(0);
        let push = [&[0x01, 9][..], &[0xAB; 16], b"\0"].concat();
        let run = [&[0x01][..], &[0xAB; 16]].concat();
        let stop = [&[0x02][..], &[0xAB; 16]].concat();
        let line = format!("{} 7 0102", "ab".repeat(16));
        // Said to run before it is known: it starts once it is.
        phone.received(endpoint::APP_RUN_STATE, &run, 0);
        assert_eq!((news(&phone, 0), phone.companion()), (vec![], None));
        sent(&mut phone);
        phone.received(endpoint::APP_MESSAGE, &push, 0);
        assert_eq!(sent(&mut phone), message(endpoint::APP_MESSAGE, &[0x7F, 9]));
        phone.installed.push(app.clone());
        phone.start_companion();
        assert_eq!(phone.companion(), Some(&app));
        phone.received(endpoint::APP_MESSAGE, &push, 0);
        assert_eq!(sent(&mut phone), message(endpoint::APP_MESSAGE, &[0xFF, 9]));
        assert_eq!(news(&phone, 0), [News::Started([0xAB; 16]), News::Message(vec![0])]);
        // The other way: taken, refused, and not answered.
        for (at, answer) in [(2, Some(0xFF)), (3, Some(0x7F)), (4, None)] {
            phone.message_app(&line, 5).unwrap();
            assert_eq!(sent(&mut phone), message(endpoint::APP_MESSAGE, &[&[0x01, 7][..], &[0xAB; 16], &[1, 2]].concat()));
            match answer {
                Some(answer) => phone.received(endpoint::APP_MESSAGE, &[answer, 7], 6),
                None => {
                    assert_eq!(phone.due(), Some(5 + ANSWER));
                    phone.tick(5 + ANSWER);
                }
            }
            assert_eq!(news(&phone, at), [News::Answered { id: 7, taken: answer == Some(0xFF) }]);
        }
        // Stopped, it takes no more.
        phone.received(endpoint::APP_RUN_STATE, &stop, 6);
        phone.message_app(&line, 6).unwrap();
        assert_eq!(sent(&mut phone), b"");
        assert_eq!(news(&phone, 5), [News::Stopped([0xAB; 16]), News::Answered { id: 7, taken: false }]);
        assert!(phone.message_app("ab 7 01é", 6).is_err());
    }

    #[test]
    fn what_an_app_logs_is_a_line_with_where_it_was_said() {
        let mut phone = Phone::default();
        let mut body = vec![0xAB; 16];
        body.extend(1_700_000_000u32.to_be_bytes());
        body.extend([50, 5]);
        body.extend(79u16.to_be_bytes());
        body.extend(b"main.c\0\0\0\0\0\0\0\0\0\0");
        body.extend(b"hello");
        phone.received(endpoint::APP_LOG, &body, 0);
        assert!(phone.has_logged());
        assert_eq!(phone.take_logged(), ["app warning main.c:79> hello"]);
        assert!(!phone.has_logged());
        // One cut short of its text is not a line.
        phone.received(endpoint::APP_LOG, &body[..39], 0);
        assert!(!phone.has_logged());
    }

    #[test]
    fn an_app_s_entry_in_the_database_is_read_out_of_its_binary_s_header() {
        let app = an_app();
        assert_eq!((app.name.as_str(), app.uuid, app.metadata.len()), ("Fixture", [0xAB; 16], 126));
        assert_eq!(app.metadata[16..30], [0x41, 0, 0, 0, 3, 0, 0, 0, 1, 2, 5, 86, 0, 0]);
        assert_eq!(&app.metadata[30..38], b"Fixture\0");
        assert_eq!(app.parts.iter().map(|(kind, bytes)| (*kind, bytes.len())).collect::<Vec<_>>(), [(PART_BINARY, 5000), (PART_RESOURCES, 300)]);
        assert!(App::new(vec![0; 200], None, None).is_err());
        assert_eq!(named(r#"{"application": {"size": 1, "name": "pebble-app.bin"}, "resources": {"name": "r.pbpack"}}"#, "resources").as_deref(), Some("r.pbpack"));
        assert_eq!(named(r#"{"application": {"name": "a"}}"#, "worker"), None);
    }

    #[test]
    fn the_phone_waits_for_the_prompt_then_opens_a_session_sets_the_time_and_installs() {
        let (mut phone, mut watch) = (Phone::default(), Watch::default());
        phone.set_time(1_800_000_000, -300, "America/New_York", 0);
        assert_eq!(phone.say(), b"", "nothing, until the watch is up");
        // The console's text passes through, less the frames in it.
        let mut text = Vec::new();
        let mut console = b"I log line\r\n\x1b[Kpbl> ".to_vec();
        console.extend(frame(b'Q', 0, b"not ours"));
        console.extend(b"more");
        for byte in console {
            phone.hear(byte, 0, &mut text);
        }
        assert_eq!(text, b"I log line\r\n\x1b[Kpbl> more");
        phone.tick(PS);
        phone.install(an_app(), PS);
        for step in 0..200 {
            watch.turn(&mut phone, PS + step);
            phone.tick(PS + step);
        }
        assert!(phone.connected() && !phone.busy(), "{}", phone.status());
        assert_eq!(phone.outcomes, ["set the time, in America/New_York (UTC-5:00)", "installed Fixture: 5300 bytes, in 2 parts"]);
        // What the watch was sent: who the phone is, what it asks the watch
        // of the app running, the time, the app's
        // entry, its start, then each part begun, sent, checked and ended.
        let endpoints: Vec<u16> = watch.messages.iter().map(|(endpoint, _)| *endpoint).collect();
        use endpoint::*;
        assert_eq!(
            endpoints,
            [PHONE_VERSION, APP_RUN_STATE, TIME, BLOB_DB, APP_RUN_STATE, APP_FETCH, PUT_BYTES, PUT_BYTES, PUT_BYTES, PUT_BYTES, PUT_BYTES, PUT_BYTES, PUT_BYTES, PUT_BYTES, PUT_BYTES, PUT_BYTES]
        );
        let time = &watch.messages[2].1;
        assert_eq!(time[..7], [0x03, 0x6B, 0x49, 0xD2, 0x01, 0xFE, 0xD4], "a second on, and five hours west");
        assert_eq!(&time[7..], b"\x10America/New_York");
        let init = &watch.messages[6].1;
        assert_eq!(init[..], [0x01, 0, 0, 0x13, 0x88, 0x85, 0, 0, 0, 9], "5000 bytes of binary, for the app the watch numbered 9");
        let commit = &watch.messages[10].1;
        assert_eq!(commit[..5], [0x03, 0, 0, 0x12, 0x34]);
        assert_eq!(commit[5..], stm32_crc(&an_app().parts[0].1).to_be_bytes());
        assert_eq!(watch.put.len(), 5300);
        assert_eq!(watch.put[..5000], an_app().parts[0].1[..]);
        assert!(phone.status().contains("phone #2 installed Fixture"), "{}", phone.status());
    }

    #[test]
    fn a_frame_not_acknowledged_is_sent_again_and_a_silent_watch_given_up_on() {
        let (mut phone, mut watch) = (Phone::default(), Watch::default());
        let mut text = Vec::new();
        for &byte in b"pbl> " {
            phone.hear(byte, 0, &mut text);
        }
        phone.install(an_app(), 0);
        watch.turn(&mut phone, 0);
        assert!(phone.connected());
        watch.deaf = true;
        watch.turn(&mut phone, 0);
        let sent = phone.frames_sent;
        phone.tick(PS / 2);
        assert_eq!(phone.say(), b"", "not yet");
        phone.tick(PS);
        assert_eq!(phone.frames_resent, 1);
        assert!(!phone.say().is_empty());
        for second in 2..=21 {
            phone.tick(second * PS);
        }
        assert_eq!(phone.frames_sent, sent);
        assert!(!phone.connected() && !phone.busy());
        assert_eq!(phone.outcomes, ["could not install Fixture: the watch stopped acknowledging"]);
    }
}
