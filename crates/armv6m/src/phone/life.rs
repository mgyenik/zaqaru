//! What goes on on the phone that its watch hears of: music, calls, the
//! weather, the calendar, and which apps it keeps.
//!
//! Each is asked for in a line ([`Phone::live`]) and told the watch as the
//! phone's app tells one, in the layouts Pebble OS reads (`services/music`,
//! `services/phone_pp`, `services/blob_db`). What the wearer does about it on
//! the watch — pauses the music, declines the call — comes back and is done
//! here, and said among the phone's outcomes.

use super::{endpoint, Job, Phone, DATABASE_APPS, PS};

const DATABASE_PINS: u8 = 1;
const DATABASE_REMINDERS: u8 = 3;
const DATABASE_WEATHER: u8 = 5;
const DATABASE_APP_SETTINGS: u8 = 9;

/// Whose pins a calendar's are (`UUID_CALENDAR_DATA_SOURCE`).
const CALENDAR: [u8; 16] = [0x6c, 0x6c, 0x6f, 0xc2, 0x19, 0x12, 0x4d, 0x25, 0x83, 0x96, 0x35, 0x47, 0xd1, 0xdf, 0xac, 0x5b];
/// The system's own picture of a calendar's page, tiny.
const ICON_CALENDAR: u32 = 0x8000_0000 | 21;
/// How long before an event its reminder comes, in minutes, if there is time.
const REMINDER: u64 = 10;

/// The kinds of weather, by the names they are asked for with, and the
/// phrase a forecast has for each.
const WEATHER: [(&str, u8, &str); 9] = [
    ("sun", 7, "Sunny"),
    ("partly", 0, "Partly Cloudy"),
    ("cloudy", 1, "Cloudy"),
    ("rain", 3, "Light Rain"),
    ("downpour", 4, "Heavy Rain"),
    ("snow", 2, "Light Snow"),
    ("blizzard", 5, "Heavy Snow"),
    ("sleet", 8, "Rain and Snow"),
    ("other", 6, "Mixed"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Track {
    artist: String,
    album: String,
    title: String,
    ms: u32,
}

/// The phone's music player.
#[derive(Clone, Debug)]
struct Music {
    tracks: Vec<Track>,
    at: usize,
    playing: bool,
    /// How far into the track it was, in milliseconds, and when.
    position: (u32, u64),
    volume: u8,
}

impl Music {
    /// What it plays if it is not told: nobody's music.
    fn new(now: u64) -> Music {
        let track = |title: &str, ms| Track { artist: "The Kettles".into(), album: "On the Boil".into(), title: title.into(), ms };
        Music { tracks: vec![track("First Whistle", 184_000), track("Steam", 201_000), track("Two Sugars", 167_000)], at: 0, playing: true, position: (0, now), volume: 60 }
    }

    fn track(&self) -> &Track {
        &self.tracks[self.at]
    }

    fn position(&self, now: u64) -> u32 {
        let (ms, at) = self.position;
        let run = if self.playing { (now.saturating_sub(at) / (PS / 1000)) as u32 } else { 0 };
        ms.saturating_add(run).min(self.track().ms)
    }

    fn play(&mut self, playing: bool, now: u64) {
        self.position = (self.position(now), now);
        self.playing = playing;
    }

    /// Goes `by` tracks on, or back, round and round.
    fn skip(&mut self, by: isize, now: u64) {
        self.at = (self.at as isize + by).rem_euclid(self.tracks.len() as isize) as usize;
        self.position = (0, now);
    }

    /// When the track ends.
    fn ends(&self) -> Option<u64> {
        self.playing.then(|| self.position.1 + u64::from(self.track().ms - self.position.0) * (PS / 1000))
    }

    fn said(&self) -> String {
        let track = self.track();
        format!("music: {} {} - {}, at {}%", if self.playing { "playing" } else { "paused at" }, track.artist, track.title, self.volume)
    }
}

#[derive(Clone, Debug)]
struct Call {
    cookie: u32,
    from: String,
    answered: bool,
}

/// What goes on on the phone: see the module.
#[derive(Clone, Debug, Default)]
pub(super) struct Life {
    music: Option<Music>,
    call: Option<Call>,
    calls: u32,
    /// The places the watch has the weather of, the first shown first.
    places: Vec<[u8; 16]>,
    events: u16,
}

/// A text as the watch's messages have a short one: its length, and it, cut
/// between characters.
fn short(text: &str, most: usize) -> Vec<u8> {
    let end = (0..=most.min(text.len())).rev().find(|&end| text.is_char_boundary(end)).unwrap_or(0);
    [&[end as u8], &text.as_bytes()[..end]].concat()
}

/// Something's UUID, always the same for the same name: FNV-1a, twice.
fn uuid_of(kind: &str, name: &str) -> [u8; 16] {
    let hash = |seed: u64| kind.bytes().chain([0]).chain(name.bytes()).fold(seed, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3));
    let mut uuid = [0; 16];
    uuid[..8].copy_from_slice(&hash(0xCBF2_9CE4_8422_2325).to_be_bytes());
    uuid[8..].copy_from_slice(&hash(0x9E37_79B9_7F4A_7C15).to_be_bytes());
    uuid[6] = uuid[6] & 0x0F | 0x40;
    uuid[8] = uuid[8] & 0x3F | 0x80;
    uuid
}

/// An item of the watch's timeline, as its databases keep one.
struct Item<'a> {
    id: [u8; 16],
    parent: [u8; 16],
    seconds: u32,
    minutes: u16,
    kind: u8,
    layout: u8,
    attributes: Vec<(u8, &'a [u8])>,
}

impl Item<'_> {
    const PIN: u8 = 2;
    const REMINDER: u8 = 3;

    fn bytes(&self) -> Vec<u8> {
        let payload: Vec<u8> = self.attributes.iter().flat_map(|(id, value)| [&[*id][..], &(value.len() as u16).to_le_bytes(), value].concat()).collect();
        let mut out = [self.id, self.parent].concat();
        out.extend(self.seconds.to_le_bytes());
        out.extend(self.minutes.to_le_bytes());
        out.extend([self.kind, 1, 0, self.layout]); // visible, and nothing done with it yet
        out.extend((payload.len() as u16).to_le_bytes());
        out.extend([self.attributes.len() as u8, 0]);
        out.extend(payload);
        out
    }
}

