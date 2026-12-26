//! The Bluetooth controller, from where HCPU sees it: HCI packets in a ring
//! each way, and a doorbell for each.
//!
//! In the chip this is LCPU, running its maker's ROM. Pebble OS loads its
//! configuration, lets it go, and from then on speaks HCI to it. The rings
//! are in memory both can reach: the host's packets in the last half
//! kilobyte of HCPU's SRAM, the controller's in LCPU's own. An index is an
//! offset in its upper half and in its lower a flag that turns over each
//! time round, which tells a full ring from an empty one.

use std::collections::VecDeque;

use crate::bus::DmaPort;

/// The host's ring, and the controller's.
const TO_CONTROLLER: u32 = 0x2007_FE00;
const TO_HOST: u32 = 0x2040_2800;
const TO_HOST_SIZE: u32 = (512 - 20) & !3;
/// The controller's configuration, which the host writes before starting it.
const NVDS: u32 = 0x2040_FE00;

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
}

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
        *self = Controller { starting: Some(now + 2 * MS), random: self.random | 0x2545_F491_4F6C_DD1D, ..Controller::default() };
    }

    /// The chip reset, which stops it too.
    pub fn keep(&mut self, old: Controller) {
        self.random = old.random;
    }

    pub fn due(&self) -> Option<u64> {
        self.starting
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
        if !self.up {
            return false;
        }
        if std::mem::take(&mut self.rung) {
            self.take(mem);
        }
        self.give(mem)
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
    fn take(&mut self, mem: &mut DmaPort) {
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
                h4::COMMAND => self.command(u16::from_le_bytes([packet[1], packet[2]]), &packet[4..]),
                h4::ACL => {}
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
    fn command(&mut self, opcode: u16, p: &[u8]) {
        match opcode {
            // Reset.
            0x0C03 => {
                self.advertising = false;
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
            0x2003 => self.complete(opcode, &[0, 0b0110_0011, 0x01, 0, 0, 0, 0, 0, 0]),
            // LE Set Advertising Parameters, Data, Scan Response, Enable.
            0x2006 => self.complete(opcode, &[0]),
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
                self.random ^= self.random << 13;
                self.random ^= self.random >> 7;
                self.random ^= self.random << 17;
                let mut returned = vec![0];
                returned.extend_from_slice(&self.random.to_le_bytes());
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
            0x0C01 | 0x0C63 | 0x0C31 | 0x0C33 | 0x0C13 | 0x0C18 | 0x0C1A | 0x0C24 | 0x0C45 | 0x0C52 | 0x0C56 | 0x0C6D | 0x0C7A | 0x080F | 0x2001 | 0x2005
            | 0x200B | 0x200C | 0x2010 | 0x2011 | 0x2012 | 0x2024 | 0x2027 | 0x2028 | 0x2029 | 0x202D | 0x202E | 0x204E | 0x2031 => self.complete(opcode, &[0]),
            _ => {
                self.unknown.insert(opcode);
                // Unknown HCI Command.
                self.complete(opcode, &[1]);
            }
        }
    }
}
