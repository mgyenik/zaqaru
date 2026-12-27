//! The fast lane: code in flash, decoded once and run in a tight loop.
//!
//! The run loop in [`crate::Machine`] asks before every instruction whether
//! anything is pending or due, then fetches, checks and decodes it from its
//! bits. On a machine whose instructions each take one cycle — the Pebble
//! Round 2's, and the emulator board's, neither of which has wait states
//! here — all of that has one answer from one event to the next: nothing
//! becomes pending but by a store to a peripheral, a special instruction or
//! a timed event, and it is known when the next of those is due. So
//! [`Machine::sprint`] works out how many instructions fit before then, and
//! runs that many from [`Op`]s, which a page of flash is decoded into the
//! first time anything runs from it.
//!
//! It knows the instructions compiled code is mostly made of, and memory:
//! flash and RAM. At anything else — another instruction, a peripheral, an
//! access the MPU refuses, an unaligned one, an exception's return — it
//! stops *before* the instruction, having changed nothing of it, and the
//! run loop executes that one as it always has. So this file never decides
//! what a fault is, and is never the only place an instruction is
//! described: `tests/sprint.rs` runs every encoding both ways from the same
//! state and compares the machines.

use crate::bus::{Ram, write_stamp};
use crate::exec::{Shift, add_with_carry, shift_c};
use crate::part::Family;
use crate::state::{Core, Mode};
use crate::thumb2::{decode_imm_shift, thumb_expand_imm_c};
use crate::{Access, GRANTS, Grant, Machine};

/// Bytes of flash decoded at once.
const PAGE: usize = 1024;
const OPS: usize = PAGE / 2;

/// Set in [`Op::a`] when the instruction is four bytes long.
const WIDE: u8 = 0x80;

/// What to do with the carry when an immediate sets the flags: its own
/// rotation decided it when it was decoded.
const CARRY_KEPT: u8 = 0;
const CARRY_CLEAR: u8 = 1;
const CARRY_SET: u8 = 2;

/// What an [`Op`] does. A name ending in `S` sets the flags.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum K {
    /// Not known here: the run loop's.
    Slow,
    Nop,
    MovI, MovIS, MovR, MovRS, MvnR, MvnRS,
    AddI, AddIS, AddR, AddRS, SubIS, SubR, SubRS, RsbI, RsbIS,
    AdcR, AdcRS, SbcR, SbcRS,
    CmpI, CmpR, CmnR,
    AndI, AndIS, OrrI, OrrIS, EorI, EorIS, TstI,
    AndR, AndRS, OrrR, OrrRS, EorR, EorRS, BicR, BicRS, TstR,
    /// With a second operand shifted: `i` is the shift's kind and amount.
    AddX, SubX, RsbX, AndX, OrrX, EorX, BicX, MvnX, CmpX,
    LslI, LslIS, LsrI, LsrIS, AsrI, AsrIS,
    /// Shifted by a register: `i` is the shift's kind.
    ShiftR, ShiftRS,
    SxtB, SxtH, UxtB, UxtH, ExtendAdd, Rev, Rev16, Clz,
    MovT, Ubfx, Sbfx, Bfi,
    Mul, MulS, Mla, Mls, Smull, Umull, Smlal, Umlal,
    /// The stack pointer moved by `i`.
    SpI,
    /// Loads from register `b` and `i`; then register `b` and `c` shifted
    /// by `i`; then the ones that write `b` back, before and after.
    LdrI, LdrhI, LdrbI, LdrshI, LdrsbI,
    LdrR, LdrhR, LdrbR, LdrshR, LdrsbR,
    LdrPre, LdrhPre, LdrbPre, LdrPost, LdrhPost, LdrbPost,
    /// From the address `i`.
    LdrL,
    StrI, StrhI, StrbI, StrR, StrhR, StrbR,
    StrPre, StrhPre, StrbPre, StrPost, StrhPost, StrbPost,
    Ldrd, Strd,
    /// Registers `i & 0xFFFF` from or to `b` up, or down for `Stmdb`;
    /// written back if `c`.
    Ldm, Stm, Stmdb,
    B, Beq, Bne, Bcs, Bcc, Bmi, Bpl, Bhi, Bls, Bge, Blt, Bgt, Ble, Bcond,
    Cbz, Cbnz, Bl, Bx, Blx, Tbb, Tbh,
    /// The IT state `i`, for the instructions after.
    It,
}

/// An instruction, decoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Op {
    k: K,
    /// The destination, or what is stored; and [`WIDE`].
    a: u8,
    b: u8,
    c: u8,
    i: u32,
}

const SLOW: Op = Op { k: K::Slow, a: 0, b: 0, c: 0, i: 0 };

/// A page of flash, decoded.
struct Page {
    /// What each halfword is the start of; and, inside an IT block, where
    /// the 16-bit instructions leave the flags alone. The second is decoded
    /// when an IT block is first run in the page.
    ops: Box<[Op; OPS]>,
    inside: Option<Box<[Op; OPS]>>,
    /// The context (see [`Grant`]) in which the MPU was found to let the
    /// whole page be executed.
    allowed: Option<u64>,
    /// The context in which it was found not to.
    refused: Option<u64>,
}

/// What the fast lane keeps from one sprint to the next.
#[derive(Default)]
pub(crate) struct Decoded {
    pages: Vec<Option<Page>>,
    /// The loop last seen to go round without storing anything: its head,
    /// how many stores there had been, and the registers and flags then.
    /// One that comes round just the same is waiting for something, and is
    /// [`Machine::spin`]'s.
    head: u32,
    stores: u64,
    seen: [u32; 16],
    flags: u32,
}

impl Decoded {
    /// Flash bytes `from..to` have changed.
    pub(crate) fn forget(&mut self, from: usize, to: usize) {
        // An instruction may begin two bytes before the page it ends in,
        // but is then not decoded (see `decode_page`).
        for page in from / PAGE..=to.saturating_sub(1) / PAGE {
            if let Some(page) = self.pages.get_mut(page) {
                *page = None;
            }
        }
    }
}

/// How a sprint ended.
pub(crate) enum Sprint {
    /// At an instruction the run loop is to execute, with nothing due.
    Slow,
    /// Something may be due, or the time is up: the run loop is to look.
    Look,
    /// At a loop's head, from its branch, just as it was the last time.
    Looped(u32, u32),
}

fn sext(value: u32, bits: u32) -> u32 {
    ((value << (32 - bits)) as i32 >> (32 - bits)) as u32
}

/// A whole page. An instruction that goes on into the next page is left to
/// the run loop, so that a page's ops are of its own bytes alone.
fn decode_page(flash: &[u8], page: usize, base: u32, inside: bool) -> Box<[Op; OPS]> {
    let from = page * PAGE;
    let half = |n: usize| flash.get(from + 2 * n..from + 2 * n + 2).map(|b| u32::from(u16::from_le_bytes([b[0], b[1]])));
    let mut ops = Box::new([SLOW; OPS]);
    for n in 0..OPS {
        let Some(first) = half(n) else { break };
        let pc = base + (from + 2 * n) as u32;
        ops[n] = if first >> 11 < 0b11101 {
            decode16(first, pc, inside)
        } else if let (true, Some(second)) = (n + 1 < OPS, half(n + 1)) {
            let op = decode32(first, second, pc, inside);
            Op { a: op.a | WIDE, ..op }
        } else {
            SLOW
        };
    }
    ops
}

fn op(k: K, a: u32, b: u32, c: u32, i: u32) -> Op {
    Op { k, a: a as u8, b: b as u8, c: c as u8, i }
}

