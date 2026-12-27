//! Pairing (Core Specification 3.H), from a phone's side: LE Secure
//! Connections with numeric comparison, which is all Pebble OS takes, the
//! phone the initiator. Both ends make a key pair, tell each other its
//! public half, and from what they then share derive six digits — shown on
//! both, for whoever holds them to compare — and the key the link is
//! encrypted with, now and every time after.
//!
//! The protocol carries numbers least significant byte first, and its
//! functions are defined on them most significant first: here everything is
//! kept the second way, and turned as it goes in or out.

use super::p256::{self, Point};
use crate::sf32::crypto::Aes;

/// The longest a pairing may keep one end waiting (3.H.3.4).
pub const TIMEOUT: u64 = 30 * crate::clock::PS;

mod code {
    pub const REQUEST: u8 = 0x01;
    pub const RESPONSE: u8 = 0x02;
    pub const CONFIRM: u8 = 0x03;
    pub const RANDOM: u8 = 0x04;
    pub const FAILED: u8 = 0x05;
    pub const IDENTITY: u8 = 0x08;
    pub const IDENTITY_ADDRESS: u8 = 0x09;
    pub const SECURITY_REQUEST: u8 = 0x0B;
    pub const PUBLIC_KEY: u8 = 0x0C;
    pub const DHKEY_CHECK: u8 = 0x0D;
}

/// What the phone says of itself: a display and a yes and no; no key from
/// elsewhere; to be bonded, with protection against a man in the middle,
/// over Secure Connections.
const CAPABILITIES: [u8; 3] = [0x01, 0x00, 0x0D];
/// The key it hands out: its identity's.
const IDENTITY_KEY: u8 = 0x02;

/// AES-CMAC (RFC 4493).
pub fn cmac(key: &[u8; 16], message: &[u8]) -> [u8; 16] {
    let aes = Aes::new(key);
    let double = |block: [u8; 16]| {
        let n = u128::from_be_bytes(block);
        (n << 1 ^ if n >> 127 != 0 { 0x87 } else { 0 }).to_be_bytes()
    };
    let mut zero = [0; 16];
    aes.encrypt(&mut zero);
    let whole = double(zero);
    let split = message.len().saturating_sub(1) / 16 * 16;
    let (blocks, rest) = message.split_at(split);
    let mut last = [0; 16];
    last[..rest.len()].copy_from_slice(rest);
    let subkey = if rest.len() == 16 {
        whole
    } else {
        last[rest.len()] = 0x80;
        double(whole)
    };
    last.iter_mut().zip(subkey).for_each(|(b, k)| *b ^= k);
    let mut state = [0; 16];
    for block in blocks.chunks_exact(16).chain([&last[..]]) {
        state.iter_mut().zip(block).for_each(|(s, b)| *s ^= b);
        aes.encrypt(&mut state);
    }
    state
}

/// The confirm value (3.H.2.2.6).
fn f4(u: &[u8; 32], v: &[u8; 32], x: &[u8; 16], z: u8) -> [u8; 16] {
    cmac(x, &[&u[..], v, &[z]].concat())
}

/// An address as the functions take one: its type, then it.
type Address = [u8; 7];

/// The key that checks, and the link's (3.H.2.2.7).
fn f5(secret: &[u8; 32], n1: &[u8; 16], n2: &[u8; 16], a1: &Address, a2: &Address) -> ([u8; 16], [u8; 16]) {
    const SALT: [u8; 16] = [0x6C, 0x88, 0x83, 0x91, 0xAA, 0xF5, 0xA5, 0x38, 0x60, 0x37, 0x0B, 0xDB, 0x5A, 0x60, 0x83, 0xBE];
    let t = cmac(&SALT, secret);
    let key = |counter: u8| cmac(&t, &[&[counter][..], b"btle", n1, n2, a1, a2, &[1, 0]].concat());
    (key(0), key(1))
}

/// The check value (3.H.2.2.8).
fn f6(w: &[u8; 16], n1: &[u8; 16], n2: &[u8; 16], r: &[u8; 16], io: &[u8; 3], a1: &Address, a2: &Address) -> [u8; 16] {
    cmac(w, &[&n1[..], n2, r, io, a1, a2].concat())
}

/// The six digits to compare (3.H.2.2.9).
fn g2(u: &[u8; 32], v: &[u8; 32], x: &[u8; 16], y: &[u8; 16]) -> u32 {
    let out = cmac(x, &[&u[..], v, y].concat());
    u32::from_be_bytes(out[12..].try_into().unwrap()) % 1_000_000
}

fn turned<const N: usize>(bytes: &[u8]) -> [u8; N] {
    std::array::from_fn(|i| bytes[N - 1 - i])
}