impl Phone {
    /// Whether `words` begin with something [`Phone::live`] does.
    pub fn lives(words: &str) -> bool {
        matches!(words.split_whitespace().next(), Some("music" | "call" | "weather" | "event" | "open" | "remove" | "say" | "heard"))
    }

    /// Has something go on on the phone:
    ///
    /// - `music on|play|pause|next|previous|off`, `music volume 40`, or
    ///   `music ARTIST - TITLE` to play that;
    /// - `call NAME[, NUMBER]`, and `call answer` or `call end`;
    /// - `weather PLACE: NOW KIND HIGH LOW [KIND HIGH LOW]`: today's, and
    ///   tomorrow's;
    /// - `event IN FOR TITLE[ @ PLACE]`: minutes from now, and long;
    /// - `open APP` and `remove APP`, of those it has installed;
    /// - `say WORDS`: what is said near the watch ([`Phone::overhear`]);
    /// - `heard SESSION WORDS`: what it heard ([`Phone::heard`]).
    pub fn live(&mut self, words: &str, now: u64) -> Result<(), String> {
        let (verb, rest) = words.trim().split_once(char::is_whitespace).unwrap_or((words.trim(), ""));
        let rest = rest.trim();
        match verb {
            "music" => self.music(rest, now)?,
            "call" => self.call(rest)?,
            "weather" => self.weather(rest, now)?,
            "event" => self.event(rest, now)?,
            "say" => self.overhear(rest)?,
            "heard" => self.heard(rest)?,
            "open" | "remove" => {
                let app = self.installed.iter().find(|app| app.name.eq_ignore_ascii_case(rest)).cloned();
                let app = app.ok_or_else(|| format!("phone {verb}: the phone has installed no app called `{rest}`"))?;
                if verb == "open" {
                    self.send(endpoint::APP_RUN_STATE, &[&[0x01][..], &app.uuid].concat());
                    self.outcome(format!("opened the app {}", app.name));
                } else {
                    self.record(DATABASE_APPS, app.uuid.to_vec(), None, &format!("remove the app {}", app.name), format!("removed the app {}", app.name));
                }
            }
            _ => return Err(format!("phone `{verb}`: expected `music`, `call`, `weather`, `event`, `open`, `remove` or `say`")),
        }
        self.work(now);
        Ok(())
    }

