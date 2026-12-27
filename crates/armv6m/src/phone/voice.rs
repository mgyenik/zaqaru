//! What the phone does with the watch's voice: takes dictation, and answers
//! what is chosen of a notification, a reply among it.
//!
//! The watch sends what its microphone picks up, as Speex, and the phone
//! says what was said. Two ways it can know. What is said near the watch may
//! be told both the microphone, as sound, and the phone, in words
//! ([`Phone::overhear`]): it knows as many of the words as it has been sent
//! the sound of. Or, of a real voice, it tells whoever runs it what it heard
//! ([`News::Dictated`]), and is told the words ([`Phone::heard`]).

use super::{endpoint, News, Phone, PS};

/// How long a word takes to say, and how long a frame of sound lasts.
const WORD_MS: u32 = 350;
const FRAME_MS: u32 = 20;
/// The quiet after the last word that says there are no more.
const PAUSE_MS: u32 = 400;
/// The same, of a voice whose words are not known beforehand.
const HUSH_MS: u32 = 1200;
/// How long it waits to be told the words: the watch gives it 15 seconds.
const WORDS_WAIT: u64 = 13 * PS;

const DICTATION: u8 = 1;
const REMINDER: u8 = 3;

const RESULT_DISABLED: u8 = 5;
/// Nothing was recognized.
const RESULT_NOTHING: u8 = 4;

/// The system's pictures of what came of an action.
const ICON_SENT: u32 = 0x8000_0000 | 46;
const ICON_DISMISSED: u32 = 0x8000_0000 | 51;

/// The actions of a notification, by the ids they are given.
const REPLY: u8 = 1;
const DISMISS: u8 = 2;

/// What the watch offers to reply without a voice.
const CANNED: &str = "On my way\0Can't talk now\0Yes\0No";

#[derive(Clone, Debug)]
struct Dictation {
    id: u16,
    kind: u8,
    app: Option<[u8; 16]>,
    frames: u32,
    /// The last frame, and how many were not the same as the one before: of
    /// silence, an encoder makes the same frame again and again.
    last: Vec<u8>,
    varied: u32,
    /// How many there have been, last, of silence.
    still: u32,
    /// Them all, each after its length.
    sound: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Voice {
    /// The words said, and the frame they began at.
    said: Option<(Vec<String>, u32)>,
    dictation: Option<Dictation>,
    /// One that is over, whose words it waits to be told, and since when.
    unread: Option<(Dictation, u64)>,
    /// The notifications passed on: their ids, and whom they are from.
    pub(super) notes: Vec<([u8; 16], String)>,
}

pub(super) fn attribute(id: u8, value: &[u8]) -> Vec<u8> {
    [&[id][..], &(value.len() as u16).to_le_bytes(), value].concat()
}

/// The value of one of the attributes in `bytes`, if it is there.
fn attribute_in(mut bytes: &[u8], wanted: u8) -> Option<&[u8]> {
    while let [id, low, high, rest @ ..] = bytes {
        let value = rest.get(..usize::from(u16::from_le_bytes([*low, *high])))?;
        if *id == wanted {
            return Some(value);
        }
        bytes = &rest[value.len()..];
    }
    None
}

/// What can be done about a notification, as an item has its actions.
pub(super) fn actions() -> (u8, Vec<u8>) {
    let action = |id, kind, attributes: &[Vec<u8>]| [&[id, kind, attributes.len() as u8][..], &attributes.concat()].concat();
    let reply = action(REPLY, 0x03, &[attribute(1, b"Reply"), attribute(8, CANNED.as_bytes())]);
    (2, [reply, action(DISMISS, 0x04, &[attribute(1, b"Dismiss")])].concat())
}

/// How long it takes to say something, in milliseconds.
pub fn speech_ms(words: &str) -> u32 {
    words.split_whitespace().count() as u32 * WORD_MS
}

impl Phone {
    /// Something is said near the watch: now, if it is listening, or as soon
    /// as it next does.
    pub fn overhear(&mut self, words: &str) -> Result<(), String> {
        let said: Vec<String> = words.split_whitespace().map(|word| word.chars().filter(|c| !c.is_control()).collect()).filter(|word: &String| !word.is_empty()).collect();
        if said.is_empty() {
            return Err("phone say: expected what is said".into());
        }
        let when = if self.voice.dictation.is_some() { "" } else { ", when the watch next listens" };
        self.outcome(format!("hears{when}: {}", said.join(" ")));
        self.voice.said = Some((said, self.voice.dictation.as_ref().map_or(0, |dictation| dictation.frames)));
        Ok(())
    }

