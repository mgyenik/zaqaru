//! The SF32LB52's two memory interfaces: MPI2, with the watch's 32 MiB of
//! NOR flash on it, a GigaDevice GD25Q256E, and MPI1, with the 16 MiB of
//! PSRAM in the chip's own package.
//!
//! Both memories are read through a window, and the PSRAM written through
//! one, which the bus gives without this. What comes here is what is done
//! by command: software fills in the command's shape, address and length,
//! and writing CMDR1 sends it.

use std::collections::VecDeque;

const US: u64 = 1_000_000;
const MS: u64 = 1000 * US;

const SR_TCF: u32 = 1;
const CCR_FMODE: u32 = 1 << 21;

#[derive(Clone, Debug)]
enum Chip {
    Nor(Box<Nor>),
    Psram { cr: [u16; 2] },
}

#[derive(Clone, Debug)]
pub struct Mpi {
    regs: [u32; 64],
    sr: u32,
    rx: VecDeque<u8>,
    tx: Vec<u8>,
    /// A write sent before all its data was given.
    waiting: bool,
    chip: Chip,
}

impl Mpi {
    /// The flash's bytes programmed or erased since this was last asked.
    #[inline(always)]
    pub fn take_reflashed(&mut self) -> Option<(usize, usize)> {
        match &mut self.chip {
            Chip::Nor(nor) => nor.reflashed.take(),
            _ => None,
        }
    }
}

/// The flash chip.
#[derive(Clone, Debug)]
pub struct Nor {
    /// SR1 to SR3, without WIP and WEL.
    status: [u8; 3],
    enabled: bool,
    /// What has been programmed or erased, from and to, since anyone asked.
    reflashed: Option<(usize, usize)>,
    four_byte: bool,
    asleep: bool,
    reset_armed: bool,
    /// A program or an erase in progress is done then.
    busy: Option<u64>,
    /// One suspended, and how long it had left.
    suspended: Option<u64>,
    /// The three security registers, each 2 KiB.
    pub security: Vec<u8>,
    now: u64,
}

const SECURITY: usize = 2048;
/// The revision of the hardware modelled, and a serial number no maker's.
const HARDWARE: &str = "DVT2";
const SERIAL: &str = "ZAQARU000001";
/// SR2's QE, and SUS1.
const QE: u8 = 1 << 1;
const SUS: u8 = 1 << 7;

impl Default for Nor {
    fn default() -> Nor {
        // As the factory left it: the watch's version and serial numbers in
        // the first security register, each a string in 32 bytes, locked.
        let mut security = vec![0xFF; 3 * SECURITY];
        for (cell, value) in [(0x00, HARDWARE), (0x20, SERIAL), (0x40, SERIAL)] {
            security[cell..cell + value.len()].copy_from_slice(value.as_bytes());
            security[cell + value.len()] = 0;
        }
        Nor {
            status: [0, QE | 1 << 3, 0],
            enabled: false,
            reflashed: None,
            four_byte: false,
            asleep: false,
            reset_armed: false,
            busy: None,
            suspended: None,
            security,
            now: 0,
        }
    }
}

impl Nor {
    fn settle(&mut self, now: u64) {
        self.now = now;
        if self.busy.is_some_and(|at| at <= now) {
            self.busy = None;
        }
    }

    fn begin(&mut self, time: u64) {
        self.busy = Some(self.now + time);
        self.enabled = false;
    }