fn decode16(i: u32, pc: u32, inside: bool) -> Op {
    let low = |shift: u32| i >> shift & 7;
    // Inside an IT block the flags are left alone, but by the compares.
    let s = |plain: K, sets: K| if inside { plain } else { sets };
    let imm8 = i & 0xFF;
    let imm5 = i >> 6 & 31;
    let aligned = pc.wrapping_add(4) & !3;
    match i >> 10 {
        0b000000..=0b000001 => match imm5 {
            0 => op(s(K::MovR, K::MovRS), low(0), low(3), 0, 0),
            n => op(s(K::LslI, K::LslIS), low(0), low(3), 0, n),
        },
        // An amount of 32, encoded as 0, is the run loop's.
        0b000010..=0b000011 if imm5 != 0 => op(s(K::LsrI, K::LsrIS), low(0), low(3), 0, imm5),
        0b000100..=0b000101 if imm5 != 0 => op(s(K::AsrI, K::AsrIS), low(0), low(3), 0, imm5),
        0b000110 if i & 1 << 9 == 0 => op(s(K::AddR, K::AddRS), low(0), low(3), low(6), 0),
        0b000110 => op(s(K::SubR, K::SubRS), low(0), low(3), low(6), 0),
        0b000111 if i & 1 << 9 == 0 => op(s(K::AddI, K::AddIS), low(0), low(3), 0, low(6)),
        0b000111 => subtract(!inside, low(0), low(3), low(6)),
        0b001000..=0b001001 => op(s(K::MovI, K::MovIS), low(8), 0, u32::from(CARRY_KEPT), imm8),
        0b001010..=0b001011 => op(K::CmpI, 0, low(8), 0, imm8),
        0b001100..=0b001101 => op(s(K::AddI, K::AddIS), low(8), low(8), 0, imm8),
        0b001110..=0b001111 => subtract(!inside, low(8), low(8), imm8),
        0b010000 => {
            let (dn, m) = (low(0), low(3));
            match i >> 6 & 0xF {
                0x0 => op(s(K::AndR, K::AndRS), dn, dn, m, 0),
                0x1 => op(s(K::EorR, K::EorRS), dn, dn, m, 0),
                0x2 => op(s(K::ShiftR, K::ShiftRS), dn, dn, m, 0),
                0x3 => op(s(K::ShiftR, K::ShiftRS), dn, dn, m, 1),
                0x4 => op(s(K::ShiftR, K::ShiftRS), dn, dn, m, 2),
                0x5 => op(s(K::AdcR, K::AdcRS), dn, dn, m, 0),
                0x6 => op(s(K::SbcR, K::SbcRS), dn, dn, m, 0),
                0x7 => op(s(K::ShiftR, K::ShiftRS), dn, dn, m, 3),
                0x8 => op(K::TstR, 0, dn, m, 0),
                0x9 => op(s(K::RsbI, K::RsbIS), dn, m, 0, 0),
                0xA => op(K::CmpR, 0, dn, m, 0),
                0xB => op(K::CmnR, 0, dn, m, 0),
                0xC => op(s(K::OrrR, K::OrrRS), dn, dn, m, 0),
                0xD => op(s(K::Mul, K::MulS), dn, dn, m, 0),
                0xE => op(s(K::BicR, K::BicRS), dn, dn, m, 0),
                _ => op(s(K::MvnR, K::MvnRS), dn, m, 0, 0),
            }
        }
        0b010001 => {
            let m = i >> 3 & 0xF;
            let dn = i >> 4 & 8 | i & 7;
            match i >> 8 & 3 {
                // The pc read as an operand, and the sp written, are the
                // run loop's; so is a branch by ADD or MOV.
                _ if m == 15 => SLOW,
                0 if dn != 13 && dn != 15 => op(K::AddR, dn, dn, m, 0),
                1 if dn != 15 => op(K::CmpR, 0, dn, m, 0),
                2 if dn != 13 && dn != 15 => op(K::MovR, dn, m, 0, 0),
                3 if i & 1 << 7 != 0 => op(K::Blx, 0, m, 0, 0),
                3 => op(K::Bx, 0, m, 0, 0),
                _ => SLOW,
            }
        }
        0b010010 | 0b010011 => op(K::LdrL, low(8), 0, 0, aligned.wrapping_add(imm8 << 2)),
        0b010100..=0b010111 => {
            let k = [K::StrR, K::StrhR, K::StrbR, K::LdrsbR, K::LdrR, K::LdrhR, K::LdrbR, K::LdrshR][(i >> 9 & 7) as usize];
            op(k, low(0), low(3), low(6), 0)
        }
        0b011000 | 0b011001 => op(K::StrI, low(0), low(3), 0, imm5 << 2),
        0b011010 | 0b011011 => op(K::LdrI, low(0), low(3), 0, imm5 << 2),
        0b011100 | 0b011101 => op(K::StrbI, low(0), low(3), 0, imm5),
        0b011110 | 0b011111 => op(K::LdrbI, low(0), low(3), 0, imm5),
        0b100000 | 0b100001 => op(K::StrhI, low(0), low(3), 0, imm5 << 1),
        0b100010 | 0b100011 => op(K::LdrhI, low(0), low(3), 0, imm5 << 1),
        0b100100 | 0b100101 => op(K::StrI, low(8), 13, 0, imm8 << 2),
        0b100110 | 0b100111 => op(K::LdrI, low(8), 13, 0, imm8 << 2),
        0b101000 | 0b101001 => op(K::MovI, low(8), 0, 0, aligned.wrapping_add(imm8 << 2)),
        0b101010 | 0b101011 => op(K::AddI, low(8), 13, 0, imm8 << 2),
        0b101100..=0b101111 => match i >> 8 & 0xF {
            0b0000 if i & 1 << 7 == 0 => op(K::SpI, 0, 0, 0, (i & 0x7F) << 2),
            0b0000 => op(K::SpI, 0, 0, 0, ((i & 0x7F) << 2).wrapping_neg()),
            0b0010 => op([K::SxtH, K::SxtB, K::UxtH, K::UxtB][(i >> 6 & 3) as usize], low(0), low(3), 0, 0),
            0b0001 | 0b0011 | 0b1001 | 0b1011 if !inside => {
                let target = pc.wrapping_add(4).wrapping_add((i >> 9 & 1) << 6 | (i >> 3 & 0x1F) << 1);
                op(if i & 1 << 11 == 0 { K::Cbz } else { K::Cbnz }, 0, low(0), 0, target)
            }
            0b0100 | 0b0101 if i & 0x1FF != 0 => op(K::Stmdb, 0, 13, 1, imm8 | (i >> 8 & 1) << 14),
            0b1100 | 0b1101 if i & 0x1FF != 0 => op(K::Ldm, 0, 13, 1, imm8 | (i >> 8 & 1) << 15),
            0b1010 if i >> 6 & 3 == 0 => op(K::Rev, low(0), low(3), 0, 0),
            0b1010 if i >> 6 & 3 == 1 => op(K::Rev16, low(0), low(3), 0, 0),
            0b1111 if i & 0xF != 0 => {
                let first = i >> 4 & 0xF;
                if inside || first == 0xF || first == 0xE && (i & 0xF).count_ones() != 1 { SLOW } else { op(K::It, 0, 0, 0, imm8) }
            }
            // The hints, less the one that sleeps.
            0b1111 if i >> 4 & 0xF != 3 => op(K::Nop, 0, 0, 0, 0),
            _ => SLOW,
        },
        0b110000 | 0b110001 if imm8 != 0 => op(K::Stm, 0, low(8), 1, imm8),
        // A base that is loaded is not written back.
        0b110010 | 0b110011 if imm8 != 0 => op(K::Ldm, 0, low(8), u32::from(imm8 & 1 << low(8) == 0), imm8),
        0b110100..=0b110111 if !inside => {
            let cond = i >> 8 & 0xF;
            match cond {
                0xE | 0xF => SLOW,
                _ => branch(cond, pc.wrapping_add(4).wrapping_add(sext(imm8, 8) << 1)),
            }
        }
        0b111000 | 0b111001 => op(K::B, 0, 0, 0, pc.wrapping_add(4).wrapping_add(sext(i & 0x7FF, 11) << 1)),
        _ => SLOW,
    }
}

/// `a = b - i`: without the flags, an addition.
fn subtract(sets: bool, a: u32, b: u32, i: u32) -> Op {
    if sets { op(K::SubIS, a, b, 0, i) } else { op(K::AddI, a, b, 0, i.wrapping_neg()) }
}

