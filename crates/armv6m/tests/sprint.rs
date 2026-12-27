//! The fast lane (`src/sprint.rs`) against the run loop it is a shortcut
//! for: two machines with the same memory and registers run the same
//! instructions, one of them `stepwise`, and have to come out the same in
//! every register, flag, count, event, byte of RAM and mark on it.

use armv6m::Machine;
use armv6m::bus::SRAM_BASE;
use armv6m::part::PEBBLE;
use armv6m::state::{Cpu, Mode};

struct Random(u64);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }

    fn of(&mut self, n: u32) -> u32 {
        self.next() % n
    }

    /// What a register might hold: an address near something, a small
    /// number, or anything.
    fn value(&mut self) -> u32 {
        match self.of(8) {
            0..=2 => SRAM_BASE + 0x4000 + (self.of(0x4000) & !3),
            3 => SRAM_BASE + 0x4000 + self.of(0x4000),
            4 => 0x400 + self.of(0x8000),
            5 => self.of(40),
            6 => [0, 1, 31, 32, 33, 0x7FFF_FFFF, 0x8000_0000, u32::MAX][self.of(8) as usize],
            _ => self.next(),
        }
    }
}

/// Where the instructions under test begin, past the vectors.
const CODE: u32 = 0x400;

fn pair(code: &[u16]) -> (Machine, Machine) {
    let mut image = vec![0u8; CODE as usize + 2 * code.len() + 64];
    // Every fault, and everything else, goes to a loop at 0x200.
    for vector in image[..0x200].chunks_mut(4) {
        vector.copy_from_slice(&0x201u32.to_le_bytes());
    }
    image[..4].copy_from_slice(&(SRAM_BASE + 0x3000).to_le_bytes());
    image[0x200..0x202].copy_from_slice(&0xE7FEu16.to_le_bytes());
    for (i, halfword) in code.iter().enumerate() {
        image[CODE as usize + 2 * i..][..2].copy_from_slice(&halfword.to_le_bytes());
    }
    let machine = |stepwise| {
        let mut m = Machine::from_image(PEBBLE, &image).unwrap();
        let mut random = Random(99);
        m.bus.rams[0].bytes.iter_mut().for_each(|b| *b = random.next() as u8);
        m.stepwise = stepwise;
        m
    };
    (machine(false), machine(true))
}

fn state(m: &Machine) -> (Cpu, u64, u64, u64, usize) {
    (m.cpu.clone(), m.cycles, m.time, m.retired, m.events.len())
}

/// Runs `count` instructions from `pc` on both, from the same random state,
/// and says how they differ.
fn both(fast: &mut Machine, slow: &mut Machine, random: &mut Random, pc: u32, itstate: u8, count: u64) -> Result<(), String> {
    let mut cpu = Cpu { pc, t: true, itstate, ..Cpu::default() };
    cpu.r.iter_mut().for_each(|r| *r = random.value());
    cpu.msp = SRAM_BASE + 0x4000 + (random.of(0x3000) & !3);
    cpu.psp = SRAM_BASE + 0x4000 + (random.of(0x3000) & !3);
    let flags = random.next();
    (cpu.n, cpu.z, cpu.c, cpu.v, cpu.q) = (flags & 1 != 0, flags & 2 != 0, flags & 4 != 0, flags & 8 != 0, flags & 16 != 0);
    if flags & 0x60 == 0 {
        cpu.mode = Mode::Handler;
        cpu.ipsr = 14;
    } else {
        cpu.spsel = flags & 0x80 != 0;
    }
    if flags & 0x700 == 0 {
        cpu.msplim = cpu.msp - 16;
        cpu.psplim = cpu.psp;
    }
    for m in [&mut *fast, &mut *slow] {
        m.reset().unwrap();
        m.events.clear();
        m.cpu = cpu.clone();
    }
    let ends = [&mut *fast, &mut *slow].map(|m| format!("{:?}", m.run_until(u64::MAX, count)));
    if ends[0] != ends[1] || state(fast) != state(slow) || fast.events.iter().zip(&slow.events).any(|(a, b)| format!("{a:?}") != format!("{b:?}")) {
        return Err(format!("from {cpu:x?}\nfast {} {:x?}\nslow {} {:x?}", ends[0], state(fast), ends[1], state(slow)));
    }
    Ok(())
}

fn memory(fast: &Machine, slow: &Machine) -> Result<(), String> {
    for (a, b) in fast.bus.rams.iter().zip(&slow.bus.rams).filter(|(a, _)| a.bytes.len() <= 1 << 20) {
        if let Some(at) = a.bytes.iter().zip(&b.bytes).position(|(a, b)| a != b) {
            return Err(format!("0x{:08x} is {:02x}, and stepwise {:02x}", a.base + at as u32, a.bytes[at], b.bytes[at]));
        }
    }
    // Who wrote what, of all of them.
    let marks = |m: &Machine| -> Vec<_> {
        let written = m.bus.written_since(0, 4).into_iter();
        written.map(|(ram, word, _)| (m.bus.rams[ram].base + 4 * word, m.bus.rams[ram].marks.get(word as usize))).collect()
    };
    let (a, b) = (marks(fast), marks(slow));
    if let Some(at) = (0..a.len().max(b.len())).find(|&at| a.get(at) != b.get(at)) {
        return Err(format!("marked {:x?}, and stepwise {:x?}", a.get(at), b.get(at)));
    }
    Ok(())
}