    /// A command that reads: its bytes.
    fn read(&self, op: u8, address: u32, len: usize, flash: &[u8]) -> Vec<u8> {
        let wip = u8::from(self.busy.is_some());
        let from = |bytes: &[u8]| (0..len).map(|i| bytes[(address as usize + i) % bytes.len()]).collect();
        if self.asleep && op != 0xAB {
            return vec![0xFF; len];
        }
        match op {
            0x05 => vec![self.status[0] | wip | u8::from(self.enabled) << 1; len],
            0x35 => vec![self.status[1] | if self.suspended.is_some() { SUS } else { 0 }; len],
            0x15 => vec![self.status[2] | u8::from(self.four_byte); len],
            // The flags: ready, and four-byte addresses.
            0x70 => vec![(1 - wip) << 7 | u8::from(self.four_byte); len],
            0x9F => (0..len).map(|i| [0xC8, 0x40, 0x19][i % 3]).collect(),
            0xAB => vec![0x18; len],
            0x48 => match self.register(address) {
                Some(at) => (0..len).map(|i| self.security[at / SECURITY * SECURITY + (at + i) % SECURITY]).collect(),
                None => vec![0xFF; len],
            },
            0x03 | 0x0B | 0x3B | 0xBB | 0x6B | 0xEB | 0x13 | 0x0C | 0x3C | 0xBC | 0x6C | 0xEC if self.busy.is_none() => from(flash),
            // No parameter table: the driver has the part's own.
            _ => vec![0xFF; len],
        }
    }

    /// Where in the security registers an address is.
    fn register(&self, address: u32) -> Option<usize> {
        let n = (address >> 12) as usize;
        (1..=3).contains(&n).then(|| (n - 1) * SECURITY + (address as usize & (SECURITY - 1)))
    }

    fn locked(&self, at: usize) -> bool {
        self.status[1] >> (3 + at / SECURITY) & 1 != 0
    }

    fn touched(&mut self, from: usize, len: usize) {
        let (a, b) = self.reflashed.unwrap_or((from, from + len));
        self.reflashed = Some((a.min(from), b.max(from + len)));
    }

    /// Any other: `data` is what came with it.
    fn write(&mut self, op: u8, address: u32, data: &[u8], flash: &mut [u8]) {
        if self.asleep && op != 0xAB && op != 0x99 {
            return;
        }
        let reset = std::mem::replace(&mut self.reset_armed, op == 0x66);
        if self.busy.is_some() && !matches!(op, 0x75 | 0x66 | 0x99) {
            return;
        }
        match op {
            0x06 => self.enabled = true,
            0x04 => self.enabled = false,
            0xB7 => self.four_byte = true,
            0xE9 => self.four_byte = false,
            0x99 if reset => {
                let (status, security, now, reflashed) = (self.status, std::mem::take(&mut self.security), self.now, self.reflashed);
                *self = Nor { status, security, now, reflashed, ..Nor::default() };
            }
            0xB9 => self.asleep = true,
            0xAB => self.asleep = false,
            0x75 => {
                if let Some(at) = self.busy.take() {
                    self.suspended = Some(at - self.now);
                }
            }
            0x7A => {
                if let Some(left) = self.suspended.take() {
                    self.busy = Some(self.now + left);
                }
            }
            _ if !self.enabled => {}
            0x01 | 0x31 | 0x11 => {
                let first = [0x01, 0x31, 0x11].iter().position(|&o| o == op).unwrap();
                for (i, &byte) in data.iter().enumerate().take(3 - first) {
                    // The security registers' locks do not undo.
                    let locks = if first + i == 1 { self.status[1] & 0b111 << 3 } else { 0 };
                    self.status[first + i] = byte & if first + i == 0 { !0b11 } else { 0xFF } | locks;
                }
                self.begin(5 * MS);
            }
            0x02 | 0x32 | 0x12 | 0x34 => {
                let page = address as usize % flash.len() & !0xFF;
                for (i, &byte) in data.iter().enumerate() {
                    flash[page + (address as usize + i & 0xFF)] &= byte;
                }
                self.touched(page, 0x100);
                self.begin(250 * US);
            }
            0x20 | 0x21 => {
                let at = address as usize % flash.len() & !0xFFF;
                flash[at..at + 0x1000].fill(0xFF);
                self.touched(at, 0x1000);
                self.begin(50 * MS);
            }
            0xD8 | 0xDC => {
                let at = address as usize % flash.len() & !0xFFFF;
                flash[at..at + 0x1_0000].fill(0xFF);
                self.touched(at, 0x1_0000);
                self.begin(150 * MS);
            }
            0xC7 | 0x60 => {
                flash.fill(0xFF);
                self.touched(0, flash.len());
                self.begin(80_000 * MS);
            }
            0x42 | 0x44 => {
                if let Some(at) = self.register(address).filter(|&at| !self.locked(at)) {
                    let base = at / SECURITY * SECURITY;
                    if op == 0x44 {
                        self.security[base..base + SECURITY].fill(0xFF);
                        self.begin(50 * MS);
                    } else {
                        for (i, &byte) in data.iter().enumerate() {
                            self.security[base + (at + i) % SECURITY] &= byte;
                        }
                        self.begin(250 * US);
                    }
                }
            }
            _ => {}
        }
    }
}