fn branch(cond: u32, target: u32) -> Op {
    let k = match cond {
        0x0 => K::Beq,
        0x1 => K::Bne,
        0x2 => K::Bcs,
        0x3 => K::Bcc,
        0x4 => K::Bmi,
        0x5 => K::Bpl,
        0x8 => K::Bhi,
        0x9 => K::Bls,
        0xA => K::Bge,
        0xB => K::Blt,
        0xC => K::Bgt,
        0xD => K::Ble,
        _ => K::Bcond,
    };
    op(k, 0, 0, cond, target)
}

fn decode32(hw1: u32, hw2: u32, pc: u32, inside: bool) -> Op {
    let n = hw1 & 0xF;
    let t = hw2 >> 12;
    let d = hw2 >> 8 & 0xF;
    let m = hw2 & 0xF;
    let next = pc.wrapping_add(4);
    // Neither the sp nor the pc: what most instructions may write here.
    let plain = |r: u32| r != 13 && r != 15;
    let imm12 = (hw1 >> 10 & 1) << 11 | (hw2 >> 12 & 7) << 8 | hw2 & 0xFF;
    let imm5 = (hw2 >> 12 & 7) << 2 | hw2 >> 6 & 3;
    let sets = hw1 >> 4 & 1 != 0;
    match hw1 >> 9 & 0x7F {
        // LDM, STM; LDRD, STRD, TBB and TBH.
        0b1110100 if hw1 & 1 << 6 == 0 => {
            let (wback, load, list) = (hw1 >> 5 & 1, sets, hw2);
            if n == 15 || list.count_ones() < 2 || list & 1 << 13 != 0 || wback != 0 && list & 1 << n != 0 {
                return SLOW;
            }
            match (hw1 >> 7 & 3, load) {
                (0b01, true) => op(K::Ldm, 0, n, wback, list),
                (0b01, false) if list & 1 << 15 == 0 => op(K::Stm, 0, n, wback, list),
                (0b10, false) if list & 1 << 15 == 0 => op(K::Stmdb, 0, n, wback, list),
                _ => SLOW,
            }
        }
        0b1110100 => {
            let (index, add, wback, load) = (hw1 >> 8 & 1, hw1 >> 7 & 1, hw1 >> 5 & 1, sets);
            if hw1 & 0xFFF0 == 0xE8D0 && hw2 & 0xFFE0 == 0xF000 && !inside && m != 15 {
                return op(if hw2 & 0x10 == 0 { K::Tbb } else { K::Tbh }, 0, n, m, next);
            }
            if index == 0 || wback != 0 || n == 15 || !plain(t) || !plain(d) || load && t == d {
                return SLOW;
            }
            let offset = (hw2 & 0xFF) << 2;
            op(if load { K::Ldrd } else { K::Strd }, t, n, d, if add != 0 { offset } else { offset.wrapping_neg() })
        }
        // Data processing, a shifted register second.
        0b1110101 => shifted_register(hw1, hw2, n, d, m, imm5),
        // Data processing, a modified immediate; a plain one; branches.
        0b1111000 | 0b1111010 if hw2 >> 15 == 0 => modified_immediate(hw1, n, d, imm12),
        0b1111001 | 0b1111011 if hw2 >> 15 == 0 => {
            if !plain(d) {
                // SUB sp, sp, #imm12 and ADD, which make a frame.
                return match hw1 >> 4 & 0x1F {
                    0b00000 if d == 13 && n == 13 => op(K::SpI, 0, 0, 0, imm12),
                    0b01010 if d == 13 && n == 13 => op(K::SpI, 0, 0, 0, imm12.wrapping_neg()),
                    _ => SLOW,
                };
            }
            let imm16 = n << 12 | imm12;
            let base = next & !3;
            let wide = hw2 & 0x1F;
            let reserved = hw1 & 1 << 10 != 0 || hw2 & 1 << 5 != 0;
            match hw1 >> 4 & 0x1F {
                0b00000 if n == 15 => op(K::MovI, d, 0, 0, base.wrapping_add(imm12)),
                0b01010 if n == 15 => op(K::MovI, d, 0, 0, base.wrapping_sub(imm12)),
                0b00000 => op(K::AddI, d, n, 0, imm12),
                0b01010 => op(K::AddI, d, n, 0, imm12.wrapping_neg()),
                0b00100 => op(K::MovI, d, 0, 0, imm16),
                0b01100 => op(K::MovT, d, 0, 0, imm16 << 16),
                _ if reserved => SLOW,
                0b10100 if n != 15 && imm5 + wide < 32 => op(K::Sbfx, d, n, wide + 1, imm5),
                0b11100 if n != 15 && imm5 + wide < 32 => op(K::Ubfx, d, n, wide + 1, imm5),
                // `c` is where the field begins, and `i` its mask in place;
                // with no source, it is cleared.
                0b10110 if wide >= imm5 => {
                    let mask = (((1u64 << (wide - imm5 + 1)) - 1) as u32) << imm5;
                    if n == 15 { op(K::AndI, d, d, 0, !mask) } else { op(K::Bfi, d, n, imm5, mask) }
                }
                _ => SLOW,
            }
        }
        0b1111000..=0b1111011 => {
            let s = hw1 >> 10 & 1;
            let (j1, j2) = (hw2 >> 13 & 1, hw2 >> 11 & 1);
            match hw2 >> 12 & 0b101 {
                _ if inside => SLOW,
                0b000 if hw1 >> 7 & 7 != 0b111 => {
                    let imm = s << 20 | j2 << 19 | j1 << 18 | (hw1 & 0x3F) << 12 | (hw2 & 0x7FF) << 1;
                    branch(hw1 >> 6 & 0xF, next.wrapping_add(sext(imm, 21)))
                }
                0b001 | 0b101 => {
                    let (i1, i2) = (!(j1 ^ s) & 1, !(j2 ^ s) & 1);
                    let imm = s << 24 | i1 << 23 | i2 << 22 | (hw1 & 0x3FF) << 12 | (hw2 & 0x7FF) << 1;
                    op(if hw2 & 1 << 14 != 0 { K::Bl } else { K::B }, 0, 0, 0, next.wrapping_add(sext(imm, 25)))
                }
                _ => SLOW,
            }
        }
        0b1111100 => single(hw1, hw2, n, t, m, next),
        0b1111101 => registers(hw1, hw2, n, t, d, m),
        _ => SLOW,
    }
}

fn shifted_register(hw1: u32, hw2: u32, n: u32, d: u32, m: u32, imm5: u32) -> Op {
    let operation = hw1 >> 5 & 0xF;
    let sets = hw1 >> 4 & 1 != 0;
    let (kind, amount) = (hw2 >> 4 & 3, imm5);
    if hw2 >> 15 != 0 || m == 15 || d == 13 || n == 15 && operation != 0b0010 && operation != 0b0011 {
        return SLOW;
    }
    let straight = kind == 0 && amount == 0;
    // Shifts by 32 and through the carry are encoded as no shift at all.
    if !straight && amount == 0 {
        return SLOW;
    }
    let shift = kind | amount << 8;
    let s = |plain: K, set: K| if sets { set } else { plain };
    if d == 15 {
        return match (operation, sets) {
            (0b0000, true) if straight => op(K::TstR, 0, n, m, 0),
            (0b1000, true) if straight => op(K::CmnR, 0, n, m, 0),
            (0b1101, true) if straight => op(K::CmpR, 0, n, m, 0),
            (0b1101, true) => op(K::CmpX, 0, n, m, shift),
            _ => SLOW,
        };
    }
    if operation == 0b0010 && n == 15 {
        return match kind {
            _ if straight => op(s(K::MovR, K::MovRS), d, m, 0, 0),
            0 => op(s(K::LslI, K::LslIS), d, m, 0, amount),
            1 => op(s(K::LsrI, K::LsrIS), d, m, 0, amount),
            2 => op(s(K::AsrI, K::AsrIS), d, m, 0, amount),
            _ => SLOW,
        };
    }
    let negated = operation == 0b0011 && n == 15;
    if straight {
        let k = match operation {
            0b0000 => s(K::AndR, K::AndRS),
            0b0001 => s(K::BicR, K::BicRS),
            0b0010 => s(K::OrrR, K::OrrRS),
            0b0011 if negated => return op(s(K::MvnR, K::MvnRS), d, m, 0, 0),
            0b0100 => s(K::EorR, K::EorRS),
            0b1000 => s(K::AddR, K::AddRS),
            0b1010 => s(K::AdcR, K::AdcRS),
            0b1011 => s(K::SbcR, K::SbcRS),
            0b1101 => s(K::SubR, K::SubRS),
            // RSB is SUB the other way about.
            0b1110 => return op(s(K::SubR, K::SubRS), d, m, n, 0),
            _ => return SLOW,
        };
        return op(k, d, n, m, 0);
    }
    let k = match operation {
        _ if sets => return SLOW,
        0b0000 => K::AndX,
        0b0001 => K::BicX,
        0b0010 => K::OrrX,
        0b0011 if negated => K::MvnX,
        0b0100 => K::EorX,
        0b1000 => K::AddX,
        0b1101 => K::SubX,
        0b1110 => K::RsbX,
        _ => return SLOW,
    };
    op(k, d, if negated { 0 } else { n }, m, shift)
}