    fn record(&mut self, database: u8, key: Vec<u8>, value: Option<Vec<u8>>, what: &str, told: String) {
        self.jobs.push_back(Job::Record { database, key, value, what: what.into(), told });
    }

    fn music(&mut self, rest: &str, now: u64) -> Result<(), String> {
        const USAGE: &str = "phone music: expected `on`, `off`, `play`, `pause`, `next`, `previous`, `volume PERCENT` or `ARTIST - TITLE`";
        if rest == "off" {
            // Players do not say they have closed: one that has, is paused.
            if let Some(mut music) = self.life.music.take() {
                music.play(false, now);
                self.say_music(&music, now);
            }
            self.outcome("music: off".into());
            return Ok(());
        }
        let mut music = self.life.music.take().unwrap_or_else(|| Music::new(now));
        let done = match rest.split_whitespace().collect::<Vec<_>>()[..] {
            ["on" | "play"] => Ok(music.play(true, now)),
            ["pause"] => Ok(music.play(false, now)),
            ["next"] => Ok(music.skip(1, now)),
            ["previous"] => Ok(music.skip(-1, now)),
            ["volume", percent] => percent.parse().ok().filter(|&percent| percent <= 100).map(|percent| music.volume = percent).ok_or(USAGE),
            _ => match rest.split_once(" - ") {
                Some((artist, title)) if !artist.trim().is_empty() && !title.trim().is_empty() => {
                    music.tracks.insert(0, Track { artist: artist.trim().into(), album: String::new(), title: title.trim().into(), ms: 180_000 });
                    music.at = 0;
                    music.position = (0, now);
                    Ok(music.playing = true)
                }
                _ => Err(USAGE),
            },
        };
        if done.is_ok() {
            self.say_music(&music, now);
            self.outcome(music.said());
        }
        self.life.music = Some(music);
        done.map_err(String::from)
    }

    /// Tells the watch all there is to of the music.
    fn say_music(&mut self, music: &Music, now: u64) {
        let track = music.track();
        self.send(endpoint::MUSIC, &[&[0x13][..], &short("zaqaru.player", 63), &short("Player", 63)].concat());
        let mut playing = [&[0x10][..], &short(&track.artist, 63), &short(&track.album, 63), &short(&track.title, 63)].concat();
        playing.extend(track.ms.to_le_bytes());
        playing.extend((music.tracks.len() as u16).to_le_bytes());
        playing.extend((music.at as u16).to_le_bytes());
        self.send(endpoint::MUSIC, &playing);
        let mut state = vec![0x11, u8::from(music.playing)];
        state.extend(music.position(now).to_le_bytes());
        state.extend(100u32.to_le_bytes()); // at its own speed
        state.extend([1, 1]); // neither shuffled nor repeated
        self.send(endpoint::MUSIC, &state);
        self.send(endpoint::MUSIC, &[0x12, music.volume]);
    }

    /// What the watch asks of the music.
    pub(super) fn music_asked(&mut self, command: u8, now: u64) {
        let Some(mut music) = self.life.music.take() else { return };
        match command {
            0x01 => music.play(!music.playing, now),
            0x02 => music.play(false, now),
            0x03 => music.play(true, now),
            0x04 => music.skip(1, now),
            0x05 => music.skip(-1, now),
            0x06 => music.volume = (music.volume + 10).min(100),
            0x07 => music.volume = music.volume.saturating_sub(10),
            _ => {}
        }
        self.say_music(&music, now);
        if (0x01..=0x07).contains(&command) {
            self.outcome(format!("{}, by the watch", music.said()));
        }
        self.life.music = Some(music);
    }