impl Mpi {
    fn new(chip: Chip) -> Mpi {
        Mpi { regs: [0; 64], sr: 0, rx: VecDeque::new(), tx: Vec::new(), waiting: false, chip }
    }

    pub fn nor() -> Mpi {
        Mpi::new(Chip::Nor(Box::default()))
    }

    pub fn psram() -> Mpi {
        Mpi::new(Chip::Psram { cr: [0x8F1F, 0x0002] })
    }

    /// After the chip's reset, the flash chip's own state, which that does
    /// not touch.
    pub fn keep(&mut self, old: &Mpi) {
        self.chip = old.chip.clone();
    }

    pub fn due(&self) -> Option<u64> {
        None
    }

    pub fn advance(&mut self, _now: u64) {}

    pub fn read(&self, offset: u32) -> u32 {
        match offset {
            0x04 => self.rx.iter().take(4).enumerate().fold(0, |word, (i, &byte)| word | u32::from(byte) << (8 * i)),
            0x10 => self.sr,
            // RXE and TXF: nothing to read, no room to write.
            0x54 => u32::from(self.rx.is_empty()) << 1 | self.regs[0x54 / 4] & !(0x3FF),
            // A delay line's calibration is over as soon as it is begun.
            0x94 => self.regs[0x94 / 4] & !0x1FF | if self.regs[0x94 / 4] & 1 << 31 != 0 { 1 << 8 | 0x20 } else { 0 },
            _ => self.regs.get(offset as usize / 4).copied().unwrap_or(0),
        }
    }

    /// The data register read: up to four bytes of what came.
    pub fn pop(&mut self) -> u32 {
        let word = self.read(0x04);
        self.rx.drain(..self.rx.len().min(4));
        word
    }

    /// Whether a command given waits for its data.
    pub fn waiting(&self) -> bool {
        self.waiting
    }

    pub fn write(&mut self, offset: u32, value: u32, size: u32, now: u64, flash: &mut [u8]) {
        match offset {
            0x04 => {
                self.tx.extend_from_slice(&value.to_le_bytes()[..size as usize]);
                if self.waiting {
                    self.send(now, flash);
                }
            }
            0x14 => self.sr &= !value,
            0x18 => {
                self.regs[0x18 / 4] = value;
                self.send(now, flash);
            }
            0x54 => {
                if value & 1 != 0 {
                    self.rx.clear();
                }
                if value & 1 << 8 != 0 {
                    self.tx.clear();
                    self.waiting = false;
                }
                self.regs[0x54 / 4] = value & !(1 | 1 << 8);
            }
            _ => {
                if let Some(register) = self.regs.get_mut(offset as usize / 4) {
                    *register = value;
                }
            }
        }
    }