fn modified_immediate(hw1: u32, n: u32, d: u32, imm12: u32) -> Op {
    let operation = hw1 >> 5 & 0xF;
    let sets = hw1 >> 4 & 1 != 0;
    // The carry an immediate leaves is its own, or the one there was: it
    // was rotated, or not, whatever the carry.
    let (Some((y, c0)), Some((_, c1))) = (thumb_expand_imm_c(imm12, false), thumb_expand_imm_c(imm12, true)) else { return SLOW };
    let carry = u32::from(if c0 != c1 { CARRY_KEPT } else if c0 { CARRY_SET } else { CARRY_CLEAR });
    if n == 15 && operation != 0b0010 && operation != 0b0011 {
        return SLOW;
    }
    let s = |plain: K, set: K| if sets { set } else { plain };
    if d == 15 {
        return match (operation, sets) {
            (0b0000, true) => op(K::TstI, 0, n, carry, y),
            (0b1101, true) => op(K::CmpI, 0, n, 0, y),
            _ => SLOW,
        };
    }
    if d == 13 {
        return match (operation, sets) {
            (0b1000, false) if n == 13 => op(K::SpI, 0, 0, 0, y),
            (0b1101, false) if n == 13 => op(K::SpI, 0, 0, 0, y.wrapping_neg()),
            _ => SLOW,
        };
    }
    match operation {
        0b0000 => op(s(K::AndI, K::AndIS), d, n, carry, y),
        0b0001 => op(s(K::AndI, K::AndIS), d, n, carry, !y),
        0b0010 if n == 15 => op(s(K::MovI, K::MovIS), d, 0, carry, y),
        0b0010 => op(s(K::OrrI, K::OrrIS), d, n, carry, y),
        0b0011 if n == 15 => op(s(K::MovI, K::MovIS), d, 0, carry, !y),
        0b0011 => op(s(K::OrrI, K::OrrIS), d, n, carry, !y),
        0b0100 => op(s(K::EorI, K::EorIS), d, n, carry, y),
        0b1000 => op(s(K::AddI, K::AddIS), d, n, 0, y),
        0b1101 => subtract(sets, d, n, y),
        0b1110 => op(s(K::RsbI, K::RsbIS), d, n, 0, y),
        _ => SLOW,
    }
}

/// A5.3.7 to A5.3.10: loads and stores of one register.
fn single(hw1: u32, hw2: u32, n: u32, t: u32, m: u32, next: u32) -> Op {
    let load = hw1 >> 4 & 1 != 0;
    let signed = hw1 >> 8 & 1 != 0;
    let size = (hw1 >> 5 & 3) as usize;
    if size == 3 || signed && (size == 2 || !load) {
        return SLOW;
    }
    // `ldr pc, [sp], #4` is a pop of the pc alone.
    if hw1 == 0xF85D && hw2 == 0xFB04 {
        return op(K::Ldm, 0, 13, 1, 1 << 15);
    }
    if t == 13 || t == 15 {
        return SLOW;
    }
    // Which of the byte's, halfword's and word's.
    let of = |kinds: [K; 3]| kinds[size];
    let offset = |k: [K; 3], signed_k: [K; 2]| if signed { signed_k[size] } else { of(k) };
    if n == 15 {
        let base = next & !3;
        let addr = if hw1 >> 7 & 1 != 0 { base.wrapping_add(hw2 & 0xFFF) } else { base.wrapping_sub(hw2 & 0xFFF) };
        return if load && size == 2 { op(K::LdrL, t, 0, 0, addr) } else { SLOW };
    }
    let loads = [K::LdrbI, K::LdrhI, K::LdrI];
    let stores = [K::StrbI, K::StrhI, K::StrI];
    if hw1 >> 7 & 1 != 0 {
        return op(offset(if load { loads } else { stores }, [K::LdrsbI, K::LdrshI]), t, n, 0, hw2 & 0xFFF);
    }
    if hw2 >> 6 & 0x3F == 0 {
        if m == 15 {
            return SLOW;
        }
        let (loads, stores) = ([K::LdrbR, K::LdrhR, K::LdrR], [K::StrbR, K::StrhR, K::StrR]);
        return op(offset(if load { loads } else { stores }, [K::LdrsbR, K::LdrshR]), t, n, m, hw2 >> 4 & 3);
    }
    let imm8 = hw2 & 0xFF;
    match hw2 >> 8 & 0xF {
        0b1100 => op(offset(if load { loads } else { stores }, [K::LdrsbI, K::LdrshI]), t, n, 0, imm8.wrapping_neg()),
        // Written back: not signed, and not over what is transferred.
        puw if puw & 0b1001 == 0b1001 && !signed && t != n => {
            let moved = if puw & 0b0010 != 0 { imm8 } else { imm8.wrapping_neg() };
            let k = match (load, puw & 0b0100 != 0) {
                (true, true) => [K::LdrbPre, K::LdrhPre, K::LdrPre],
                (true, false) => [K::LdrbPost, K::LdrhPost, K::LdrPost],
                (false, true) => [K::StrbPre, K::StrhPre, K::StrPre],
                (false, false) => [K::StrbPost, K::StrhPost, K::StrPost],
            };
            op(of(k), t, n, 0, moved)
        }
        _ => SLOW,
    }
}

/// A5.3.12 to A5.3.16: shifts by registers, extends, multiplies.
fn registers(hw1: u32, hw2: u32, n: u32, t: u32, d: u32, m: u32) -> Op {
    let plain = |r: u32| r != 13 && r != 15;
    let op1 = hw1 >> 4 & 0xF;
    let op2 = hw2 >> 4 & 0xF;
    if !plain(d) || m == 15 {
        return SLOW;
    }
    if hw1 >> 8 & 1 == 0 {
        return match (op1, op2) {
            _ if t != 15 => SLOW,
            (0..=7, 0) if n != 15 => op(if op1 & 1 != 0 { K::ShiftRS } else { K::ShiftR }, d, n, m, op1 >> 1),
            (0 | 1 | 4 | 5, 8..=11) => {
                let straight = op2 == 8 && n == 15;
                match op1 {
                    0 if straight => op(K::SxtH, d, m, 0, 0),
                    1 if straight => op(K::UxtH, d, m, 0, 0),
                    4 if straight => op(K::SxtB, d, m, 0, 0),
                    5 if straight => op(K::UxtB, d, m, 0, 0),
                    // `i` is which extend, how far to rotate first, and
                    // whether there is nothing to add.
                    _ => op(K::ExtendAdd, d, if n == 15 { 0 } else { n }, m, op1 | 8 * (op2 & 3) << 8 | u32::from(n == 15) << 16),
                }
            }
            (0b1001, 0b1000) if n != 15 => op(K::Rev, d, m, 0, 0),
            (0b1001, 0b1001) if n != 15 => op(K::Rev16, d, m, 0, 0),
            (0b1011, 0b1000) if n != 15 => op(K::Clz, d, m, 0, 0),
            _ => SLOW,
        };
    }
    if n == 15 {
        return SLOW;
    }
    match (op1, op2) {
        (0b0000, 0b0000) if t == 15 => op(K::Mul, d, n, m, 0),
        (0b0000, 0b0000) => op(K::Mla, d, n, m, t),
        (0b0000, 0b0001) if t != 15 => op(K::Mls, d, n, m, t),
        // `a` is the low word's register and `i` the high's.
        _ if !plain(t) || t == d => SLOW,
        (0b1000, 0b0000) => op(K::Smull, t, n, m, d),
        (0b1010, 0b0000) => op(K::Umull, t, n, m, d),
        (0b1100, 0b0000) => op(K::Smlal, t, n, m, d),
        (0b1110, 0b0000) => op(K::Umlal, t, n, m, d),
        _ => SLOW,
    }
}