/// Each case's code, a slot apart, run from a few states each.
fn compare(cases: &[[u16; 4]], itstates: &[u8], states: usize, seed: u64) -> f64 {
    let code: Vec<u16> = cases.iter().flatten().copied().collect();
    let (mut fast, mut slow) = pair(&code);
    let mut random = Random(seed);
    let mut differ = Vec::new();
    let mut last = 0;
    for (n, case) in cases.iter().enumerate() {
        for _ in 0..states {
            let it = itstates[random.of(itstates.len() as u32) as usize];
            if let Err(why) = both(&mut fast, &mut slow, &mut random, CODE + 8 * n as u32, it, 1) {
                differ.push(format!("{case:04x?} in IT state {it:02x}: {why}"));
            }
        }
        if n % 1024 == 1023 || n + 1 == cases.len() {
            if let Err(why) = memory(&fast, &slow) {
                differ.push(format!("somewhere in {:04x?} to {case:04x?}: {why}", cases[last]));
            }
            last = n + 1;
        }
        assert!(differ.len() < 4, "{}", differ.join("\n\n"));
    }
    assert!(differ.is_empty(), "{}", differ.join("\n\n"));
    assert_eq!(slow.sprinted, 0);
    fast.sprinted as f64 / fast.retired as f64
}

const NOP: u16 = 0xBF00;

#[test]
fn every_16_bit_instruction_does_the_same() {
    let cases: Vec<[u16; 4]> = (0..0xE800).map(|i| [i, NOP, NOP, NOP]).collect();
    let sprinted = compare(&cases, &[0], 6, 1);
    assert!(sprinted > 0.6, "only {sprinted:.2} of them ran in the fast lane");
}

#[test]
fn every_16_bit_instruction_does_the_same_in_an_it_block() {
    let cases: Vec<[u16; 4]> = (0..0xE800).map(|i| [i, NOP, NOP, NOP]).collect();
    compare(&cases, &[0x08, 0x18, 0x24, 0x3C, 0xA8, 0xB2, 0xC4, 0xD8, 0xE8], 6, 2);
}

/// Random ones, of the groups compiled code uses more than of the rest.
fn wide(random: &mut Random, n: usize) -> Vec<[u16; 4]> {
    let groups: [(u16, u16); 9] =
        [(0xE800, 0x07FF), (0xE800, 0x01FF), (0xEA00, 0x01FF), (0xF000, 0x07FF), (0xF000, 0x07FF), (0xF800, 0x01FF), (0xF800, 0x01FF), (0xFA00, 0x01FF), (0xF000, 0x0FFF)];
    (0..n)
        .map(|_| {
            let (base, mask) = groups[random.of(9) as usize];
            let mut second = random.next() as u16;
            if random.of(4) == 0 {
                second &= 0xFFF; // where a zero field means something of its own
            }
            if random.of(6) == 0 {
                second &= 0xF0FF;
            }
            if random.of(4) == 0 {
                second |= 0xF000;
            }
            [base | random.next() as u16 & mask, second, NOP, NOP]
        })
        .collect()
}

#[test]
fn wide_instructions_do_the_same() {
    let cases = wide(&mut Random(3), 120_000);
    let sprinted = compare(&cases, &[0], 3, 4);
    assert!(sprinted > 0.15, "only {sprinted:.2} of them ran in the fast lane");
}

#[test]
fn wide_instructions_do_the_same_in_an_it_block() {
    compare(&wide(&mut Random(5), 60_000), &[0x08, 0x18, 0x24, 0x3C, 0xA8, 0xB2, 0xC4, 0xD8, 0xE8], 3, 6);
}

/// Runs of instructions, with the flags, the registers and the IT blocks of
/// each the next one's, cut short at every length: ends in the middle of a
/// block, at a page's end, and at a loop's head among them.
#[test]
fn runs_of_instructions_do_the_same() {
    let mut random = Random(7);
    let mut code = Vec::new();
    while code.len() < 40_000 {
        match random.of(10) {
            0..=1 => code.extend(&wide(&mut random, 1)[0][..2]),
            2 => code.push(0xBF00 | random.next() as u16 & 0xFF),
            // Short branches back and forth.
            3 => code.push(0xD000 | (random.of(14) as u16) << 8 | (random.of(24) as u16).wrapping_sub(12) & 0xFF),
            _ => code.push(random.next() as u16 % 0xB800),
        }
    }
    let (mut fast, mut slow) = pair(&code);
    for n in 0..60_000 {
        let pc = CODE + 2 * random.of(code.len() as u32);
        let count = 1 + u64::from(random.of(60));
        both(&mut fast, &mut slow, &mut random, pc, 0, count).unwrap_or_else(|why| panic!("run {n}, {count} from 0x{pc:08x}: {why}"));
        if n % 2000 == 0 {
            memory(&fast, &slow).unwrap_or_else(|why| panic!("by run {n}: {why}"));
        }
    }
    memory(&fast, &slow).unwrap();
}