    fn call(&mut self, rest: &str) -> Result<(), String> {
        match (rest, &mut self.life.call) {
            ("answer" | "end", None) => return Err("phone call: there is no call".into()),
            ("answer", Some(call)) => {
                call.answered = true;
                let (cookie, from) = (call.cookie, call.from.clone());
                self.call_message(0x08, cookie);
                self.outcome(format!("answered the call from {from}"));
            }
            ("end", Some(_)) => self.end_call("ended"),
            ("", _) => return Err("phone call: expected `NAME[, NUMBER]`, `answer` or `end`".into()),
            (_, Some(_)) => return Err("phone call: there is a call already; `call end` ends it".into()),
            (_, None) => {
                let (from, number) = rest.split_once(',').unwrap_or((rest, "555 0100"));
                self.life.calls += 1;
                let cookie = self.life.calls;
                let mut ring = vec![0x04];
                ring.extend(cookie.to_le_bytes());
                ring.extend(short(number.trim(), 31));
                ring.extend(short(from.trim(), 31));
                self.send(endpoint::PHONE, &ring);
                self.life.call = Some(Call { cookie, from: from.trim().into(), answered: false });
                self.outcome(format!("rings: a call from {}", from.trim()));
            }
        }
        Ok(())
    }

    fn call_message(&mut self, command: u8, cookie: u32) {
        self.send(endpoint::PHONE, &[&[command][..], &cookie.to_le_bytes()].concat());
    }

    fn end_call(&mut self, how: &str) {
        if let Some(call) = self.life.call.take() {
            self.call_message(0x09, call.cookie);
            self.outcome(format!("{how} the call from {}", call.from));
        }
    }

    /// What the watch asks of a call, or about it.
    pub(super) fn call_asked(&mut self, command: u8) {
        match (command, &mut self.life.call) {
            (0x01, Some(_)) => drop(self.call("answer")),
            (0x02, Some(call)) => {
                let how = if call.answered { "ended" } else { "declined" };
                self.end_call(how);
            }
            // The calls there are, each as the message that would say so.
            (0x03, call) => {
                let mut state = vec![0x83];
                if let Some(call) = call.as_ref().filter(|call| call.answered) {
                    state.extend([5, 0x08]);
                    state.extend(call.cookie.to_le_bytes());
                }
                self.send(endpoint::PHONE, &state);
            }
            _ => {}
        }
    }

    /// The seconds since 1970, if it has been told the time.
    fn seconds(&self, now: u64) -> Result<u64, String> {
        let (utc, at) = self.clock.ok_or("the phone has not been told the time: `zone` tells it")?;
        Ok(utc + now.saturating_sub(at) / PS)
    }

    fn weather(&mut self, rest: &str, now: u64) -> Result<(), String> {
        let kinds = WEATHER.map(|(name, ..)| name).join(", ");
        let usage = || format!("phone weather: expected `PLACE: NOW KIND HIGH LOW [KIND HIGH LOW]`, the kinds being {kinds}");
        let (place, forecast) = rest.split_once(':').ok_or_else(usage)?;
        let place = place.trim();
        let forecast: Vec<&str> = forecast.split_whitespace().collect();
        let degrees = |word: &str| word.parse::<i16>().map_err(|_| usage());
        let kind = |word: &str| WEATHER.iter().find(|(name, ..)| *name == word).ok_or_else(usage);
        let (today, tomorrow) = match forecast[..] {
            [_, kind, high, low] => ([kind, high, low], [kind, high, low]),
            [_, kind, high, low, next, next_high, next_low] => ([kind, high, low], [next, next_high, next_low]),
            _ => return Err(usage()),
        };
        if place.is_empty() {
            return Err(usage());
        }
        // The layout's third version, which the firmware reads still.
        let mut entry = vec![3];
        entry.extend(degrees(forecast[0])?.to_le_bytes());
        for [name, high, low] in [today, tomorrow] {
            entry.push(kind(name)?.1);
            entry.extend(degrees(high)?.to_le_bytes());
            entry.extend(degrees(low)?.to_le_bytes());
        }
        entry.extend((self.seconds(now)? as u32).to_le_bytes());
        entry.push(u8::from(self.life.places.is_empty())); // the first is where the phone is
        let texts: Vec<u8> = [short(place, 63), short(kind(today[0])?.2, 31)].iter().flat_map(|text| [&[text[0], 0], &text[1..]].concat()).collect();
        entry.extend((texts.len() as u16).to_le_bytes());
        entry.extend(texts);
        let key = uuid_of("weather", place);
        if !self.life.places.contains(&key) {
            self.life.places.push(key);
        }
        // Which places the watch's app shows, and in what order.
        let shown = [&[self.life.places.len() as u8][..], &self.life.places.concat()].concat();
        let what = format!("send the weather in {place}");
        self.record(DATABASE_WEATHER, key.to_vec(), Some(entry), &what, String::new());
        self.record(DATABASE_APP_SETTINGS, b"weatherApp".to_vec(), Some(shown), &what, format!("sent the weather in {place}"));
        Ok(())
    }