    /// The watch wants something said taken down.
    pub(super) fn voice_asked(&mut self, body: &[u8]) {
        let [0x01, flags, _, _, _, kind, low, high, _, attributes @ ..] = body else { return };
        let from_app = flags & 1;
        let taken = matches!(*kind, DICTATION | REMINDER);
        let mut answer = vec![0x01, from_app, 0, 0, 0, *kind, if taken { 0 } else { RESULT_DISABLED }];
        if taken {
            let app = attribute_in(attributes, 0x03).and_then(|uuid| uuid.try_into().ok());
            self.voice.dictation = Some(Dictation { id: u16::from_le_bytes([*low, *high]), kind: *kind, app, frames: 0, last: Vec::new(), varied: 0, still: 0, sound: Vec::new() });
        } else {
            answer.extend([*low, *high]);
        }
        self.send(endpoint::VOICE, &answer);
    }

    /// Sound, from the watch, or the end of it.
    pub(super) fn audio(&mut self, body: &[u8], now: u64) {
        let [command, low, high, rest @ ..] = body else { return };
        let id = u16::from_le_bytes([*low, *high]);
        let Some(dictation) = self.voice.dictation.as_mut().filter(|dictation| dictation.id == id) else { return };
        match (command, rest) {
            (0x02, [frames, sound @ ..]) => {
                dictation.frames += u32::from(*frames);
                if dictation.last != sound {
                    dictation.varied += u32::from(*frames);
                    dictation.last = sound.to_vec();
                    dictation.still = 0;
                } else {
                    dictation.still += u32::from(*frames);
                }
                dictation.sound.extend(sound);
                let hushed = dictation.varied * FRAME_MS >= PAUSE_MS && dictation.still * FRAME_MS >= HUSH_MS;
                let heard = dictation.frames;
                let over = |(said, from): &(Vec<String>, u32)| (heard - from) * FRAME_MS >= said.len() as u32 * WORD_MS + PAUSE_MS;
                if self.voice.said.as_ref().map_or(hushed, over) {
                    self.send(endpoint::AUDIO, &[0x03, *low, *high]);
                    self.listened(now);
                }
            }
            (0x03, _) => self.listened(now),
            _ => {}
        }
    }

    /// The watch has stopped listening: what was said is known, or asked.
    fn listened(&mut self, now: u64) {
        let Some(dictation) = self.voice.dictation.take() else { return };
        let said = self.voice.said.take();
        let silent = dictation.varied * FRAME_MS < PAUSE_MS;
        if !silent {
            self.tell(News::Dictated { id: dictation.id, frames: dictation.sound.clone(), wanted: said.is_none() });
        }
        match said {
            // A word is known once all of it is heard.
            Some((mut said, from)) => {
                said.truncate(((dictation.frames - from) * FRAME_MS / WORD_MS) as usize);
                self.taken_down(dictation, said);
            }
            None if silent => self.taken_down(dictation, Vec::new()),
            None => self.voice.unread = Some((dictation, now)),
        }
    }

    /// Someone has made out the words of a session: `SESSION WORDS`, or no
    /// words if there were none.
    pub fn heard(&mut self, words: &str) -> Result<(), String> {
        let mut words = words.split_whitespace();
        let id = words.next().and_then(|id| id.parse::<u16>().ok()).ok_or("phone heard: expected a session's number, and its words")?;
        let (dictation, _) = self.voice.unread.take_if(|(unread, _)| unread.id == id).ok_or("phone heard: no words are awaited of that session")?;
        self.taken_down(dictation, words.map(|word| word.chars().filter(|c| !c.is_control()).collect()).collect());
        Ok(())
    }

    pub(super) fn voice_due(&self) -> Option<u64> {
        self.voice.unread.as_ref().map(|&(_, since)| since + WORDS_WAIT)
    }