/// What pairing left both ends to know each other by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bond {
    /// The watch's address, least significant byte first, as it is sent.
    pub watch: [u8; 6],
    /// The link's key, most significant byte first.
    pub key: [u8; 16],
}

#[derive(Clone, Debug)]
enum State {
    Asked,
    /// Keys being exchanged; the watch's capabilities, and what it wants
    /// handed out.
    Key,
    Confirm { theirs: Point },
    Random { theirs: Point, confirm: [u8; 16] },
    /// The digits are the same on both: the watch's wearer has yet to say.
    Check { mac: [u8; 16], key: [u8; 16], theirs: [u8; 16] },
    /// The link is being encrypted with the new key.
    Encrypting { key: [u8; 16] },
}

/// What a message calls for.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// The digits to show.
    Compare(u32),
    /// Encrypt the link, with this key.
    Encrypt([u8; 16]),
    Failed(String),
}

/// A pairing under way.
#[derive(Clone, Debug)]
pub struct Pairing {
    state: State,
    private: [u8; 32],
    public: Point,
    nonce: [u8; 16],
    /// The phone's address and the watch's, with their types.
    ours: Address,
    theirs: Address,
    capabilities: [u8; 3],
    /// The keys the watch would have of the phone.
    distribute: u8,
    /// Messages for the watch.
    pub out: Vec<Vec<u8>>,
}

fn address(kind: u8, address: &[u8; 6]) -> Address {
    let mut out = [kind; 7];
    out[1..].copy_from_slice(&turned::<6>(address));
    out
}

impl Pairing {
    /// Asks the watch to pair. The addresses are as they are sent, least
    /// significant byte first, each with its type.
    pub fn new(random: &mut impl FnMut() -> u64, ours: (u8, [u8; 6]), theirs: (u8, [u8; 6])) -> Pairing {
        let (private, public) = loop {
            let private: [u8; 32] = std::array::from_fn(|_| random() as u8);
            if let Some(public) = p256::public(&private) {
                break (private, public);
            }
        };
        let mut request = vec![code::REQUEST];
        request.extend(CAPABILITIES);
        request.extend([16, IDENTITY_KEY, 0x01]);
        Pairing {
            state: State::Asked,
            private,
            public,
            nonce: std::array::from_fn(|_| random() as u8),
            ours: address(ours.0, &ours.1),
            theirs: address(theirs.0, &theirs.1),
            capabilities: [0; 3],
            distribute: 0,
            out: vec![request],
        }
    }

    fn fail(&mut self, reason: u8, why: &str) -> Step {
        self.out.push(vec![code::FAILED, reason]);
        Step::Failed(why.to_string())
    }

    /// A message from the watch.
    pub fn receive(&mut self, message: &[u8]) -> Step {
        let Some((&what, body)) = message.split_first() else { return Step::Nothing };
        match (what, self.state.clone()) {
            (code::FAILED, _) => Step::Failed(
                match body.first() {
                    Some(0x04) => "the digits were not the same",
                    Some(0x05) => "the watch is not taking a phone now: its Settings, Bluetooth, has it do so",
                    Some(0x0C) => "it was turned down on the watch",
                    Some(0x08) => "the watch gave up on it",
                    _ => "the watch ended it",
                }
                .to_string(),
            ),
            // It asks for what has already begun.
            (code::SECURITY_REQUEST, _) => Step::Nothing,
            (code::RESPONSE, State::Asked) if body.len() == 6 => {
                if body[2] & 0x08 == 0 {
                    return self.fail(0x03, "the watch has no Secure Connections");
                }
                self.capabilities = body[..3].try_into().unwrap();
                self.distribute = body[4];
                let mut key = vec![code::PUBLIC_KEY];
                key.extend(turned::<32>(&self.public.x()));
                key.extend(turned::<32>(&self.public.y()));
                self.out.push(key);
                self.state = State::Key;
                Step::Nothing
            }
            (code::PUBLIC_KEY, State::Key) if body.len() == 64 => {
                // One that is the phone's own is a reflection.
                match Point::new(&turned(&body[..32]), &turned(&body[32..])).filter(|&theirs| theirs != self.public) {
                    Some(theirs) => {
                        self.state = State::Confirm { theirs };
                        Step::Nothing
                    }
                    None => self.fail(0x0B, "the watch's key is not one"),
                }
            }
            (code::CONFIRM, State::Confirm { theirs }) if body.len() == 16 => {
                let mut random = vec![code::RANDOM];
                random.extend(turned::<16>(&self.nonce));
                self.out.push(random);
                self.state = State::Random { theirs, confirm: turned(body) };
                Step::Nothing
            }
            (code::RANDOM, State::Random { theirs, confirm }) if body.len() == 16 => {
                let nonce: [u8; 16] = turned(body);
                if f4(&theirs.x(), &self.public.x(), &nonce, 0) != confirm {
                    return self.fail(0x04, "the watch's nonce is not the one it promised");
                }
                let Some(secret) = theirs.times(&self.private) else { return self.fail(0x0B, "the watch's key is not one") };
                let (mac, key) = f5(&secret.x(), &self.nonce, &nonce, &self.ours, &self.theirs);
                let io = [CAPABILITIES[2], CAPABILITIES[1], CAPABILITIES[0]];
                let mut check = vec![code::DHKEY_CHECK];
                check.extend(turned::<16>(&f6(&mac, &self.nonce, &nonce, &[0; 16], &io, &self.ours, &self.theirs)));
                self.out.push(check);
                self.state = State::Check { mac, key, theirs: nonce };
                Step::Compare(g2(&self.public.x(), &theirs.x(), &self.nonce, &nonce))
            }
            (code::DHKEY_CHECK, State::Check { mac, key, theirs }) if body.len() == 16 => {
                let c = self.capabilities;
                if f6(&mac, &theirs, &self.nonce, &[0; 16], &[c[2], c[1], c[0]], &self.theirs, &self.ours) != turned::<16>(body) {
                    return self.fail(0x0B, "the watch's check is wrong");
                }
                self.state = State::Encrypting { key };
                Step::Encrypt(key)
            }
            _ => self.fail(0x07, "the watch said something out of turn"),
        }
    }