    fn event(&mut self, rest: &str, now: u64) -> Result<(), String> {
        let usage = "phone event: expected `IN FOR TITLE[ @ PLACE]`, both in minutes: `event 15 30 Standup @ the kitchen`";
        let mut words = rest.splitn(3, char::is_whitespace);
        let mut minutes = || words.next().and_then(|word| word.parse::<u16>().ok()).ok_or(usage);
        let (after, long) = (u64::from(minutes()?), minutes()?);
        let title = words.next().map(str::trim).filter(|title| !title.is_empty()).ok_or(usage)?;
        let (title, place) = title.split_once(" @ ").unwrap_or((title, ""));
        let begins = self.seconds(now)? + after * 60;
        self.life.events += 1;
        let id = uuid_of("event", &format!("{} {begins} {title}", self.life.events));
        let (title, place) = (&short(title, 60)[1..], &short(place, 60)[1..]);
        let icon = ICON_CALENDAR.to_le_bytes();
        let mut attributes: Vec<(u8, &[u8])> = vec![(1, title), (4, &icon)];
        if !place.is_empty() {
            attributes.push((11, place));
        }
        let pin = Item { id, parent: CALENDAR, seconds: begins as u32, minutes: long, kind: Item::PIN, layout: 2, attributes: attributes.clone() };
        let reminder = Item {
            id: uuid_of("reminder", &format!("{id:?}")),
            parent: id,
            seconds: (begins - after.min(REMINDER) * 60 * u64::from(after > REMINDER)) as u32,
            minutes: 0,
            kind: Item::REMINDER,
            layout: 3,
            attributes,
        };
        let name = String::from_utf8_lossy(title).into_owned();
        let what = format!("put the event {name} on the timeline");
        self.record(DATABASE_PINS, id.to_vec(), Some(pin.bytes()), &what, String::new());
        self.record(DATABASE_REMINDERS, reminder.id.to_vec(), Some(reminder.bytes()), &what, format!("put the event {name} on the timeline, in {after} minutes"));
        Ok(())
    }

    /// When something next happens of itself: a track ends.
    pub(super) fn life_due(&self) -> Option<u64> {
        self.life.music.as_ref().and_then(Music::ends)
    }