/// Memory as a sprint reaches it: what the machine's `load` and `store` do
/// for flash and RAM, and `None` for anything else.
struct Memory<'a> {
    flash: &'a [u8],
    flash_base: u32,
    sram: &'a mut Ram,
    rest: &'a mut [Ram],
    /// The chip gives its outside memories second addresses.
    aliased: bool,
    granted: &'a mut [[Grant; GRANTS]; 3],
    mpu: &'a crate::scs::Mpu,
    context: u64,
    privileged: bool,
    negative: bool,
}

impl Memory<'_> {
    #[inline(always)]
    fn permits(&mut self, addr: u32, access: Access) -> bool {
        let granule = addr >> 5;
        let grant = &self.granted[access as usize][granule as usize % GRANTS];
        grant.granule == granule && grant.context == self.context || self.decides(addr, access)
    }

    /// As `Machine::decides`.
    #[cold]
    #[inline(never)]
    fn decides(&mut self, addr: u32, access: Access) -> bool {
        let granule = addr >> 5;
        let allowed = self.mpu.permits(addr, access, self.privileged, self.negative);
        if allowed {
            self.granted[access as usize][granule as usize % GRANTS] = Grant { granule, context: self.context };
        }
        allowed
    }

    #[inline(always)]
    fn canonical(&self, addr: u32) -> u32 {
        if self.aliased { crate::sf32::canonical(addr) } else { addr }
    }

    /// `N` bytes at `addr`, if they are memory's, aligned and allowed.
    #[inline(always)]
    fn read<const N: usize>(&mut self, addr: u32) -> Option<[u8; N]> {
        if addr as usize & (N - 1) != 0 || !self.permits(addr, Access::Read) {
            return None;
        }
        let at = addr.wrapping_sub(self.sram.base) as usize;
        if let Some(bytes) = self.sram.bytes.get(at..at.wrapping_add(N)) {
            return bytes.try_into().ok();
        }
        self.read_outside(addr)
    }

    #[inline(always)]
    fn read_outside<const N: usize>(&self, addr: u32) -> Option<[u8; N]> {
        let addr = self.canonical(addr);
        let at = addr.wrapping_sub(self.flash_base) as usize;
        if let Some(bytes) = self.flash.get(at..at.wrapping_add(N)) {
            return bytes.try_into().ok();
        }
        self.rest.iter().find_map(|ram| {
            let at = addr.wrapping_sub(ram.base) as usize;
            ram.bytes.get(at..at.wrapping_add(N))?.try_into().ok()
        })
    }

    #[inline(always)]
    fn word(&mut self, addr: u32) -> Option<u32> {
        self.read::<4>(addr).map(u32::from_le_bytes)
    }

    /// The RAM a store of `N` bytes at `addr` goes to, and where in it.
    #[inline(always)]
    fn place<const N: usize>(&mut self, addr: u32) -> Option<(&mut Ram, usize)> {
        if addr as usize & (N - 1) != 0 || !self.permits(addr, Access::Write) {
            return None;
        }
        let at = addr.wrapping_sub(self.sram.base) as usize;
        if at < self.sram.bytes.len() {
            return Some((&mut *self.sram, at));
        }
        let addr = self.canonical(addr);
        self.rest.iter_mut().find_map(|ram| {
            let at = addr.wrapping_sub(ram.base) as usize;
            (at < ram.bytes.len()).then_some((ram, at))
        })
    }

    #[inline(always)]
    fn write<const N: usize>(&mut self, addr: u32, value: [u8; N], stamp: u64, writer: u32) -> Option<()> {
        let (ram, at) = self.place::<N>(addr)?;
        ram.bytes.get_mut(at..at + N)?.copy_from_slice(&value);
        ram.mark(at, N, stamp, writer);
        Some(())
    }

    /// Whether `words` words at `addr` can all be read, or written: known
    /// before any is, so that an instruction which moves several is done
    /// whole here or not at all.
    fn all(&mut self, addr: u32, words: u32, access: Access) -> bool {
        if addr & 3 != 0 || words == 0 {
            return false;
        }
        let last = addr.wrapping_add(4 * words - 1);
        if last < addr {
            return false;
        }
        let at = addr.wrapping_sub(self.sram.base) as usize;
        if at >= self.sram.bytes.len() || at + 4 * words as usize > self.sram.bytes.len() {
            let addr = self.canonical(addr);
            let fits = |base: u32, len: usize| {
                let at = addr.wrapping_sub(base) as usize;
                at < len && at + 4 * words as usize <= len
            };
            let flash = access == Access::Read && fits(self.flash_base, self.flash.len());
            if !flash && !self.rest.iter().any(|ram| fits(ram.base, ram.bytes.len())) {
                return false;
            }
        }
        (addr >> 5..=last >> 5).all(|granule| self.permits((granule << 5).max(addr), access))
    }
}

impl Machine {
    /// Whether nothing is asking to see each instruction, and each takes
    /// one cycle.
    fn sprints(&self) -> bool {
        matches!(self.part.family, Family::Sf32 | Family::Pebble)
            && self.core != Core::CortexM0Plus
            && self.cpu.t
            && self.provenance.is_none()
            && self.bus.watch.is_none()
            && self.breakpoints.is_empty()
            && !self.debug.breaking
            && !self.stepwise
    }