    /// The link is encrypted with the key: the phone says who it is, if it
    /// was asked to, and pairing is over.
    pub fn encrypted(&mut self, identity: &[u8; 16]) -> Option<[u8; 16]> {
        let State::Encrypting { key } = self.state else { return None };
        if self.distribute & IDENTITY_KEY != 0 {
            let mut information = vec![code::IDENTITY];
            information.extend(turned::<16>(identity));
            let mut whose = vec![code::IDENTITY_ADDRESS, self.ours[0]];
            whose.extend(turned::<6>(&self.ours[1..]));
            self.out.extend([information, whose]);
        }
        Some(key)
    }
}

#[cfg(test)]
mod tests {
    use super::super::p256::tests::hex;
    use super::*;

    const U: &str = "20b003d2f297be2c5e2c83a7e9f9a5b9eff49111acf4fddbcc0301480e359de6";
    const V: &str = "55188b3d32f6bb9a900afcfbeed4e72a59cb9ac2f19d7cfb6b4fdd49f47fc5fd";
    const N1: &str = "d5cb8454d177733effffb2ec712baeab";
    const N2: &str = "a6e8e7cc25a75f6e216583f7ff3dc4cf";
    const MAC: &str = "2965f176a1084a02fd3f6a20ce636e20";

    /// RFC 4493's examples.
    #[test]
    fn cmac_is_rfc_4493s() {
        let key = hex("2b7e151628aed2a6abf7158809cf4f3c");
        assert_eq!(cmac(&key, b""), hex("bb1d6929e95937287fa37d129b756746"));
        assert_eq!(cmac(&key, &hex::<16>("6bc1bee22e409f96e93d7e117393172a")), hex("070a16b46b4d4144f79bdd9dd04a287c"));
        assert_eq!(
            cmac(&key, &hex::<40>("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411")),
            hex("dfa66747de9ae63030ca32611497c827")
        );
    }

    /// The Core Specification's sample data (3.H.D.2 to D.5).
    #[test]
    fn the_functions_are_the_specifications() {
        assert_eq!(f4(&hex(U), &hex(V), &hex(N1), 0), hex("f2c916f107a9bd1cf1eda1bea974872d"));
        assert_eq!(g2(&hex(U), &hex(V), &hex(N1), &hex(N2)), 0x2f9e_d5ba % 1_000_000);
        let (a1, a2) = (hex("0056123737bfce"), hex("00a713702dcfc1"));
        let secret = hex("ec0234a357c8ad05341010a60a397d9b99796b13b4f866f1868d34f373bfa698");
        assert_eq!(f5(&secret, &hex(N1), &hex(N2), &a1, &a2), (hex(MAC), hex("6986791169d7cd23980522b594750a38")));
        let r = hex("12a3343bb453bb5408da42d20c2d0fc8");
        assert_eq!(f6(&hex(MAC), &hex(N1), &hex(N2), &r, &hex("010102"), &a1, &a2), hex("e3c473989cd0e8c5d26c0b09da958f61"));
    }
}