    /// The command in the registers, if it has all its data.
    fn send(&mut self, now: u64, flash: &mut [u8]) {
        let r = |offset: usize| self.regs[offset / 4];
        let (op, address, ccr) = (r(0x18) as u8, r(0x1C), r(0x28));
        let with_data = ccr >> 18 & 7 != 0;
        let len = if with_data { (r(0x24) & 0xF_FFFF) as usize + 1 } else { 0 };
        let writes = ccr & CCR_FMODE != 0;
        self.waiting = with_data && writes && self.tx.len() < len;
        if self.waiting {
            return;
        }
        let data: Vec<u8> = if with_data && writes { self.tx.drain(..len).collect() } else { Vec::new() };
        // The address phase's bytes, without the ones not sent.
        let address = match ccr >> 6 & 3 {
            _ if ccr >> 3 & 7 == 0 => 0,
            n => address & (u32::MAX >> (24 - 8 * n)),
        };
        match &mut self.chip {
            Chip::Nor(nor) => {
                nor.settle(now);
                if with_data && !writes {
                    self.rx.extend(nor.read(op, address, len, flash));
                } else {
                    nor.write(op, address, &data, flash);
                }
            }
            Chip::Psram { cr } => {
                // A HyperRAM's registers, by their word's address: the rows
                // in AR1's upper bytes, the column's last bits in ABR1.
                let word = (self.regs[0x1C / 4] >> 8) << 3 | self.regs[0x20 / 4] & 7;
                match op {
                    0xE0 if !writes => {
                        // ID0: 14 bits of row and 9 of column, 16 MiB.
                        let value = match word {
                            0x000 => 0x0D86,
                            0x001 => 0x0001,
                            0x800 => cr[0],
                            0x801 => cr[1],
                            _ => 0,
                        };
                        self.rx.extend((0..len).map(|i| value.to_be_bytes()[i % 2]));
                    }
                    0x60 if data.len() >= 2 => {
                        let value = u16::from_be_bytes([data[0], data[1]]);
                        match word {
                            0x800 => cr[0] = value,
                            0x801 => cr[1] = value,
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
        self.sr |= SR_TCF;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::{SRAM_BASE, Soc};
    use crate::part::SF32LB52J;
    use crate::state::Cpu;
    use crate::{Machine, sf32::FLASH_BASE};

    /// Code is kept decoded (see `crate::sprint`), and flash that is
    /// erased and programmed under it is decoded again.
    #[test]
    fn code_programmed_over_code_is_what_runs() {
        const AT: usize = 0x2_0000;
        let mut image = vec![0xFF; 0x4_0000];
        for vectors in [0, AT] {
            image[vectors..vectors + 4].copy_from_slice(&(SRAM_BASE + 0x1000).to_le_bytes());
            image[vectors + 4..vectors + 8].copy_from_slice(&(FLASH_BASE + 0x101).to_le_bytes());
        }
        // movs r0, #1; b .
        image[AT + 0x100..AT + 0x104].copy_from_slice(&[0x01, 0x20, 0xFE, 0xE7]);
        let mut m = Machine::new(SF32LB52J, &image).unwrap();
        let run = |m: &mut Machine| {
            m.cpu = Cpu { pc: FLASH_BASE + AT as u32 + 0x100, t: true, msp: SRAM_BASE + 0x1000, ..Cpu::default() };
            m.run_until(u64::MAX, 3);
            m.cpu.r[0]
        };
        assert_eq!(run(&mut m), 1);
        assert!(m.sprinted >= 3, "it ran in the fast lane");
        let mut write = |op: u8, data: &[u8]| {
            let Soc::Sf32(soc) = &mut m.bus.soc else { unreachable!() };
            let Chip::Nor(nor) = &mut soc.mpi[1].chip else { unreachable!() };
            nor.busy = None;
            nor.write(0x06, 0, &[], &mut m.bus.flash);
            nor.write(op, AT as u32 + 0x100, data, &mut m.bus.flash);
        };
        write(0x20, &[]);
        write(0x02, &[0x02, 0x20, 0xFE, 0xE7]); // movs r0, #2
        assert_eq!(run(&mut m), 2);
    }
}