    /// Nobody made the words out: the watch is told so before it gives up.
    pub(super) fn voice_tick(&mut self, now: u64) {
        if self.voice_due().is_some_and(|due| now >= due) {
            let (dictation, _) = self.voice.unread.take().unwrap();
            self.taken_down(dictation, Vec::new());
        }
    }

    /// Tells the watch what was said.
    fn taken_down(&mut self, Dictation { id, kind, app, frames, varied, .. }: Dictation, words: Vec<String>) {
        let mut attributes: Vec<Vec<u8>> = app.iter().map(|uuid| attribute(0x03, uuid)).collect();
        if kind == REMINDER {
            attributes.push(attribute(0x04, words.join(" ").as_bytes()));
        } else {
            // One sentence, of words whose certainty is not said.
            let mut transcription = vec![1, 1];
            transcription.extend((words.len() as u16).to_le_bytes());
            transcription.extend(words.iter().flat_map(|word| attribute(0, word.as_bytes())));
            attributes.push(attribute(0x02, &transcription));
        }
        let mut result = vec![if kind == REMINDER { 0x03 } else { 0x02 }, u8::from(app.is_some()), 0, 0, 0];
        result.extend(id.to_le_bytes());
        result.extend([if words.is_empty() { RESULT_NOTHING } else { 0 }, attributes.len() as u8]);
        result.extend(attributes.concat());
        self.send(endpoint::VOICE, &result);
        let sound = format!("{:.1} s of {}", f64::from(frames * FRAME_MS) / 1000.0, if varied * FRAME_MS >= PAUSE_MS { "sound" } else { "silence" });
        self.outcome(if words.is_empty() { format!("took down nothing, from {sound}") } else { format!("took down \"{}\", from {sound}", words.join(" ")) });
    }

    /// What the wearer chose to do about a notification.
    pub(super) fn action_asked(&mut self, body: &[u8]) {
        let [0x02, rest @ ..] = body else { return };
        if rest.len() < 18 {
            return;
        }
        let (item, action, attributes) = (&rest[..16], rest[16], &rest[18..]);
        let from = self.voice.notes.iter().find(|(id, _)| id == item).map(|(_, from)| from.clone());
        let done = match (from, action) {
            (Some(from), REPLY) => {
                let reply = String::from_utf8_lossy(attribute_in(attributes, 1).unwrap_or_default()).into_owned();
                Some((ICON_SENT, "Sent", format!("sent {from} the reply: {reply}")))
            }
            (Some(from), DISMISS) => Some((ICON_DISMISSED, "Dismissed", format!("dismissed the notification from {from}"))),
            _ => None,
        };
        let mut answer = [&[0x11][..], item].concat();
        match done {
            Some((icon, said, outcome)) => {
                answer.extend([0, 2]);
                answer.extend(attribute(6, &icon.to_le_bytes()));
                answer.extend(attribute(2, said.as_bytes()));
                self.outcome(outcome);
            }
            None => answer.extend([1, 0]),
        }
        self.send(endpoint::TIMELINE_ACTION, &answer);
    }
}

#[cfg(test)]
mod tests {
    use super::super::life::tests::{phone, sent};
    use super::*;

    /// A session set up, as the watch asks for one of an app's or its own.
    fn setup(phone: &mut Phone, id: u8, app: Option<[u8; 16]>) {
        let mut ask = vec![0x01, 2 | u8::from(app.is_some()), 0, 0, 0, DICTATION, id, 0, 1 + u8::from(app.is_some())];
        ask.extend(app.iter().flat_map(|uuid| attribute(3, uuid)));
        ask.extend(attribute(1, &[0; 29]));
        phone.received(endpoint::VOICE, &ask, 0);
    }

    fn hear(phone: &mut Phone, id: u8, frames: usize) {
        for n in 0..frames {
            phone.received(endpoint::AUDIO, &[0x02, id, 0, 1, 2, 0xAA, n as u8], 0);
        }
    }