    pub(super) fn life_tick(&mut self, now: u64) {
        if self.life_due().is_some_and(|ends| now >= ends) {
            let mut music = self.life.music.take().unwrap();
            music.skip(1, now);
            self.say_music(&music, now);
            self.life.music = Some(music);
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub fn phone() -> Phone {
        let mut phone = Phone::by_air();
        phone.opened(0);
        phone.stream_out.clear();
        phone.clock = Some((1_700_000_000, 0));
        phone
    }

    /// The messages sent since it was last asked: their endpoints, and them.
    pub fn sent(phone: &mut Phone) -> Vec<(u16, Vec<u8>)> {
        let mut out = Vec::new();
        while let Some(high) = phone.stream_out.pop_front() {
            let head: Vec<u8> = phone.stream_out.drain(..3).collect();
            let length = usize::from(high) << 8 | usize::from(head[0]);
            out.push((u16::from_be_bytes([head[1], head[2]]), phone.stream_out.drain(..length).collect()));
        }
        out
    }

    #[test]
    fn music_plays_on_by_itself_and_does_as_the_watch_asks() {
        let mut phone = phone();
        phone.received(endpoint::MUSIC, &[0x08], 0);
        assert!(sent(&mut phone).is_empty(), "a phone playing nothing says nothing");
        phone.live("music Ada - Tea", 0).unwrap();
        let said = sent(&mut phone);
        assert_eq!(said[1].1[..12], *b"\x10\x03Ada\x00\x03Tea\x20\xBF", "180000 ms, the low byte first");
        assert_eq!(said[2].1, [0x11, 1, 0, 0, 0, 0, 100, 0, 0, 0, 1, 1]);
        assert_eq!(said[3].1, [0x12, 60]);
        phone.received(endpoint::MUSIC, &[0x01], 2 * PS);
        assert_eq!(sent(&mut phone)[2].1[..6], [0x11, 0, 0xD0, 0x07, 0, 0], "paused two seconds in");
        assert_eq!(phone.due(), None);
        phone.received(endpoint::MUSIC, &[0x03], 10 * PS);
        phone.received(endpoint::MUSIC, &[0x06], 10 * PS);
        assert_eq!(phone.outcomes.last().unwrap(), "music: playing Ada - Tea, at 70%, by the watch");
        assert_eq!(phone.due(), Some(188 * PS));
        phone.tick(188 * PS);
        assert!(phone.life.music.as_ref().unwrap().track().title == "First Whistle");
        assert!(phone.live("music volume 101", 0).is_err() && phone.live("music loud", 0).is_err());
    }

    #[test]
    fn a_call_rings_and_is_answered_or_declined_on_the_watch() {
        let mut phone = phone();
        phone.live("call Ada, 555 0199", 0).unwrap();
        assert_eq!(sent(&mut phone), [(endpoint::PHONE, b"\x04\x01\0\0\0\x08555 0199\x03Ada".to_vec())]);
        assert!(phone.live("call Bob", 0).is_err());
        phone.received(endpoint::PHONE, &[0x01, 1, 0, 0, 0], 0);
        phone.received(endpoint::PHONE, &[0x03], 0);
        assert_eq!(sent(&mut phone), [(endpoint::PHONE, vec![0x08, 1, 0, 0, 0]), (endpoint::PHONE, vec![0x83, 5, 0x08, 1, 0, 0, 0])]);
        phone.received(endpoint::PHONE, &[0x02, 1, 0, 0, 0], 0);
        phone.live("call Bob", 0).unwrap();
        phone.received(endpoint::PHONE, &[0x02, 2, 0, 0, 0], 0);
        assert_eq!(phone.outcomes, ["rings: a call from Ada", "answered the call from Ada", "ended the call from Ada", "rings: a call from Bob", "declined the call from Bob"]);
    }

    /// Answers what it is waiting on a database for, and what it then sent.
    fn stored(phone: &mut Phone) -> Vec<(u16, Vec<u8>)> {
        let token = phone.token.to_le_bytes();
        phone.received(endpoint::BLOB_DB, &[token[0], token[1], 1], 0);
        phone.work(0);
        sent(phone)
    }

    #[test]
    fn the_weather_and_the_calendar_are_records_of_the_watchs() {
        let mut phone = phone();
        phone.live("weather Zürich: -2 snow 1 -5 sun 4 -1", 0).unwrap();
        let entry = &sent(&mut phone)[0].1;
        assert_eq!(entry[..5], [0x01, 1, 0, DATABASE_WEATHER, 16]);
        let entry = &entry[23..];
        assert_eq!(entry[..13], [3, 0xFE, 0xFF, 2, 1, 0, 0xFB, 0xFF, 7, 4, 0, 0xFF, 0xFF]);
        assert_eq!(entry[17..], *b"\x01\x15\0\x07\0Z\xC3\xBCrich\x0A\0Light Snow");
        let shown = &stored(&mut phone)[0].1;
        assert_eq!((shown[3], &shown[5..15], shown[17]), (DATABASE_APP_SETTINGS, &b"weatherApp"[..], 1));
        assert!(phone.outcomes.is_empty());
        stored(&mut phone);
        assert_eq!(phone.outcomes, ["sent the weather in Zürich"]);
        assert!(phone.live("weather Paris: 1 mild 2 3", 0).is_err());

        phone.live("event 30 45 Tea @ the kitchen", 0).unwrap();
        let pin = &sent(&mut phone)[0].1;
        assert_eq!(pin[3], DATABASE_PINS);
        let pin = &pin[23..];
        assert_eq!((&pin[16..32], &pin[32..36], &pin[36..42]), (&CALENDAR[..], &(1_700_001_800u32).to_le_bytes()[..], &[45, 0, 2, 1, 0, 2][..]));
        assert_eq!(pin[44..52], [3, 0, 1, 3, 0, b'T', b'e', b'a']);
        let reminder = &stored(&mut phone)[0].1;
        assert_eq!((reminder[3], &reminder[23 + 32..23 + 36]), (DATABASE_REMINDERS, &(1_700_001_200u32).to_le_bytes()[..]));
        stored(&mut phone);
        assert_eq!(phone.outcomes[1], "put the event Tea on the timeline, in 30 minutes");
    }
}