    /// Runs instructions until something may be due, or one is not for
    /// here. To be asked only when the run loop would go on to execute the
    /// instruction at the pc.
    pub(crate) fn sprint(&mut self, until: u64, last: u64) -> Sprint {
        if !self.sprints() {
            return Sprint::Slow;
        }
        if let Some((from, to)) = self.bus.soc.take_reflashed() {
            self.decoded.forget(from, to);
        }
        // The first instruction to end at or after the next event is the
        // last that may run before the run loop looks.
        let budget = (self.tick_due.min(until).saturating_sub(self.time)).div_ceil(self.period).min(last - self.retired);
        let negative = self.priority < 0;
        let privileged = self.cpu.privileged();
        let context = u64::from(self.bus.scs.mpu.epoch) << 2 | u64::from(negative) << 1 | u64::from(privileged);
        let handler = self.cpu.mode == Mode::Handler;
        let limit = self.cpu.sp_limit();
        let flash_base = self.bus.flash_base;
        let (began, period) = (self.time, self.period);

        let mut r = [0u32; 16];
        r[..15].copy_from_slice(&self.cpu.r);
        r[13] = self.cpu.sp();
        let mut pc = self.cpu.pc;
        // N is the top bit of `n`, and Z whether `z` is zero.
        let mut n = u32::from(self.cpu.n) << 31;
        let mut z = u32::from(!self.cpu.z);
        let mut c = self.cpu.c;
        let mut v = self.cpu.v;
        let mut it = self.cpu.itstate;
        let mut stores = self.stores;
        let mut done = 0u64;
        // The stamp a store leaves, and the instruction it is good until.
        let (mut stamp, mut stamped) = (0u64, 0u64);

        let decoded = &mut *self.decoded;
        if decoded.pages.is_empty() {
            decoded.pages.resize_with(self.bus.flash.len().div_ceil(PAGE), || None);
        }
        let (sram, rest) = self.bus.rams.split_first_mut().expect("the machine has RAM");
        let mut memory = Memory {
            flash: &self.bus.flash,
            flash_base,
            sram,
            rest,
            aliased: self.part.family == Family::Sf32,
            granted: &mut self.granted,
            mpu: &self.bus.scs.mpu,
            context,
            privileged,
            negative,
        };

        let ended = 'pages: loop {
            // The page the pc is in: decoded, and all of it executable.
            let offset = pc.wrapping_sub(flash_base) as usize;
            let number = offset / PAGE;
            let Some(slot) = decoded.pages.get_mut(number) else { break Sprint::Slow };
            let page = slot.get_or_insert_with(|| Page { ops: decode_page(memory.flash, number, flash_base, false), inside: None, allowed: None, refused: None });
            let base = flash_base + (number * PAGE) as u32;
            if page.allowed != Some(context) {
                if page.refused == Some(context) {
                    break Sprint::Slow;
                }
                let allowed = (0..PAGE as u32 / 32).all(|granule| memory.mpu.permits(base + 32 * granule, Access::Execute, privileged, negative));
                if !allowed {
                    page.refused = Some(context);
                    break Sprint::Slow;
                }
                page.allowed = Some(context);
            }
            if it & 0xF != 0 && page.inside.is_none() {
                page.inside = Some(decode_page(memory.flash, number, flash_base, true));
            }
            let (ops, inside) = (&page.ops, &page.inside);

            loop {
                if done >= budget {
                    break 'pages Sprint::Look;
                }
                let at = pc.wrapping_sub(base) as usize;
                if at >= PAGE {
                    continue 'pages;
                }
                let mut op = ops[at / 2 % OPS];
                let before = it;
                if it & 0xF != 0 {
                    let Some(inside) = inside else { continue 'pages };
                    op = inside[at / 2 % OPS];
                    it = if it & 7 == 0 { 0 } else { it & 0xE0 | (it << 1) & 0x1F };
                    if !holds(u32::from(before >> 4), n, z, c, v) {
                        // Skipped, whatever it is — but a breakpoint, which
                        // runs, and one that goes on into the next page.
                        let first = u32::from(u16::from_le_bytes([memory.flash[number * PAGE + at], memory.flash[number * PAGE + at + 1]]));
                        let wide = first >> 11 >= 0b11101;
                        if first & 0xFF00 == 0xBE00 || wide && at + 2 >= PAGE {
                            it = before;
                            break 'pages Sprint::Slow;
                        }
                        pc = pc.wrapping_add(if wide { 4 } else { 2 });
                        done += 1;
                        continue;
                    }
                }
                debug_assert!(at & 1 == 0);

                /// The instruction is the run loop's: nothing of it done.
                macro_rules! slow {
                    () => {{
                        it = before;
                        break 'pages Sprint::Slow;
                    }};
                }
                macro_rules! some {
                    ($e:expr) => {
                        match $e {
                            Some(value) => value,
                            None => slow!(),
                        }
                    };
                }
                let (a, b) = ((op.a & 15) as usize, (op.b & 15) as usize);
                macro_rules! c {
                    () => {
                        r[(op.c & 15) as usize]
                    };
                }
                macro_rules! nz {
                    ($result:expr) => {{
                        let result: u32 = $result;
                        n = result;
                        z = result;
                        result
                    }};
                }
                macro_rules! add {
                    ($x:expr, $y:expr, $carry:expr) => {{
                        let (result, carry, overflow) = add_with_carry($x, $y, $carry);
                        c = carry;
                        v = overflow;
                        nz!(result)
                    }};
                }
                // The two without a carry in, which compiled code is full
                // of, and which need no wider arithmetic.
                macro_rules! sum {
                    ($x:expr, $y:expr) => {{
                        let (x, y): (u32, u32) = ($x, $y);
                        let result = x.wrapping_add(y);
                        c = result < x;
                        v = (!(x ^ y) & (x ^ result)) >> 31 != 0;
                        nz!(result)
                    }};
                }
                macro_rules! difference {
                    ($x:expr, $y:expr) => {{
                        let (x, y): (u32, u32) = ($x, $y);
                        let result = x.wrapping_sub(y);
                        c = x >= y;
                        v = ((x ^ y) & (x ^ result)) >> 31 != 0;
                        nz!(result)
                    }};
                }
                macro_rules! immediate_carry {
                    () => {
                        if op.c != CARRY_KEPT {
                            c = op.c == CARRY_SET;
                        }
                    };
                }
                macro_rules! shifted {
                    () => {{
                        let (shift, amount) = decode_imm_shift(op.i & 3, op.i >> 8);
                        shift_c(shift, c!(), amount, false).0
                    }};
                }
                macro_rules! stamp {
                    () => {{
                        if done >= stamped {
                            let now = began + done * period;
                            stamp = write_stamp(now);
                            stamped = done + (stamp * 1_000_000 - now).div_ceil(period);
                        }
                        stamp
                    }};
                }
                macro_rules! load {
                    ($addr:expr, 4) => {
                        some!(memory.word($addr))
                    };
                    ($addr:expr, 2) => {
                        u32::from(u16::from_le_bytes(some!(memory.read::<2>($addr))))
                    };
                    ($addr:expr, 1) => {
                        u32::from(some!(memory.read::<1>($addr))[0])
                    };
                }
                macro_rules! store {
                    ($addr:expr, 4) => {
                        some!(memory.write::<4>($addr, r[a].to_le_bytes(), stamp!(), pc))
                    };
                    ($addr:expr, 2) => {
                        some!(memory.write::<2>($addr, (r[a] as u16).to_le_bytes(), stamp!(), pc))
                    };
                    ($addr:expr, 1) => {
                        some!(memory.write::<1>($addr, [r[a] as u8], stamp!(), pc))
                    };
                }
                // The base moved, before or after. The stack pointer is
                // kept to words and to its limit.
                macro_rules! moved {
                    () => {{
                        let to = r[b].wrapping_add(op.i);
                        if b == 13 && (to & 3 != 0 || to < limit) {
                            slow!();
                        }
                        to
                    }};
                }
                macro_rules! pre {
                    ($access:ident, $size:tt) => {{
                        let to = moved!();
                        let value = $access!(to, $size);
                        r[b] = to;
                        value
                    }};
                }
                macro_rules! post {
                    ($access:ident, $size:tt) => {{
                        let to = moved!();
                        let value = $access!(r[b], $size);
                        r[b] = to;
                        value
                    }};
                }
                let next = pc.wrapping_add(2 + u32::from(op.a >> 7) * 2);
                let indexed = |r: &[u32; 16]| r[b].wrapping_add(r[(op.c & 15) as usize] << (op.i & 31));
                // A branch to `i`, if taken; and one that goes back, to a
                // loop's head, may be a wait.
                macro_rules! branch {
                    ($taken:expr) => {{
                        if $taken {
                            let from = pc;
                            pc = op.i;
                            done += 1;
                            if pc < from {
                                let flags = n >> 31 | u32::from(z == 0) << 1 | u32::from(c) << 2 | u32::from(v) << 3;
                                if decoded.head != pc || decoded.stores != stores {
                                    decoded.head = pc;
                                    decoded.stores = stores;
                                    decoded.flags = u32::MAX;
                                } else if self.spin.counts > 0 || decoded.flags == flags && decoded.seen == r {
                                    break 'pages Sprint::Looped(pc, from);
                                } else {
                                    decoded.seen = r;
                                    decoded.flags = flags;
                                }
                            }
                            continue;
                        }
                    }};
                }

                match op.k {
                    K::Slow => slow!(),
                    K::Nop => {}
                    K::MovI => r[a] = op.i,
                    K::MovIS => {
                        r[a] = nz!(op.i);
                        immediate_carry!();
                    }
                    K::MovR => r[a] = r[b],
                    K::MovRS => r[a] = nz!(r[b]),
                    K::MvnR => r[a] = !r[b],
                    K::MvnRS => r[a] = nz!(!r[b]),
                    K::AddI => r[a] = r[b].wrapping_add(op.i),
                    K::AddIS => r[a] = sum!(r[b], op.i),
                    K::AddR => r[a] = r[b].wrapping_add(c!()),
                    K::AddRS => r[a] = sum!(r[b], c!()),
                    K::SubIS => r[a] = difference!(r[b], op.i),
                    K::SubR => r[a] = r[b].wrapping_sub(c!()),
                    K::SubRS => r[a] = difference!(r[b], c!()),
                    K::RsbI => r[a] = op.i.wrapping_sub(r[b]),
                    K::RsbIS => r[a] = difference!(op.i, r[b]),
                    K::AdcR => r[a] = add_with_carry(r[b], c!(), c).0,
                    K::AdcRS => r[a] = add!(r[b], c!(), c),
                    K::SbcR => r[a] = add_with_carry(r[b], !c!(), c).0,
                    K::SbcRS => r[a] = add!(r[b], !c!(), c),
                    K::CmpI => {
                        difference!(r[b], op.i);
                    }
                    K::CmpR => {
                        difference!(r[b], c!());
                    }
                    K::CmnR => {
                        sum!(r[b], c!());
                    }
                    K::AndI => r[a] = r[b] & op.i,
                    K::AndIS => {
                        r[a] = nz!(r[b] & op.i);
                        immediate_carry!();
                    }
                    K::OrrI => r[a] = r[b] | op.i,
                    K::OrrIS => {
                        r[a] = nz!(r[b] | op.i);
                        immediate_carry!();
                    }
                    K::EorI => r[a] = r[b] ^ op.i,
                    K::EorIS => {
                        r[a] = nz!(r[b] ^ op.i);
                        immediate_carry!();
                    }
                    K::TstI => {
                        nz!(r[b] & op.i);
                        immediate_carry!();
                    }
                    K::AndR => r[a] = r[b] & c!(),
                    K::AndRS => r[a] = nz!(r[b] & c!()),
                    K::OrrR => r[a] = r[b] | c!(),
                    K::OrrRS => r[a] = nz!(r[b] | c!()),
                    K::EorR => r[a] = r[b] ^ c!(),
                    K::EorRS => r[a] = nz!(r[b] ^ c!()),
                    K::BicR => r[a] = r[b] & !c!(),
                    K::BicRS => r[a] = nz!(r[b] & !c!()),
                    K::TstR => {
                        nz!(r[b] & c!());
                    }
                    K::AddX => r[a] = r[b].wrapping_add(shifted!()),
                    K::SubX => r[a] = r[b].wrapping_sub(shifted!()),
                    K::RsbX => r[a] = shifted!().wrapping_sub(r[b]),
                    K::AndX => r[a] = r[b] & shifted!(),
                    K::OrrX => r[a] = r[b] | shifted!(),
                    K::EorX => r[a] = r[b] ^ shifted!(),
                    K::BicX => r[a] = r[b] & !shifted!(),
                    K::MvnX => r[a] = !shifted!(),
                    K::CmpX => {
                        difference!(r[b], shifted!());
                    }
                    K::LslI => r[a] = r[b] << (op.i & 31),
                    K::LslIS => {
                        c = r[b] >> (32 - (op.i & 31) & 31) & 1 != 0;
                        r[a] = nz!(r[b] << (op.i & 31));
                    }
                    K::LsrI => r[a] = r[b] >> (op.i & 31),
                    K::LsrIS => {
                        c = r[b] >> ((op.i & 31).wrapping_sub(1) & 31) & 1 != 0;
                        r[a] = nz!(r[b] >> (op.i & 31));
                    }
                    K::AsrI => r[a] = ((r[b] as i32) >> (op.i & 31)) as u32,
                    K::AsrIS => {
                        c = r[b] >> ((op.i & 31).wrapping_sub(1) & 31) & 1 != 0;
                        r[a] = nz!(((r[b] as i32) >> (op.i & 31)) as u32);
                    }
                    K::ShiftR => r[a] = shift_c(SHIFTS[(op.i & 3) as usize], r[b], c!() & 0xFF, c).0,
                    K::ShiftRS => {
                        let (result, carry) = shift_c(SHIFTS[(op.i & 3) as usize], r[b], c!() & 0xFF, c);
                        c = carry;
                        r[a] = nz!(result);
                    }
                    K::SxtB => r[a] = r[b] as u8 as i8 as u32,
                    K::SxtH => r[a] = r[b] as u16 as i16 as u32,
                    K::UxtB => r[a] = r[b] & 0xFF,
                    K::UxtH => r[a] = r[b] & 0xFFFF,
                    K::ExtendAdd => {
                        let rotated = c!().rotate_right(op.i >> 8 & 0xFF);
                        let extended = match op.i & 0xFF {
                            0 => rotated as u16 as i16 as u32,
                            1 => rotated & 0xFFFF,
                            4 => rotated as u8 as i8 as u32,
                            _ => rotated & 0xFF,
                        };
                        r[a] = if op.i >> 16 != 0 { extended } else { r[b].wrapping_add(extended) };
                    }
                    K::Rev => r[a] = r[b].swap_bytes(),
                    K::Rev16 => r[a] = (r[b] & 0x00FF_00FF) << 8 | r[b] >> 8 & 0x00FF_00FF,
                    K::Clz => r[a] = r[b].leading_zeros(),
                    K::MovT => r[a] = r[a] & 0xFFFF | op.i,
                    K::Ubfx => r[a] = r[b] << (32 - u32::from(op.c) - op.i & 31) >> (32 - u32::from(op.c) & 31),
                    K::Sbfx => r[a] = ((r[b] << (32 - u32::from(op.c) - op.i & 31)) as i32 >> (32 - u32::from(op.c) & 31)) as u32,
                    K::Bfi => r[a] = r[a] & !op.i | r[b] << (op.c & 31) & op.i,
                    K::Mul => r[a] = r[b].wrapping_mul(c!()),
                    K::MulS => r[a] = nz!(r[b].wrapping_mul(c!())),
                    K::Mla => r[a] = r[(op.i & 15) as usize].wrapping_add(r[b].wrapping_mul(c!())),
                    K::Mls => r[a] = r[(op.i & 15) as usize].wrapping_sub(r[b].wrapping_mul(c!())),
                    K::Smull | K::Umull | K::Smlal | K::Umlal => {
                        let high = (op.i & 15) as usize;
                        let (x, y) = (r[b], c!());
                        let mut wide = match op.k {
                            K::Smull | K::Smlal => (i64::from(x as i32) * i64::from(y as i32)) as u64,
                            _ => u64::from(x) * u64::from(y),
                        };
                        if matches!(op.k, K::Smlal | K::Umlal) {
                            wide = wide.wrapping_add(u64::from(r[high]) << 32 | u64::from(r[a]));
                        }
                        r[a] = wide as u32;
                        r[high] = (wide >> 32) as u32;
                    }
                    K::SpI => {
                        let to = r[13].wrapping_add(op.i) & !3;
                        if to < limit {
                            slow!();
                        }
                        r[13] = to;
                    }
                    K::LdrI => r[a] = load!(r[b].wrapping_add(op.i), 4),
                    K::LdrhI => r[a] = load!(r[b].wrapping_add(op.i), 2),
                    K::LdrbI => r[a] = load!(r[b].wrapping_add(op.i), 1),
                    K::LdrshI => r[a] = load!(r[b].wrapping_add(op.i), 2) as u16 as i16 as u32,
                    K::LdrsbI => r[a] = load!(r[b].wrapping_add(op.i), 1) as u8 as i8 as u32,
                    K::LdrR => r[a] = load!(indexed(&r), 4),
                    K::LdrhR => r[a] = load!(indexed(&r), 2),
                    K::LdrbR => r[a] = load!(indexed(&r), 1),
                    K::LdrshR => r[a] = load!(indexed(&r), 2) as u16 as i16 as u32,
                    K::LdrsbR => r[a] = load!(indexed(&r), 1) as u8 as i8 as u32,
                    K::LdrPre => r[a] = pre!(load, 4),
                    K::LdrhPre => r[a] = pre!(load, 2),
                    K::LdrbPre => r[a] = pre!(load, 1),
                    K::LdrPost => r[a] = post!(load, 4),
                    K::LdrhPost => r[a] = post!(load, 2),
                    K::LdrbPost => r[a] = post!(load, 1),
                    K::LdrL => r[a] = load!(op.i, 4),
                    K::StrI => {
                        store!(r[b].wrapping_add(op.i), 4);
                        stores += 1;
                    }
                    K::StrhI => {
                        store!(r[b].wrapping_add(op.i), 2);
                        stores += 1;
                    }
                    K::StrbI => {
                        store!(r[b].wrapping_add(op.i), 1);
                        stores += 1;
                    }
                    K::StrR => {
                        store!(indexed(&r), 4);
                        stores += 1;
                    }
                    K::StrhR => {
                        store!(indexed(&r), 2);
                        stores += 1;
                    }
                    K::StrbR => {
                        store!(indexed(&r), 1);
                        stores += 1;
                    }
                    K::StrPre => {
                        pre!(store, 4);
                        stores += 1;
                    }
                    K::StrhPre => {
                        pre!(store, 2);
                        stores += 1;
                    }
                    K::StrbPre => {
                        pre!(store, 1);
                        stores += 1;
                    }
                    K::StrPost => {
                        post!(store, 4);
                        stores += 1;
                    }
                    K::StrhPost => {
                        post!(store, 2);
                        stores += 1;
                    }
                    K::StrbPost => {
                        post!(store, 1);
                        stores += 1;
                    }
                    K::Ldrd => {
                        let addr = r[b].wrapping_add(op.i);
                        if !memory.all(addr, 2, Access::Read) {
                            slow!();
                        }
                        let (first, second) = (load!(addr, 4), load!(addr.wrapping_add(4), 4));
                        r[a] = first;
                        c!() = second;
                    }
                    K::Strd => {
                        let addr = r[b].wrapping_add(op.i);
                        if !memory.all(addr, 2, Access::Write) {
                            slow!();
                        }
                        let stamp = stamp!();
                        some!(memory.write(addr, r[a].to_le_bytes(), stamp, pc));
                        some!(memory.write(addr.wrapping_add(4), c!().to_le_bytes(), stamp, pc));
                        stores += 2;
                    }
                    K::Ldm => {
                        let mut list = op.i & 0xFFFF;
                        let words = list.count_ones();
                        let mut addr = r[b];
                        let end = addr.wrapping_add(4 * words);
                        if !memory.all(addr, words, Access::Read) || b == 13 && op.c != 0 && end < limit {
                            slow!();
                        }
                        // Where it returns to is looked at before anything
                        // is loaded: an exception's return, and one out of
                        // Thumb, are the run loop's.
                        let mut target = None;
                        if list & 1 << 15 != 0 {
                            let to = load!(end.wrapping_sub(4), 4);
                            if to & 1 == 0 || handler && to >> 28 == 0xF {
                                slow!();
                            }
                            target = Some(to & !1);
                            list &= !(1 << 15);
                        }
                        while list != 0 {
                            r[(list.trailing_zeros() & 15) as usize] = load!(addr, 4);
                            addr = addr.wrapping_add(4);
                            list &= list - 1;
                        }
                        if op.c != 0 {
                            r[b] = end;
                        }
                        if let Some(to) = target {
                            pc = to;
                            done += 1;
                            continue;
                        }
                    }
                    K::Stm | K::Stmdb => {
                        let mut list = op.i & 0xFFFF;
                        let words = list.count_ones();
                        let down = op.k == K::Stmdb;
                        let mut addr = if down { r[b].wrapping_sub(4 * words) } else { r[b] };
                        let end = if down { addr } else { addr.wrapping_add(4 * words) };
                        if !memory.all(addr, words, Access::Write) || b == 13 && op.c != 0 && end < limit {
                            slow!();
                        }
                        let stamp = stamp!();
                        while list != 0 {
                            let value = r[(list.trailing_zeros() & 15) as usize];
                            some!(memory.write(addr, value.to_le_bytes(), stamp, pc));
                            addr = addr.wrapping_add(4);
                            list &= list - 1;
                        }
                        stores += u64::from(words);
                        if op.c != 0 {
                            r[b] = end;
                        }
                    }
                    K::B => branch!(true),
                    K::Beq => branch!(z == 0),
                    K::Bne => branch!(z != 0),
                    K::Bcs => branch!(c),
                    K::Bcc => branch!(!c),
                    K::Bmi => branch!(n >> 31 != 0),
                    K::Bpl => branch!(n >> 31 == 0),
                    K::Bhi => branch!(c && z != 0),
                    K::Bls => branch!(!c || z == 0),
                    K::Bge => branch!((n >> 31 != 0) == v),
                    K::Blt => branch!((n >> 31 != 0) != v),
                    K::Bgt => branch!(z != 0 && (n >> 31 != 0) == v),
                    K::Ble => branch!(z == 0 || (n >> 31 != 0) != v),
                    K::Bcond => branch!(holds(u32::from(op.c), n, z, c, v)),
                    K::Cbz => branch!(r[b] == 0),
                    K::Cbnz => branch!(r[b] != 0),
                    K::Bl => {
                        r[14] = next | 1;
                        pc = op.i;
                        done += 1;
                        continue;
                    }
                    K::Bx | K::Blx => {
                        let to = r[b];
                        if to & 1 == 0 || handler && to >> 28 == 0xF {
                            slow!();
                        }
                        if op.k == K::Blx {
                            r[14] = next | 1;
                        }
                        pc = to & !1;
                        done += 1;
                        continue;
                    }
                    K::Tbb | K::Tbh => {
                        let table = if b == 15 { op.i } else { r[b] };
                        let entry = if op.k == K::Tbb { load!(table.wrapping_add(c!()), 1) } else { load!(table.wrapping_add(c!() << 1), 2) };
                        pc = op.i.wrapping_add(entry << 1);
                        done += 1;
                        continue;
                    }
                    K::It => {
                        it = op.i as u8;
                        pc = next;
                        done += 1;
                        // Its instructions are of the page's other half.
                        if inside.is_none() {
                            continue 'pages;
                        }
                        continue;
                    }
                }
                pc = next;
                done += 1;
            }
        };

        self.cpu.r[..13].copy_from_slice(&r[..13]);
        self.cpu.r[14] = r[14];
        if self.cpu.on_psp() {
            self.cpu.psp = r[13];
        } else {
            self.cpu.msp = r[13];
        }
        self.cpu.pc = pc;
        self.cpu.n = n >> 31 != 0;
        self.cpu.z = z == 0;
        self.cpu.c = c;
        self.cpu.v = v;
        self.cpu.itstate = it;
        self.stores = stores;
        self.retired += done;
        self.sprinted += done;
        self.charge(done);
        ended
    }
}

const SHIFTS: [Shift; 4] = [Shift::Lsl, Shift::Lsr, Shift::Asr, Shift::Ror];

/// Whether condition `cond` holds, of flags as a sprint keeps them.
#[inline(always)]
fn holds(cond: u32, n: u32, z: u32, c: bool, v: bool) -> bool {
    let (n, z) = (n >> 31 != 0, z == 0);
    let is = match cond >> 1 {
        0 => z,
        1 => c,
        2 => n,
        3 => v,
        4 => c && !z,
        5 => n == v,
        6 => !z && n == v,
        _ => return true,
    };
    is != (cond & 1 != 0)
}