    #[test]
    fn what_is_said_is_taken_down_once_it_is_all_heard() {
        let mut phone = phone();
        phone.overhear("on my way").unwrap();
        setup(&mut phone, 7, None);
        assert_eq!(sent(&mut phone), [(endpoint::VOICE, vec![0x01, 0, 0, 0, 0, 1, 0])]);
        hear(&mut phone, 7, 72); // of the 1450 ms it takes
        assert!(sent(&mut phone).is_empty());
        hear(&mut phone, 7, 1);
        let said = sent(&mut phone);
        assert_eq!(said[0], (endpoint::AUDIO, vec![0x03, 7, 0]));
        assert_eq!(said[1].1, *b"\x02\0\0\0\0\x07\0\0\x01\x02\x14\0\x01\x01\x03\0\0\x02\0on\0\x02\0my\0\x03\0way");
        assert_eq!(phone.outcomes[1], "took down \"on my way\", from 1.5 s of sound");
    }

    #[test]
    fn a_word_not_heard_is_not_taken_down() {
        let app = [9; 16];
        let mut phone = phone();
        setup(&mut phone, 1, Some(app));
        hear(&mut phone, 1, 50);
        phone.overhear("yes please").unwrap();
        hear(&mut phone, 1, 20);
        phone.received(endpoint::AUDIO, &[0x03, 1, 0], 0);
        let said = sent(&mut phone);
        assert_eq!((said[1].1[1], &said[1].1[7..12], &said[1].1[12..28]), (1, &[0, 2, 3, 16, 0][..], &app[..]));
        assert!(phone.outcomes[1].starts_with("took down \"yes\""), "{:?}", phone.outcomes);
        // And of silence, nothing.
        setup(&mut phone, 2, None);
        (0..20).for_each(|_| hear(&mut phone, 2, 1));
        phone.received(endpoint::AUDIO, &[0x03, 2, 0], 0);
        assert_eq!(sent(&mut phone)[1].1[7], RESULT_NOTHING);
        assert_eq!(phone.outcomes.last().unwrap(), "took down nothing, from 0.4 s of silence");
    }

    #[test]
    fn a_voices_words_are_asked_for_once_it_falls_silent() {
        let mut phone = phone();
        setup(&mut phone, 3, None);
        hear(&mut phone, 3, 100);
        (0..61).for_each(|_| hear(&mut phone, 3, 1));
        assert_eq!(sent(&mut phone).last().unwrap(), &(endpoint::AUDIO, vec![0x03, 3, 0]));
        let (_, news) = phone.news(0);
        let News::Dictated { id: 3, frames, wanted: true } = news.last().unwrap() else { panic!() };
        assert_eq!((frames.len(), &frames[..6]), (3 * 161, &[2, 0xAA, 0, 2, 0xAA, 1][..]));
        assert!(phone.heard("4 no").is_err());
        phone.heard("3 hello there").unwrap();
        assert!(phone.outcomes.last().unwrap().starts_with("took down \"hello there\", from 3.2 s of sound"));
        // And with nobody to say them, there are none.
        setup(&mut phone, 4, None);
        hear(&mut phone, 4, 30);
        phone.received(endpoint::AUDIO, &[0x03, 4, 0], PS);
        assert_eq!(phone.due(), Some(14 * PS));
        phone.tick(14 * PS);
        assert!(phone.outcomes.last().unwrap().starts_with("took down nothing"));
    }

    #[test]
    fn a_notification_is_replied_to_and_dismissed() {
        let mut phone = phone();
        phone.notify("Ada", "Coming?", 0);
        sent(&mut phone);
        let id = phone.voice.notes[0].0;
        let ask = |action, attributes: &[u8]| [&[0x02][..], &id, &[action, u8::from(!attributes.is_empty())], attributes].concat();
        phone.received(endpoint::TIMELINE_ACTION, &ask(REPLY, &attribute(1, b"Yes")), 0);
        phone.received(endpoint::TIMELINE_ACTION, &ask(DISMISS, &[]), 0);
        phone.received(endpoint::TIMELINE_ACTION, &ask(9, &[]), 0);
        assert_eq!(phone.outcomes, ["sent Ada the reply: Yes", "dismissed the notification from Ada"]);
        assert_eq!(sent(&mut phone).iter().map(|(_, body)| body[17]).collect::<Vec<_>>(), [0, 0, 1]);
    }
}
