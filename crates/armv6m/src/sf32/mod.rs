//! SiFli's SF32LB52J, and the watch around it: a Pebble Round 2.
//!
//! [`crate::pebble`] is the machine Pebble OS's emulator pretends a watch
//! is. This is the watch: the microcontroller the Round 2 is built on,
//! modelled register by register, and the parts on its board — so that the
//! firmware that runs here is the firmware that runs on a wrist, with the
//! drivers it has there.
//!
//! What each register does is from how Pebble OS's drivers use it
//! (`drivers/*/sf32lb*`, Apache-2.0) and its headers of offsets and bits;
//! what a board part does, from its driver there and its data sheet. The
//! chip has two processors. The one modelled is HCPU, a Cortex-M33 at 240
//! MHz that runs everything Pebble OS is. The other, LCPU, runs only its
//! maker's Bluetooth controller, out of a ROM and a patch neither of which
//! is ours to run or to read: in its place is [`bt`], a controller seen
//! from where HCPU sees it, the mailbox and the rings of HCI packets.
//!
//! The parts, each its own file: the serial flash and PSRAM controllers
//! ([`mpi`]), the I2C controllers ([`i2c`]) and what is on them
//! ([`parts`]), the AES and SHA engine ([`crypto`]), the radio as its
//! calibration finds it ([`radio`]). The rest is here: clocks and power,
//! pins, timers, DMA, the console's USART, the display controller and the
//! panel.
//!
//! | range                       | what                                    |
//! |-----------------------------|-----------------------------------------|
//! | `0x1000_0000..0x1100_0000`  | PSRAM, 16 MiB; again at `0x6000_0000`   |
//! | `0x1200_0000..0x1400_0000`  | NOR flash, 32 MiB; and at `0x6200_0000` |
//! | `0x2000_0000..0x2008_0000`  | SRAM, 512 KiB                           |
//! | `0x2040_0000..0x2041_0000`  | LCPU's SRAM, 64 KiB                     |
//! | `0x4000_0000..0x400D_0000`  | LCPU's peripherals, and the radio       |
//! | `0x5000_0000..0x500D_0000`  | HCPU's peripherals                      |

pub mod bt;
pub mod link;
pub mod crypto;
pub mod i2c;
pub mod mpi;
pub mod parts;
pub mod radio;

use std::collections::{BTreeSet, VecDeque};

use crate::bus::DmaPort;
use crate::gpio::Edge;
use crate::ltdc::{Pixels, Screen};
use crate::trace::Trace;
use crate::usart;

pub const FLASH_BASE: u32 = 0x1200_0000;
pub const FLASH_SIZE: usize = 32 * 1024 * 1024;
pub const SRAM_SIZE: usize = 512 * 1024;
pub const PSRAM_BASE: u32 = 0x1000_0000;
pub const PSRAM_SIZE: usize = 16 * 1024 * 1024;
pub const LPSYS_SRAM_BASE: u32 = 0x2040_0000;
pub const LPSYS_SRAM_SIZE: usize = 64 * 1024;
/// The external interrupts there are, as ICTR counts them.
pub const IRQ_LINES: u32 = 128;
/// The clock HCPU runs at once Pebble OS has set it up.
pub const CORE_HZ: u64 = 240_000_000;
/// Where the boot ROM's flash table says the bootloader is, if there is a
/// table; and if there is none.
const FTAB_MAGIC: u32 = 0x5345_4346;
const DEFAULT_BOOT: u32 = 0x1201_0000;

/// The panel's width and height.
pub const PANEL: usize = 260;

/// Picoseconds in a cycle of the 10 kHz RC oscillator the low-power timers
/// and the calendar run from. The real one wanders by a few percent, which
/// is why the firmware keeps measuring it; this one is exactly its nominal.
const LRC10_PS: u64 = 100_000_000;
const LRC32_PS: u64 = 31_250_000;
const US: u64 = 1_000_000;
const MS: u64 = 1000 * US;
const SECOND: u64 = 1000 * MS;

/// A block of registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Unit {
    LpsysRcc,
    Dmac2,
    Mailbox2,
    LcpuPatch,
    LpsysAon,
    BtRfc,
    BtPhy,
    BtMac,
    BtCapture,
    HpsysRcc,
    Pinmux,
    Lcdc,
    HpsysCfg,
    Efuse,
    Crypto,
    Trng,
    Mpi1,
    Mpi2,
    Crc,
    Dmac1,
    Mailbox1,
    Usart1,
    Usart2,
    Usart3,
    Gpadc,
    Audcodec,
    Tsen,
    Wdt1,
    Pdm,
    I2c1,
    I2c2,
    I2c3,
    I2c4,
    Gpio,
    HpsysAon,
    Lptim1,
    Lptim2,
    Pmuc,
    Rtc,
}

const UNITS: [(u32, Unit); 39] = [
    (0x4000_0000, Unit::LpsysRcc),
    (0x4000_1000, Unit::Dmac2),
    (0x4000_2000, Unit::Mailbox2),
    (0x4000_4000, Unit::LcpuPatch),
    (0x4004_0000, Unit::LpsysAon),
    (0x4008_2000, Unit::BtRfc),
    (0x4008_4000, Unit::BtPhy),
    (0x4009_0000, Unit::BtMac),
    (0x400C_0000, Unit::BtCapture),
    (0x5000_0000, Unit::HpsysRcc),
    (0x5000_3000, Unit::Pinmux),
    (0x5000_8000, Unit::Lcdc),
    (0x5000_B000, Unit::HpsysCfg),
    (0x5000_C000, Unit::Efuse),
    (0x5000_D000, Unit::Crypto),
    (0x5000_F000, Unit::Trng),
    (0x5004_1000, Unit::Mpi1),
    (0x5004_2000, Unit::Mpi2),
    (0x5004_8000, Unit::Crc),
    (0x5008_1000, Unit::Dmac1),
    (0x5008_2000, Unit::Mailbox1),
    (0x5008_4000, Unit::Usart1),
    (0x5008_5000, Unit::Usart2),
    (0x5008_6000, Unit::Usart3),
    (0x5008_7000, Unit::Gpadc),
    (0x5008_8000, Unit::Audcodec),
    (0x5008_9000, Unit::Tsen),
    (0x5009_4000, Unit::Wdt1),
    (0x5009_A000, Unit::Pdm),
    (0x5009_C000, Unit::I2c1),
    (0x5009_D000, Unit::I2c2),
    (0x5009_E000, Unit::I2c3),
    (0x5009_F000, Unit::I2c4),
    (0x500A_0000, Unit::Gpio),
    (0x500C_0000, Unit::HpsysAon),
    (0x500C_1000, Unit::Lptim1),
    (0x500C_2000, Unit::Lptim2),
    (0x500C_A000, Unit::Pmuc),
    (0x500C_B000, Unit::Rtc),
];

/// The registers' names, as [`crate::names`] gives them.
pub const NAMES: [(&str, u32); 39] = {
    let names = [
        "LPSYS_RCC", "DMAC2", "MAILBOX2", "LCPU_PATCH", "LPSYS_AON", "BT_RFC", "BT_PHY", "BT_MAC", "BT_CAPTURE", "HPSYS_RCC", "PINMUX", "LCDC1",
        "HPSYS_CFG", "EFUSEC", "CRYPTO", "TRNG", "MPI1", "MPI2", "CRC1", "DMAC1", "MAILBOX1", "USART1", "USART2", "USART3", "GPADC", "AUDCODEC", "TSEN",
        "WDT1", "PDM1", "I2C1", "I2C2", "I2C3", "I2C4", "GPIO1", "HPSYS_AON", "LPTIM1", "LPTIM2", "PMUC", "RTC",
    ];
    let mut out = [("", 0); 39];
    let mut i = 0;
    while i < out.len() {
        out[i] = (names[i], UNITS[i].0);
        i += 1;
    }
    out
};

/// For each 4 KiB page of the two halves of the peripheral space, the unit
/// at it, plus one.
const PAGES: [u8; 0x1A0] = {
    let mut pages = [0; 0x1A0];
    let mut i = 0;
    while i < UNITS.len() {
        let page = (UNITS[i].0 >> 12 & 0xFF) as usize + if UNITS[i].0 >= 0x5000_0000 { 0xD0 } else { 0 };
        pages[page] = i as u8 + 1;
        i += 1;
    }
    pages
};

fn unit(addr: u32) -> Option<(Unit, u32)> {
    let half = match addr >> 20 {
        0x400 => 0,
        0x500 => 0xD0,
        _ => return None,
    };
    let page = (addr >> 12 & 0xFF) as usize;
    if page >= 0xD0 {
        return None;
    }
    match PAGES[page + half] {
        0 => None,
        n => Some((UNITS[n as usize - 1].1, addr & 0xFFF)),
    }
}

/// The pins the board wires to something, by number on port A.
pub mod pin {
    pub const VDDP: usize = 0;
    pub const BACKLIGHT: usize = 1;
    pub const VDD_3V2: usize = 9;
    pub const HAPTICS_RESET: usize = 20;
    pub const ACCEL_INT: usize = 26;
    pub const TOUCH_RESET: usize = 28;
    pub const BACK: usize = 34;
    pub const UP: usize = 35;
    pub const SELECT: usize = 36;
    pub const DOWN: usize = 37;
    pub const TOUCH_INT: usize = 38;
    pub const PMIC_INT: usize = 44;
    pub const COUNT: usize = 45;
}

/// The buttons' pins, as [`crate::pebble::BUTTONS`] orders them, and
/// whether each reads high when pressed.
const BUTTON_PINS: [(usize, bool); 4] = [(pin::BACK, true), (pin::UP, false), (pin::SELECT, false), (pin::DOWN, false)];

mod irq {
    pub const AON: u32 = 0;
    pub const DMAC2: u32 = 2;
    pub const LPTIM1: u32 = 46;
    pub const LPTIM2: u32 = 47;
    pub const DMAC1: u32 = 50;
    pub const MAILBOX2: u32 = 58;
    pub const USART1: u32 = 59;
    pub const I2C1: u32 = 61;
    pub const LCDC: u32 = 63;
    pub const I2C2: u32 = 76;
    pub const I2C4: u32 = 78;
    pub const GPIO: u32 = 84;
    pub const I2C3: u32 = 93;
}

/// PMUC's wake-up causes: what a start says it was for.
const WSR_WDT1: u32 = 1 << 1;
const WSR_PIN0: u32 = 1 << 3;

/// DMA requests of DMAC1's.
const REQ_USART1_RX: u8 = 5;
const REQ_PDM_L: u8 = 36;
const REQ_I2C: [u8; 4] = [22, 23, 24, 3];

/// A low-power timer: a counter on the 10 kHz clock, a compare.
#[derive(Clone, Debug, Default)]
struct Lptim {
    isr: u32,
    ier: u32,
    cfgr: u32,
    cr: u32,
    cmp: u32,
    arr: u32,
    /// The count when it last started, and the clock's cycle then; `None`
    /// while it is stopped.
    held: u32,
    since: Option<u64>,
}

impl Lptim {
    const OC: u32 = 1 << 2 | 1 << 10;

    fn period(&self) -> u64 {
        LRC10_PS << (self.cfgr >> 9 & 7)
    }

    fn modulus(&self) -> u64 {
        u64::from(self.arr & 0xFF_FFFF) + 1
    }

    fn count(&self, now: u64) -> u32 {
        match self.since {
            Some(since) => ((u64::from(self.held) + (now / self.period() - since)) % self.modulus()) as u32,
            None => self.held,
        }
    }

    /// When the counter next comes to the compare value.
    fn due(&self, now: u64) -> Option<u64> {
        self.since?;
        if self.ier & Self::OC == 0 || self.isr & Self::OC == Self::OC {
            return None;
        }
        let modulus = self.modulus();
        let (count, cmp) = (u64::from(self.count(now)), u64::from(self.cmp) % modulus);
        let ticks = match (cmp + modulus - count) % modulus {
            0 => modulus,
            n => n,
        };
        Some((now / self.period() + ticks) * self.period())
    }

    fn stop(&mut self, now: u64) {
        self.held = self.count(now);
        self.since = None;
    }

    fn write(&mut self, offset: u32, value: u32, now: u64) {
        match offset {
            0x04 => self.isr &= !(if value & 1 << 2 != 0 { 1 << 2 } else { 0 } | if value & 1 << 8 != 0 { 1 << 10 } else { 0 }),
            0x08 => self.ier = value,
            0x0C => {
                let ran = self.since.is_some();
                self.stop(now);
                self.cfgr = value;
                if ran {
                    self.since = Some(now / self.period());
                }
            }
            0x10 => {
                self.cr = value & 0b111;
                if value & 1 << 3 != 0 {
                    self.held = 0;
                    self.since = self.since.map(|_| now / self.period());
                }
                match (value & 1 != 0 && value & 0b110 != 0, self.since) {
                    (true, None) => self.since = Some(now / self.period()),
                    // Disabled, it stops; CNTSTRT itself reads and stays.
                    (false, Some(_)) if value & 1 == 0 => self.stop(now),
                    _ => {}
                }
            }
            0x14 => self.cmp = value & 0xFF_FFFF,
            0x18 => {
                let held = self.count(now);
                self.arr = value;
                self.held = held;
                self.since = self.since.map(|_| now / self.period());
            }
            _ => {}
        }
    }

    fn read(&self, offset: u32, now: u64) -> u32 {
        match offset {
            0x00 => self.isr,
            0x08 => self.ier,
            0x0C => self.cfgr,
            0x10 => self.cr,
            0x14 => self.cmp,
            0x18 => self.arr,
            0x1C => self.count(now),
            _ => 0,
        }
    }
}

/// The calendar, which counts seconds of its own prescaled clock.
#[derive(Clone, Debug)]
struct Rtc {
    /// Seconds since 1970 at `since`.
    base: u64,
    since: u64,
    psclr: u32,
    /// In initialization mode, the calendar as it is being set.
    init: bool,
    tr: u32,
    dr: u32,
    /// RSF cleared at this time: the shadows are next copied at the
    /// calendar clock's next cycle.
    rsf_cleared: Option<u64>,
}

impl Rtc {
    /// How long the prescaler makes a second.
    fn second(&self) -> u64 {
        let divb = u64::from(self.psclr & 0x3FF).max(1);
        let diva = u64::from(self.psclr >> 24) << 14 | u64::from(self.psclr >> 10 & 0x3FFF);
        ((u128::from(LRC10_PS) * u128::from(diva.max(1 << 14)) * u128::from(divb)) >> 14) as u64
    }

    fn seconds(&self, now: u64) -> u64 {
        self.base + (now - self.since) / self.second()
    }

    /// Its clock is about to change, or its mode: what has passed counts.
    fn settle(&mut self, now: u64) {
        let second = self.second();
        let passed = (now - self.since) / second;
        self.base += passed;
        self.since += passed * second;
    }

    fn registers(&self, now: u64) -> (u32, u32) {
        if self.init {
            return (self.tr, self.dr);
        }
        let second = self.second();
        let part = (now - self.since) % second;
        let divb = u64::from(self.psclr & 0x3FF).max(1);
        let ss = divb - 1 - (part * divb / second).min(divb - 1);
        let at = self.seconds(now);
        let (days, time) = (at / 86400, at % 86400);
        let (year, month, day) = civil(days as i64);
        let bcd = |n: u64| (n / 10, n % 10);
        let ((ht, hu), (mt, mu), (st, su)) = (bcd(time / 3600), bcd(time / 60 % 60), bcd(time % 60));
        let tr = ss | su << 11 | st << 15 | mu << 18 | mt << 22 | hu << 25 | ht << 29;
        let ((yt, yu), (mot, mou), (dt, du)) = (bcd((year % 100) as u64), bcd(month), bcd(day));
        // Monday is 1; 1970 began on a Thursday.
        let weekday = (days + 3) % 7 + 1;
        let dr = du | dt << 4 | mou << 8 | mot << 12 | weekday << 13 | yu << 16 | yt << 20 | 1 << 24;
        (tr as u32, dr as u32)
    }

    /// The seconds since 1970 the calendar being set says.
    fn set(&self) -> u64 {
        let field = |word: u32, at: u32, bits: u32| u64::from(word >> at & ((1 << bits) - 1));
        let (tr, dr) = (self.tr, self.dr);
        let hours = field(tr, 25, 4) + 10 * field(tr, 29, 2);
        let minutes = field(tr, 18, 4) + 10 * field(tr, 22, 3);
        let seconds = field(tr, 11, 4) + 10 * field(tr, 15, 3);
        let day = (field(dr, 0, 4) + 10 * field(dr, 4, 2)).max(1);
        let month = (field(dr, 8, 4) + 10 * field(dr, 12, 1)).clamp(1, 12);
        let year = 2000 + field(dr, 16, 4) + 10 * field(dr, 20, 4);
        days_from_civil(year as i64, month, day) as u64 * 86400 + hours * 3600 + minutes * 60 + seconds
    }
}

/// The date `days` after 1970 began, in the proleptic Gregorian calendar:
/// years counted from March, in eras of four hundred.
fn civil(days: i64) -> (i64, u64, u64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month as u64, (doy - (153 * mp + 2) / 5 + 1) as u64)
}

fn days_from_civil(year: i64, month: u64, day: u64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (month as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// A DMA controller of eight channels.
#[derive(Clone, Debug, Default)]
struct Dmac {
    isr: u32,
    ccr: [u32; 8],
    cndtr: [u32; 8],
    cpar: [u32; 8],
    cm0ar: [u32; 8],
    cselr: [u32; 2],
    /// Each channel's length as it was started, which a circular one goes
    /// back to.
    reload: [u32; 8],
}

const CCR_EN: u32 = 1;
const CCR_DIR: u32 = 1 << 4;
const CCR_CIRC: u32 = 1 << 5;
const CCR_PINC: u32 = 1 << 6;
const CCR_MINC: u32 = 1 << 7;
const CCR_MEM2MEM: u32 = 1 << 14;

impl Dmac {
    fn read(&self, offset: u32) -> u32 {
        match offset {
            0x00 => self.isr,
            0x08..0xA8 => {
                let (n, register) = (((offset - 8) / 0x14) as usize, (offset - 8) % 0x14);
                match register {
                    0x00 => self.ccr[n],
                    0x04 => self.cndtr[n],
                    0x08 => self.cpar[n],
                    0x0C => self.cm0ar[n],
                    _ => 0,
                }
            }
            0xA8 | 0xAC => self.cselr[(offset as usize - 0xA8) / 4],
            _ => 0,
        }
    }

    fn write(&mut self, offset: u32, value: u32) {
        match offset {
            0x04 => {
                for n in 0..8 {
                    // Clearing a channel's GIF clears its others too.
                    let flags = value >> (4 * n) & 0xF;
                    self.isr &= !((if flags & 1 != 0 { 0xF } else { flags }) << (4 * n));
                    if self.isr >> (4 * n) & 0xE == 0 {
                        self.isr &= !(1 << (4 * n));
                    }
                }
            }
            0x08..0xA8 => {
                let (n, register) = (((offset - 8) / 0x14) as usize, (offset - 8) % 0x14);
                match register {
                    0x00 => {
                        if value & CCR_EN != 0 && self.ccr[n] & CCR_EN == 0 {
                            self.reload[n] = self.cndtr[n];
                        }
                        self.ccr[n] = value;
                    }
                    0x04 => {
                        self.cndtr[n] = value & 0xFFFF;
                        self.reload[n] = value & 0xFFFF;
                    }
                    0x08 => self.cpar[n] = value,
                    0x0C => self.cm0ar[n] = value,
                    _ => {}
                }
            }
            0xA8 | 0xAC => self.cselr[(offset as usize - 0xA8) / 4] = value,
            _ => {}
        }
    }

    /// The channel taking `request` from a peripheral to memory, if one is.
    fn channel(&self, request: u8) -> Option<usize> {
        (0..8).find(|&n| {
            self.ccr[n] & (CCR_EN | CCR_MEM2MEM | CCR_DIR) == CCR_EN && self.cndtr[n] > 0 && (self.cselr[n / 4] >> (8 * (n % 4)) & 0x3F) as u8 == request
        })
    }

    /// `n` done with `items` transfers of what it had to do.
    fn progress(&mut self, n: usize, items: u32) {
        let (before, half) = (self.cndtr[n], self.reload[n] / 2);
        self.cndtr[n] -= items;
        if before > half && self.cndtr[n] <= half {
            self.isr |= 0b0101 << (4 * n);
        }
        if self.cndtr[n] == 0 {
            self.isr |= 0b0011 << (4 * n);
            if self.ccr[n] & CCR_CIRC != 0 {
                self.cndtr[n] = self.reload[n];
            }
        }
    }

    /// What a peripheral gives into the memory channel `request` fills; how
    /// many of the bytes were taken.
    fn give(&mut self, request: u8, bytes: &[u8], mem: &mut DmaPort) -> usize {
        let mut at = 0;
        while at < bytes.len() {
            let Some(n) = self.channel(request) else { break };
            let size = 1usize << (self.ccr[n] >> 10 & 3);
            let index = self.reload[n] - self.cndtr[n];
            // As far as the half or the end, whichever is next: each says so.
            let half = self.reload[n] / 2;
            let stop = if self.cndtr[n] > half { half } else { 0 };
            let items = ((bytes.len() - at).div_ceil(size) as u32).min(self.cndtr[n] - stop);
            let end = (at + items as usize * size).min(bytes.len());
            let address = self.cm0ar[n] + if self.ccr[n] & CCR_MINC != 0 { index * size as u32 } else { 0 };
            mem.write(address, &bytes[at..end]);
            self.progress(n, items);
            at = end;
        }
        at.min(bytes.len())
    }

    fn pending(&self) -> u32 {
        (0..8).filter(|&n| self.isr >> (4 * n) & self.ccr[n] & 0xE != 0).fold(0, |lines, n| lines | 1 << n)
    }
}

/// A USART. What it sends is seen as it is written; what it says of having
/// sent it, when the line would have.
#[derive(Clone, Debug, Default)]
struct Uart {
    cr1: u32,
    cr2: u32,
    cr3: u32,
    brr: u32,
    miscr: u32,
    /// The byte on the line is sent then, and another behind it is.
    shifting: Option<u64>,
    held: bool,
    tc: bool,
    rdr: Option<u8>,
    ore: bool,
    idle: bool,
    /// Bytes on their way in, each with when it has arrived.
    incoming: VecDeque<(u64, u8)>,
    /// When the line will have been quiet for a frame.
    quiet: Option<u64>,
}

impl Uart {
    const DMAR: u32 = 1 << 6;

    /// How long a frame is on the line: ten bits, of the 48 MHz clock.
    fn frame(&self) -> u64 {
        let brr = u64::from(self.brr).max(1) * 10 * SECOND / 48_000_000;
        if self.cr1 & 1 << 14 != 0 { brr / 2 } else { brr }
    }

    fn receiving(&self) -> bool {
        self.cr1 & 0b101 == 0b101
    }

    fn isr(&self) -> u32 {
        u32::from(self.ore) << 3 | u32::from(self.idle) << 4 | u32::from(self.rdr.is_some()) << 5 | u32::from(self.tc) << 6 | u32::from(!self.held) << 7 | 0b11 << 21
    }

    fn pending(&self) -> bool {
        self.isr() & self.cr1 & 0xF0 != 0
    }

    fn due(&self) -> Option<u64> {
        [self.shifting, self.quiet, self.incoming.front().map(|&(at, _)| at)].into_iter().flatten().min()
    }
}

/// The display controller, driving the panel's parallel interface, and the
/// panel: a memory LCD, which shows what it was last sent for as long as it
/// has power.
#[derive(Clone, Debug)]
struct Display {
    irq: u32,
    /// The frame being sent: when it began, and when its line interrupt
    /// comes, and its end.
    began: Option<u64>,
    line: Option<u64>,
    end: Option<u64>,
    /// A frame all sent, for the panel to have.
    sent: bool,
    /// The panel's pixels, `00RRGGBB`, a row at a time as it is scanned.
    pixels: Vec<u8>,
    frames: u64,
    /// The backlight's driver: how many pulses it has had since it was off,
    /// and since when its pin has been low.
    pulses: u8,
    low_since: Option<u64>,
}

/// The register offsets of LCDC1 the model reads.
mod lcdc {
    pub const IRQ: u32 = 0x08;
    pub const SETTING: u32 = 0x0C;
    pub const LAYER0_CONFIG: u32 = 0x1C;
    pub const LAYER0_TL: u32 = 0x20;
    pub const LAYER0_BR: u32 = 0x24;
    pub const LAYER0_SRC: u32 = 0x2C;
    pub const PAR_CONF1: u32 = 0xD0;
    pub const PAR_CONF5: u32 = 0xE0;
    pub const PAR_CTRL: u32 = 0xEC;
    pub const IRQ_EOF: u32 = 1;
    pub const IRQ_LINE: u32 = 1 << 20;
}

/// The watchdog.
#[derive(Clone, Debug, Default)]
struct Watchdog {
    active: bool,
    fed: u64,
}

/// The UART the firmware's console is on: USART1.
pub const CONSOLE_UART: usize = 0;

/// What the watch is told of the world around it, by whoever has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct World {
    /// How much charge the battery has, in percent, and whether the watch
    /// is on its charger.
    pub battery: u8,
    pub plugged: bool,
    pub lux: u32,
    /// The acceleration of the watch, in thousandths of g, along its x
    /// (to the right of the face), y (up it) and z (out of it).
    pub motion: [i32; 3],
    /// The temperature, in tenths of a degree.
    pub decicelsius: i32,
}

impl Default for World {
    /// On a table in a lit room, four fifths charged.
    fn default() -> World {
        World { battery: 80, plugged: false, lux: 300, motion: [0, 0, 1000], decicelsius: 250 }
    }
}

#[derive(Clone, Debug)]
pub struct Sf32 {
    /// Every register as it was last written, for those that only keep
    /// what they are given: a page for each unit.
    regs: Vec<u32>,
    dmac: [Dmac; 2],
    /// What peripherals have for DMAC1 to put in memory.
    given: Vec<(u8, Vec<u8>)>,
    uart: [Uart; 3],
    pub i2c: [i2c::I2c; 4],
    pub board: parts::Board,
    pub mpi: [mpi::Mpi; 2],
    display: Display,
    lptim: [Lptim; 2],
    rtc: Rtc,
    wdt: Watchdog,
    radio: radio::Radio,
    pub bt: bt::Controller,
    crypto: crypto::Crypto,
    crc: u32,
    random: u64,
    /// The levels on the pins, and who holds them from outside.
    levels: u64,
    outside: [Option<bool>; pin::COUNT],
    gpio_isr: [u32; 2],
    /// HPSYS_AON's latched wake causes.
    woken: u32,
    /// The microphone: when it has next filled half its buffer.
    pdm: Option<u64>,
    /// What it is to hear: samples from outside, and, between them, what a
    /// voice made here says.
    heard: VecDeque<i16>,
    speech: Speech,
    tsen: Option<u64>,
    /// MAILBOX2's pending doorbells, and whether someone holds its mutex.
    bells: u32,
    /// The last store changed nothing that is timed, or asks for DMA.
    quiet: bool,
    mutex: bool,
    /// PMUC's wake causes, which outlive a reset.
    pub wake_cause: u32,
    /// A reset asked for: by the watchdog, or through PMUC.
    pub wants_reset: bool,
    /// The watch turned off, until its button is pressed.
    pub off: bool,
    due: Option<u64>,
    pub edges: Vec<Edge>,
    pub serial: Vec<usart::Byte>,
    pub trace: Trace,
    pub unmodelled: BTreeSet<u32>,
}

impl Default for Sf32 {
    fn default() -> Sf32 {
        let mut soc = Sf32 {
            regs: vec![0; UNITS.len() * 1024],
            dmac: Default::default(),
            given: Vec::new(),
            uart: Default::default(),
            i2c: Default::default(),
            board: parts::Board::default(),
            mpi: [mpi::Mpi::psram(), mpi::Mpi::nor()],
            display: Display {
                irq: 0,
                began: None,
                line: None,
                end: None,
                sent: false,
                pixels: vec![0; PANEL * PANEL],
                frames: 0,
                pulses: 0,
                low_since: Some(0),
            },
            lptim: Default::default(),
            rtc: Rtc { base: 1_735_689_600, since: 0, psclr: 0x2704_0100, init: false, tr: 0, dr: 0, rsf_cleared: None },
            wdt: Watchdog::default(),
            radio: radio::Radio::default(),
            bt: bt::Controller::default(),
            crypto: crypto::Crypto::default(),
            crc: 0,
            random: 0x9E37_79B9_7F4A_7C15,
            levels: 0,
            outside: [None; pin::COUNT],
            gpio_isr: [0; 2],
            woken: 0,
            pdm: None,
            heard: VecDeque::new(),
            speech: Speech::default(),
            tsen: None,
            bells: 0,
            quiet: false,
            mutex: false,
            wake_cause: WSR_PIN0,
            wants_reset: false,
            off: false,
            due: None,
            edges: Vec::new(),
            serial: Vec::new(),
            trace: Trace::default(),
            unmodelled: BTreeSet::new(),
        };
        soc.power_on_registers();
        for (at, _) in BUTTON_PINS {
            soc.press_pin(at, false);
        }
        soc.pins_changed(0);
        soc
    }
}

/// Where the boot ROM starts: at what the flash table at the start of
/// flash says is the bootloader, or at the start of the code partition.
pub fn boot(flash: &[u8]) -> u32 {
    let word = |at: usize| flash.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    // The table's fourth entry, of a base, a size, where it runs, and flags.
    match (word(0), word(4 + 3 * 16 + 8)) {
        (FTAB_MAGIC, base) if (FLASH_BASE..FLASH_BASE + FLASH_SIZE as u32).contains(&base) => base,
        _ => DEFAULT_BOOT,
    }
}

/// An address, as the one of its memory's that is its own: PSRAM and flash
/// each have a second, on the system bus, which is what DMA is given; and
/// LCPU has its own for both SRAMs.
pub fn canonical(addr: u32) -> u32 {
    match addr {
        0x6000_0000..=0x63FF_FFFF => addr - 0x5000_0000,
        0x2A00_0000..=0x2A07_FFFF => addr - 0x0A00_0000,
        0x0040_0000..=0x0040_FFFF => addr + 0x2000_0000,
        _ => addr,
    }
}

impl Sf32 {
    pub fn contains(addr: u32) -> bool {
        unit(addr).is_some()
    }

    /// Whether a load changes something, or reads what changes by itself.
    pub fn impure(addr: u32) -> bool {
        match unit(addr) {
            Some((Unit::Lptim1 | Unit::Lptim2, 0x1C)) => true,
            Some((Unit::Rtc, 0x00..=0x0C)) | Some((Unit::HpsysCfg, 0x14 | 0x18)) => true,
            Some((Unit::Usart1 | Unit::Usart2 | Unit::Usart3, 0x24)) => true,
            Some((Unit::Mpi1 | Unit::Mpi2, 0x04)) => true,
            Some((Unit::I2c1 | Unit::I2c2 | Unit::I2c3 | Unit::I2c4, 0x10 | 0x30)) => true,
            Some((Unit::Mailbox1 | Unit::Mailbox2, 0x14 | 0x2C)) => true,
            Some((Unit::Trng, 0x30..=0x4C)) => true,
            _ => false,
        }
    }

    fn reg(&self, unit: Unit, offset: u32) -> u32 {
        self.regs[unit as usize * 1024 + offset as usize / 4]
    }

    fn set_reg(&mut self, unit: Unit, offset: u32, value: u32) {
        self.regs[unit as usize * 1024 + offset as usize / 4] = value;
    }

    /// The registers that do not read as zero out of reset, or that the
    /// boot ROM has left as its successor finds them.
    fn power_on_registers(&mut self) {
        // The crystal, asked for and running; the other half awake.
        self.set_reg(Unit::HpsysAon, 0x10, 1 << 31);
        self.set_reg(Unit::LpsysAon, 0x10, 1 << 31);
        // LCPU waits to be let go.
        self.set_reg(Unit::LpsysAon, 0x00, 1 << 2);
        // Both sides' dividers: the bus at the core's clock.
        self.set_reg(Unit::HpsysRcc, 0x24, 1);
        self.set_reg(Unit::LpsysRcc, 0x14, 1);
        self.set_reg(Unit::Pmuc, 0x74, 0x0A50_C015);
        self.set_reg(Unit::Pmuc, 0x94, 0xB);
        self.set_reg(Unit::Pmuc, 0x98, 0xA);
        self.set_reg(Unit::Pmuc, 0x9C, 0xA);
        // Revision B4, of the letter series.
        self.set_reg(Unit::HpsysCfg, 0x04, 0x0F);
        // The pads as they reset: the buttons', which pull as the board's
        // resistors do, and the rest inputs.
        for n in 0..pin::COUNT {
            self.set_reg(Unit::Pinmux, 0x34 + 4 * n as u32, 1 << 6);
        }
        for lptim in &mut self.lptim {
            lptim.arr = 0xFF_FFFF;
        }
    }

    /// A reset of the chip, the board's supplies staying up: what the
    /// always-on domain keeps — the calendar, the backup registers and why
    /// this reset was — it keeps.
    pub fn reset(&mut self, now: u64) {
        let fresh = Sf32::default();
        let kept: Vec<u32> = (0..1024).map(|i| self.reg(Unit::Rtc, 4 * i)).collect();
        let mut old = std::mem::replace(self, fresh);
        for (i, word) in kept.into_iter().enumerate() {
            self.set_reg(Unit::Rtc, 4 * i as u32, word);
        }
        self.rtc = old.rtc;
        self.rtc.init = false;
        self.wake_cause = old.wake_cause;
        self.outside = old.outside;
        self.random = old.random;
        self.trace = std::mem::take(&mut old.trace);
        self.unmodelled = old.unmodelled;
        self.display.frames = old.display.frames;
        self.edges = old.edges;
        self.serial = old.serial;
        self.mpi[1].keep(&old.mpi[1]);
        self.board = old.board;
        self.board.reset();
        self.bt.keep(old.bt, now);
        for lptim in &mut self.lptim {
            lptim.since = None;
        }
        self.display.low_since = Some(now);
        self.pins_changed(now);
        self.gpio_isr = [0; 2];
        self.reschedule(now);
    }

    /// HCPU's clock, and its buses', as HPSYS_RCC selects and divides them.
    pub fn clocks(&self) -> crate::clock::Clocks {
        let csr = self.reg(Unit::HpsysRcc, 0x20);
        let cfgr = self.reg(Unit::HpsysRcc, 0x24);
        let dll = self.reg(Unit::HpsysRcc, 0x2C);
        let system = match csr & 3 {
            3 if dll & 1 != 0 => (u64::from(dll >> 2 & 0xF) + 1) * 24_000_000 >> (dll >> 13 & 1),
            _ => 48_000_000,
        };
        let mut clocks = crate::clock::Clocks::reset(system / u64::from(cfgr & 0xFF).max(1));
        // The peripheral buses', each divided by a power of two.
        clocks.pclk[0] = clocks.hclk >> (cfgr >> 8 & 7);
        clocks.pclk[1] = clocks.hclk >> (cfgr >> 12 & 7);
        clocks
    }

    // --- pins -----------------------------------------------------------

    fn press_pin(&mut self, at: usize, down: bool) {
        if let Some(&(_, high)) = BUTTON_PINS.iter().find(|&&(p, _)| p == at) {
            self.outside[at] = Some(down == high);
        }
    }

    fn driven(&self, at: usize) -> Option<bool> {
        let bank = 0x80 * (at as u32 / 32);
        let bit = 1 << (at % 32);
        (self.reg(Unit::Gpio, bank + 0x10) & bit != 0).then(|| self.reg(Unit::Gpio, bank + 0x04) & bit != 0)
    }

    fn level(&self, at: usize) -> bool {
        if let Some(level) = self.driven(at) {
            return level;
        }
        let part = match at {
            pin::ACCEL_INT => Some(self.board.accel.line()),
            pin::TOUCH_INT => Some(self.board.touch.line()),
            pin::PMIC_INT => Some(self.board.pmic.line()),
            _ => None,
        };
        part.or(self.outside[at]).unwrap_or_else(|| {
            // Nobody holds it: its own pull does.
            let pad = self.reg(Unit::Pinmux, 0x34 + 4 * at as u32);
            pad >> 4 & 0b11 == 0b11
        })
    }

    /// Works out what every pin reads, after something that may have moved
    /// one, and gives the interrupts and the board's parts what changed.
    fn pins_changed(&mut self, now: u64) {
        let before = self.levels;
        let mut levels = 0;
        for at in 0..pin::COUNT {
            levels |= u64::from(self.level(at)) << at;
        }
        self.levels = levels;
        let changed = before ^ levels;
        for bank in 0..2 {
            let at = 0x80 * bank as u32;
            let (level, moved) = ((levels >> (32 * bank)) as u32, (changed >> (32 * bank)) as u32);
            let edge = self.reg(Unit::Gpio, at + 0x28);
            let (high, low) = (self.reg(Unit::Gpio, at + 0x34), self.reg(Unit::Gpio, at + 0x40));
            let enabled = self.reg(Unit::Gpio, at + 0x1C);
            let edges = moved & edge & (level & high | !level & low);
            let held = !edge & (level & high | !level & low);
            self.gpio_isr[bank] |= (edges | held) & enabled;
        }
        if changed == 0 {
            return;
        }
        for port in 0..3 {
            let (old, new) = ((before >> (16 * port)) as u16, (levels >> (16 * port)) as u16);
            if old != new {
                self.edges.push(Edge { port: port as u8, before: old, after: new });
            }
        }
        let moved = |at: usize| changed >> at & 1 != 0;
        let high = |at: usize| levels >> at & 1 != 0;
        if moved(pin::BACKLIGHT) {
            self.backlight_pin(high(pin::BACKLIGHT), now);
        }
        if (moved(pin::VDDP) || moved(pin::VDD_3V2)) && !(high(pin::VDDP) && high(pin::VDD_3V2)) {
            // Without its supplies the panel forgets.
            self.display.pixels.fill(0);
            self.display.frames += 1;
        }
        if moved(pin::VDD_3V2) || moved(pin::TOUCH_RESET) {
            self.board.touch.power(high(pin::VDD_3V2) && high(pin::TOUCH_RESET), now);
        }
        if moved(pin::HAPTICS_RESET) {
            self.board.haptics.power(high(pin::HAPTICS_RESET));
        }
    }

    /// The backlight driver counts its pin's rising edges: the first is
    /// full brightness, each after it a step of sixteen dimmer, and round
    /// again. Low for longer than 2.5 ms it is off.
    fn backlight_pin(&mut self, high: bool, now: u64) {
        if high {
            let off = self.display.low_since.is_none_or(|since| now - since > 2500 * US);
            self.display.pulses = if off || self.display.pulses == 0 { 1 } else { self.display.pulses % 16 + 1 };
            self.display.low_since = None;
        } else {
            self.display.low_since = Some(now);
        }
    }

    /// How bright the backlight is, 0 to 100.
    pub fn backlight_percent(&self, now: u64) -> u8 {
        match self.display.low_since {
            Some(since) if now - since > 2500 * US => 0,
            _ if self.display.pulses == 0 => 0,
            _ => ((17 - u32::from(self.display.pulses)) * 100 / 16) as u8,
        }
    }

    /// Something outside holds a pin at a level, or lets go. Port 0's pins
    /// are the watch's buttons, as the emulator's machine has them — a level
    /// is the button down — and the chip's own are ports 1 to 3, sixteen
    /// each.
    pub fn drive(&mut self, port: usize, pin: u8, level: Option<bool>, now: u64) {
        match port {
            0 => {
                let Some(&(at, _)) = BUTTON_PINS.get(usize::from(pin)) else { return };
                self.press_pin(at, level == Some(true));
                if self.off && at == pin::BACK && level == Some(true) {
                    // The button that wakes it from being off.
                    self.off = false;
                    self.wake_cause = WSR_PIN0;
                    self.wants_reset = true;
                }
            }
            _ => {
                let at = 16 * (port - 1) + usize::from(pin);
                if at < pin::COUNT {
                    self.outside[at] = level;
                }
            }
        }
        self.pins_changed(now);
        self.reschedule(now);
    }

    /// The buttons held, a bit each.
    pub fn buttons(&self) -> u8 {
        BUTTON_PINS.iter().enumerate().fold(0, |held, (i, &(at, high))| held | u8::from(self.outside[at] == Some(high)) << i)
    }

    /// Each sixteen pins: what they read, what is driven out, and a MODER of
    /// which are outputs.
    pub fn ports(&self) -> Vec<(u16, u16, u32)> {
        (0..3)
            .map(|port| {
                let (mut out, mut mode) = (0, 0);
                for n in 0..16 {
                    let at = 16 * port + n;
                    if at < pin::COUNT {
                        if let Some(level) = self.driven(at) {
                            out |= u16::from(level) << n;
                            mode |= 1 << (2 * n);
                        }
                    }
                }
                ((self.levels >> (16 * port)) as u16, out, mode)
            })
            .collect()
    }

    // --- the world ------------------------------------------------------

    pub fn set_world(&mut self, world: World, now: u64) {
        self.board.set_world(world, now);
        self.pins_changed(now);
        self.reschedule(now);
    }

    /// Asks something of the phone in the watch's reach.
    pub fn ask_phone<R>(&mut self, now: u64, ask: impl FnOnce(&mut crate::ble::Central) -> R) -> R {
        let answer = ask(self.bt.phone_mut());
        self.reschedule(now);
        answer
    }

    pub fn world(&self) -> &World {
        &self.board.world
    }

    pub fn touch(&mut self, at: Option<(u16, u16)>, now: u64) {
        self.board.touch.finger(at, now);
        self.pins_changed(now);
        self.reschedule(now);
    }

    /// Whether the motor is running.
    pub fn vibrating(&self) -> bool {
        self.board.haptics.running()
    }

    /// How many times it has started.
    pub fn buzzes(&self) -> u64 {
        self.board.haptics.starts
    }

    /// How many samples the microphone would take now, to have a fifth of a
    /// second in hand: none while it is off, or at any rate but 16,000 a
    /// second, which is what it is given.
    pub fn listening(&self) -> usize {
        if self.pdm.is_none() {
            return 0;
        }
        let (words, took) = self.pdm_chunk();
        let rate = u64::from(words) * 2 * SECOND / took.max(1);
        if rate.abs_diff(u64::from(Speech::RATE)) > 100 { 0 } else { (Speech::RATE as usize / 5).saturating_sub(self.heard.len()) }
    }

    /// Sound from outside, for the microphone to hear next.
    pub fn hear(&mut self, samples: impl Iterator<Item = i16>) {
        self.heard.extend(samples);
    }

    /// Someone speaks near the microphone, for so long.
    pub fn speak(&mut self, ms: u32) {
        self.speech = Speech { at: 0, samples: ms.saturating_mul(Speech::RATE / 1000) };
    }

    pub fn flick(&mut self) {
        self.board.flick();
    }

    pub fn set_wall(&mut self, seconds: u64, now: u64) {
        self.rtc.base = seconds;
        self.rtc.since = now;
    }

    pub fn wall(&self, now: u64) -> u64 {
        self.rtc.seconds(now)
    }

    // --- registers ------------------------------------------------------

    pub fn read(&mut self, addr: u32, _size: u32, now: u64) -> Option<u32> {
        let (unit, offset) = unit(addr)?;
        Some(match (unit, offset) {
            (Unit::Usart1 | Unit::Usart2 | Unit::Usart3, 0x24) => {
                let uart = &mut self.uart[unit as usize - Unit::Usart1 as usize];
                let byte = uart.rdr.take();
                u32::from(byte.unwrap_or(0))
            }
            (Unit::Mpi1 | Unit::Mpi2, 0x04) => self.mpi[unit as usize - Unit::Mpi1 as usize].pop(),
            // Reading a mailbox's mutex takes it, if it was free.
            (Unit::Mailbox2, 0x14) => {
                let free = !self.mutex;
                self.mutex = true;
                u32::from(free) << 31 | 1
            }
            (Unit::Trng, 0x30..=0x4C) => {
                self.random ^= self.random << 13;
                self.random ^= self.random >> 7;
                self.random ^= self.random << 17;
                (self.random >> 16) as u32
            }
            _ => self.peek(addr, now),
        })
    }

    pub fn peek(&self, addr: u32, now: u64) -> u32 {
        let Some((unit, offset)) = unit(addr) else { return 0 };
        match unit {
            Unit::Dmac1 => self.dmac[0].read(offset),
            Unit::Dmac2 => self.dmac[1].read(offset),
            Unit::Usart1 | Unit::Usart2 | Unit::Usart3 => {
                let uart = &self.uart[unit as usize - Unit::Usart1 as usize];
                match offset {
                    0x00 => uart.cr1,
                    0x04 => uart.cr2,
                    0x08 => uart.cr3,
                    0x0C => uart.brr,
                    0x1C => uart.isr(),
                    0x24 => u32::from(uart.rdr.unwrap_or(0)),
                    0x2C => uart.miscr,
                    _ => self.reg(unit, offset),
                }
            }
            Unit::I2c1 | Unit::I2c2 | Unit::I2c3 | Unit::I2c4 => self.i2c[unit as usize - Unit::I2c1 as usize].read(offset),
            Unit::Mpi1 | Unit::Mpi2 => self.mpi[unit as usize - Unit::Mpi1 as usize].read(offset),
            Unit::Lptim1 => self.lptim[0].read(offset, now),
            Unit::Lptim2 => self.lptim[1].read(offset, now),
            Unit::Crypto => self.crypto.read(offset),
            Unit::BtRfc | Unit::BtMac | Unit::BtPhy => {
                let stored = self.reg(unit, offset);
                self.radio.read(unit, offset, stored, |u, o| self.reg(u, o), now)
            }
            Unit::Gpio => {
                let (bank, register) = ((offset / 0x80) as usize, offset % 0x80);
                match register {
                    0x00 if bank < 2 => (self.levels >> (32 * bank)) as u32,
                    0x4C if bank < 2 => self.gpio_isr[bank],
                    // Each register's set and clear ports read as it.
                    0x08 | 0x0C => self.reg(unit, offset & !0x7F | 0x04),
                    0x14 | 0x18 => self.reg(unit, offset & !0x7F | 0x10),
                    0x20 | 0x24 => self.reg(unit, offset & !0x7F | 0x1C),
                    0x2C | 0x30 => self.reg(unit, offset & !0x7F | 0x28),
                    0x38 | 0x3C => self.reg(unit, offset & !0x7F | 0x34),
                    0x44 | 0x48 => self.reg(unit, offset & !0x7F | 0x40),
                    _ => self.reg(unit, offset),
                }
            }
            Unit::HpsysRcc => match offset {
                // Each enable's set and clear ports read as it; a DLL is
                // locked as soon as it is on.
                0x10 | 0x18 => self.reg(unit, 0x08),
                0x14 | 0x1C => self.reg(unit, 0x0C),
                0x2C | 0x30 => {
                    let dll = self.reg(unit, offset) & !(1 << 31);
                    dll | (dll & 1) << 31
                }
                0x34 => {
                    let cal = self.reg(unit, offset) & !(1 << 31);
                    cal | (cal >> 30 & 1) << 31
                }
                // The crystal's cycles in a measurement, and the RC's: at
                // the trim it needs, the same.
                0x38 => {
                    let length = self.reg(unit, 0x34) & 0xFFFF;
                    let trim = (self.reg(Unit::Pmuc, 0x74) >> 5 & 0x3FF) as i32;
                    let hrc = length as i32 + (trim - HRC48_TRIM) * 8;
                    length << 16 | (hrc.clamp(0, 0xFFFF) as u32)
                }
                _ => self.reg(unit, offset),
            },
            Unit::HpsysAon => match offset {
                0x10 => {
                    let acr = self.reg(unit, offset) & !(1 << 31);
                    acr | 1 << 31
                }
                0x24 => self.wake_status(),
                // Asked to be up, the other half is.
                0x2C => self.reg(unit, offset) & 1 | 1 << 4 | (self.reg(unit, offset) & 1) << 5,
                _ => self.reg(unit, offset),
            },
            Unit::LpsysAon => match offset {
                0x10 => self.reg(unit, offset) | 1 << 31,
                0x40 => self.reg(unit, offset) & !(1 << 4),
                _ => self.reg(unit, offset),
            },
            Unit::HpsysCfg => match offset {
                0x14 => self.rtc.registers(now).0,
                0x18 => self.rtc.registers(now).1,
                _ => self.reg(unit, offset),
            },
            Unit::Rtc => match offset {
                0x00 => self.rtc.registers(now).0,
                0x04 => self.rtc.registers(now).1,
                0x0C => {
                    let fresh = !self.rtc.init && self.rtc.rsf_cleared.is_none_or(|at| now / LRC10_PS > at / LRC10_PS);
                    let init = u32::from(self.rtc.init);
                    self.reg(unit, offset) & !(1 << 7 | 0b11 << 9) | u32::from(fresh) << 7 | init << 9 | init << 10
                }
                0x10 => self.rtc.psclr,
                _ => self.reg(unit, offset),
            },
            Unit::Pmuc => match offset {
                0x08 => self.wake_cause,
                0x1C => {
                    let cr = self.reg(unit, offset) & !(1 << 31);
                    cr | (cr & 1) << 31
                }
                _ => self.reg(unit, offset),
            },
            Unit::Efuse => match offset {
                // A bank's words are there as soon as asked for.
                0x08 => self.reg(unit, 0x00) & 1,
                0x30..=0xAC => efuse(offset - 0x30),
                _ => self.reg(unit, offset),
            },
            Unit::Trng => match offset {
                0x04 => self.reg(unit, 0x04),
                0x10..=0x2C => 0x5EED_0000 | offset,
                0x50 => self.reg(unit, offset) | (self.reg(unit, offset) >> 4 & 1) << 5,
                _ => self.reg(unit, offset),
            },
            Unit::Crc => match offset {
                0x00 => crc_out(self.crc, self.reg(unit, 0x08)),
                0x04 => 1,
                _ => self.reg(unit, offset),
            },
            Unit::Gpadc => match offset {
                0x24 => self.radio.detector(self.reg(Unit::BtRfc, 0x824)),
                0x44 => self.reg(unit, offset),
                _ => self.reg(unit, offset),
            },
            Unit::Tsen => match offset {
                // m°C = (code + 3000) * 2971 / 40 - 277539
                0x04 => ((self.board.world.decicelsius * 100 + 277_539) * 40 / 2971 - 3000).clamp(0, 0xFFF) as u32,
                _ => self.reg(unit, offset),
            },
            Unit::Wdt1 => match offset {
                0x14 => u32::from(self.wdt.active) << 1,
                _ => self.reg(unit, offset),
            },
            Unit::Lcdc => match offset {
                0x04 => u32::from(self.display.began.is_some()),
                lcdc::IRQ => self.display.irq,
                0x90 => u32::from(self.display.began.is_some()) << 3,
                _ => self.reg(unit, offset),
            },
            Unit::Mailbox1 => match offset {
                0x0C | 0x10 => self.bt.bells_unanswered(),
                0x14 | 0x2C => 1 << 31,
                _ => self.reg(unit, offset),
            },
            Unit::Mailbox2 => match offset {
                0x0C => self.bells,
                0x10 => self.bells & self.reg(unit, 0x00),
                0x14 => u32::from(!self.mutex) << 31 | 1,
                _ => self.reg(unit, offset),
            },
            _ => self.reg(unit, offset),
        }
    }

    pub fn write(&mut self, addr: u32, value: u32, size: u32, now: u64, flash: &mut [u8]) -> Option<()> {
        let (unit, offset) = unit(addr)?;
        match unit {
            Unit::Dmac1 => self.dmac[0].write(offset, value),
            Unit::Dmac2 => self.dmac[1].write(offset, value),
            Unit::Usart1 | Unit::Usart2 | Unit::Usart3 => self.write_uart(unit as usize - Unit::Usart1 as usize, offset, value, now),
            Unit::I2c1 | Unit::I2c2 | Unit::I2c3 | Unit::I2c4 => {
                let n = unit as usize - Unit::I2c1 as usize;
                self.i2c[n].write(offset, value, now);
            }
            Unit::Mpi1 | Unit::Mpi2 => {
                let mpi = &mut self.mpi[unit as usize - Unit::Mpi1 as usize];
                // A word for a command not yet given only waits: a page of
                // them is most of what programming the flash is.
                self.quiet = offset == 0x04 && !mpi.waiting();
                mpi.write(offset, value, size, now, flash);
                if self.quiet {
                    return Some(());
                }
            }
            Unit::Lptim1 => self.lptim[0].write(offset, value, now),
            Unit::Lptim2 => self.lptim[1].write(offset, value, now),
            Unit::Crypto => self.crypto.write(offset, value),
            Unit::Gpio => self.write_gpio(offset, value, now),
            Unit::Pinmux => {
                self.set_reg(unit, offset, value);
                self.pins_changed(now);
            }
            Unit::Lcdc => self.write_lcdc(offset, value, now),
            Unit::HpsysRcc => match offset {
                0x10 | 0x14 => self.set_reg(unit, offset - 8, self.reg(unit, offset - 8) | value),
                0x18 | 0x1C => self.set_reg(unit, offset - 16, self.reg(unit, offset - 16) & !value),
                _ => self.set_reg(unit, offset, value),
            },
            Unit::HpsysAon => match offset {
                0x28 => self.woken &= !value,
                _ => self.set_reg(unit, offset, value),
            },
            Unit::LpsysAon => {
                let held = self.reg(unit, 0) & 1 << 2 != 0;
                self.set_reg(unit, offset, value);
                if held && offset == 0 && value & 1 << 2 == 0 {
                    self.bt.start(now);
                }
            }
            Unit::Rtc => match offset {
                0x00 => self.rtc.tr = value,
                0x04 => self.rtc.dr = value,
                0x0C => {
                    if value & 1 << 7 == 0 {
                        self.rtc.rsf_cleared = Some(now);
                    }
                    match (value & 1 << 10 != 0, self.rtc.init) {
                        (true, false) => {
                            (self.rtc.tr, self.rtc.dr) = self.rtc.registers(now);
                            self.rtc.init = true;
                        }
                        (false, true) => {
                            // Not set, it goes on from where it is.
                            let was = Rtc { init: false, ..self.rtc.clone() }.registers(now);
                            if (self.rtc.tr >> 11, self.rtc.dr) != (was.0 >> 11, was.1) {
                                self.rtc.base = self.rtc.set();
                                self.rtc.since = now;
                            }
                            self.rtc.init = false;
                        }
                        _ => {}
                    }
                    self.set_reg(unit, offset, value & !(1 << 7 | 0b11 << 9));
                }
                0x10 => {
                    self.rtc.settle(now);
                    self.rtc.psclr = value;
                }
                _ => self.set_reg(unit, offset, value),
            },
            Unit::Pmuc => match offset {
                0x00 => {
                    let rising = value & !self.reg(unit, 0);
                    self.set_reg(unit, offset, value & !(1 << 2));
                    if rising & 1 << 2 != 0 {
                        self.wake_cause = 0;
                        self.wants_reset = true;
                    }
                    if rising & 1 << 1 != 0 {
                        self.off = true;
                        self.display.pixels.fill(0);
                        self.display.frames += 1;
                    }
                }
                0x0C => self.wake_cause &= !value,
                _ => self.set_reg(unit, offset, value),
            },
            Unit::Efuse => match offset {
                // DONE goes with the request.
                0x08 => self.set_reg(unit, 0x00, self.reg(unit, 0x00) & !(value & 1)),
                _ => self.set_reg(unit, offset, value),
            },
            Unit::Trng => match offset {
                0x00 => {
                    let status = self.reg(unit, 4) | (value & 1) << 1 | (value >> 1 & 1) << 3;
                    self.set_reg(unit, 4, status);
                    self.set_reg(unit, 0, value & !0b11);
                }
                _ => self.set_reg(unit, offset, value),
            },
            Unit::Crc => match offset {
                0x00 => self.crc = crc_in(self.crc, value, self.reg(unit, 0x08), self.reg(unit, 0x14)),
                0x08 => {
                    if value & 1 != 0 {
                        self.crc = self.reg(unit, 0x10);
                    }
                    self.set_reg(unit, offset, value & !1);
                }
                _ => self.set_reg(unit, offset, value),
            },
            Unit::Gpadc => match offset {
                0x38 => {
                    if value & 1 << 1 != 0 {
                        self.set_reg(unit, 0x44, self.reg(unit, 0x44) | 1 << 2);
                    }
                    self.set_reg(unit, offset, value & !(1 << 1));
                }
                0x44 => {
                    let status = if value & 1 != 0 { 0 } else { self.reg(unit, 0x44) & 1 << 2 };
                    self.set_reg(unit, offset, value & 0b10 | status);
                }
                _ => self.set_reg(unit, offset, value),
            },
            Unit::Tsen => match offset {
                0x00 => {
                    // RUN: a conversion, which takes a few milliseconds.
                    if value & TSEN_RUN != 0 && self.reg(unit, 0) & TSEN_RUN == 0 {
                        self.tsen = Some(now + 4 * MS);
                    }
                    self.set_reg(unit, offset, value & !TSEN_RUN);
                }
                0x08 => {
                    let status = if value & 1 != 0 { 0 } else { self.reg(unit, 8) & 1 << 2 };
                    self.set_reg(unit, offset, value & 0b10 | status);
                }
                _ => self.set_reg(unit, offset, value),
            },
            Unit::Wdt1 => match offset {
                0x0C => match value {
                    0x76 => self.wdt = Watchdog { active: true, fed: now },
                    0x34 => self.wdt.active = false,
                    _ => {}
                },
                _ => self.set_reg(unit, offset, value),
            },
            Unit::Pdm => {
                self.set_reg(unit, offset, value);
                if self.reg(unit, 0) & 1 == 0 {
                    self.pdm = None;
                    self.speech.unheard();
                    self.heard.clear();
                }
            }
            Unit::Mailbox1 => match offset {
                0x04 => self.bt.ring(value, now),
                0x08 => {}
                _ => self.set_reg(unit, offset, value),
            },
            Unit::Mailbox2 => match offset {
                0x08 => self.bells &= !value,
                0x14 => self.mutex &= value & 1 << 31 == 0,
                _ => self.set_reg(unit, offset, value),
            },
            Unit::BtMac => {
                self.set_reg(unit, offset, value);
                self.radio.written(offset, value, now);
            }
            _ => self.set_reg(unit, offset, value),
        }
        self.reschedule(now);
        Some(())
    }

    fn write_gpio(&mut self, offset: u32, value: u32, now: u64) {
        let bank = offset & !0x7F;
        if bank > 0x80 {
            return;
        }
        // DOR, DOER, IER, ITR, IPHR and IPLR, each with a port that sets
        // bits and one that clears them.
        match offset & 0x7F {
            0x04 | 0x10 | 0x1C | 0x28 | 0x34 | 0x40 => self.set_reg(Unit::Gpio, offset, value),
            0x08 | 0x14 | 0x20 | 0x2C | 0x38 | 0x44 => self.set_reg(Unit::Gpio, offset - 4, self.reg(Unit::Gpio, offset - 4) | value),
            0x0C | 0x18 | 0x24 | 0x30 | 0x3C | 0x48 => self.set_reg(Unit::Gpio, offset - 8, self.reg(Unit::Gpio, offset - 8) & !value),
            0x4C => self.gpio_isr[bank as usize / 0x80] &= !value,
            _ => self.set_reg(Unit::Gpio, offset, value),
        }
        self.pins_changed(now);
    }

    fn write_uart(&mut self, port: usize, offset: u32, value: u32, now: u64) {
        let uart = &mut self.uart[port];
        match offset {
            0x00 => {
                // Sending begins done.
                if value & 0b1001 == 0b1001 && uart.cr1 & 0b1001 != 0b1001 {
                    uart.tc = true;
                }
                uart.cr1 = value;
            }
            0x04 => uart.cr2 = value,
            0x08 => uart.cr3 = value,
            0x0C => uart.brr = value,
            0x20 => {
                uart.ore &= value & 1 << 3 == 0;
                uart.idle &= value & 1 << 4 == 0;
                uart.tc &= value & 1 << 6 == 0;
            }
            0x28 => {
                self.serial.push(usart::Byte { port: port as u8, byte: value as u8 });
                uart.tc = false;
                if uart.shifting.is_some() {
                    uart.held = true;
                } else {
                    uart.shifting = Some(now + uart.frame());
                }
            }
            0x2C => uart.miscr = value,
            _ => {}
        }
    }

    /// A byte arriving on a USART's line: false if it is not listening.
    pub fn receive(&mut self, port: usize, byte: u8, now: u64) -> bool {
        let Some(uart) = self.uart.get_mut(port).filter(|uart| uart.receiving()) else { return false };
        let after = uart.incoming.back().map_or(now, |&(at, _)| at.max(now));
        uart.incoming.push_back((after + uart.frame(), byte));
        self.reschedule(now);
        true
    }

    // --- the display ----------------------------------------------------

    /// How long a line of the panel's scan is: VCK's width, in cycles of
    /// the bus clock.
    fn line_time(&self) -> u64 {
        let hclk = self.clocks().core.max(1);
        u64::from(self.reg(Unit::Lcdc, lcdc::PAR_CONF5) >> 16).max(1) * (SECOND / hclk)
    }

    fn frame_lines(&self) -> u64 {
        u64::from(self.reg(Unit::Lcdc, lcdc::PAR_CONF1) >> 16) + 1
    }

    fn write_lcdc(&mut self, offset: u32, value: u32, now: u64) {
        if offset == lcdc::IRQ {
            self.display.irq &= !value;
            return;
        }
        let before = self.reg(Unit::Lcdc, offset);
        self.set_reg(Unit::Lcdc, offset, value);
        if offset != lcdc::PAR_CTRL {
            return;
        }
        if value & 1 != 0 && before & 1 == 0 && self.display.began.is_none() {
            self.display.began = Some(now);
            self.display.end = Some(now + self.frame_lines() * self.line_time());
        }
        if let Some(began) = self.display.began {
            if value >> 16 != before >> 16 || self.display.line.is_none() && began == now {
                let at = began + u64::from(value >> 16).min(self.frame_lines()) * self.line_time();
                self.display.line = (at >= now).then_some(at);
            }
        }
    }

    /// The frame all sent: what the layer covers, into the panel.
    fn latch(&mut self, mem: &DmaPort) {
        let config = self.reg(Unit::Lcdc, lcdc::LAYER0_CONFIG);
        if config & 1 << 28 == 0 || !(self.levels >> pin::VDDP & 1 != 0 && self.levels >> pin::VDD_3V2 & 1 != 0) {
            return;
        }
        let width = (config >> 13 & 0x1FFF) as usize;
        let (tl, br) = (self.reg(Unit::Lcdc, lcdc::LAYER0_TL), self.reg(Unit::Lcdc, lcdc::LAYER0_BR));
        let (x0, y0) = ((tl & 0x7FF) as usize, (tl >> 16 & 0x7FF) as usize);
        let (x1, y1) = ((br & 0x7FF) as usize, (br >> 16 & 0x7FF) as usize);
        let source = self.reg(Unit::Lcdc, lcdc::LAYER0_SRC);
        // The layer is as many lines again as the picture has: the panel
        // takes each in two halves, the high bits and the low.
        let rows = (y1 + 1).saturating_sub(y0) / 2;
        for row in 0..rows.min(PANEL.saturating_sub(y0)) {
            let step = (row * width) as u32;
            let from = if config & 1 << 30 != 0 { source.wrapping_sub(step) } else { source.wrapping_add(step) };
            let columns = (x1 + 1).saturating_sub(x0).min(width).min(PANEL.saturating_sub(x0));
            let Some(line) = mem.read(from, columns) else { continue };
            for (x, pixel) in line.iter().enumerate() {
                // RRrGGgBB, of which the panel has the top two bits of each.
                self.display.pixels[(y0 + row) * PANEL + x0 + x] = pixel >> 2 & 0x30 | pixel >> 1 & 0x0C | pixel & 3;
            }
        }
        self.display.frames += 1;
    }

    /// What the watch shows: the panel, which is mounted upside down.
    pub fn screen(&self) -> Screen {
        let palette = (0..64u8)
            .map(|c| {
                let level = |bits: u8| (bits & 3) * 85;
                u32::from(level(c >> 4)) << 16 | u32::from(level(c >> 2)) << 8 | u32::from(level(c))
            })
            .collect();
        let indices = self.display.pixels.iter().rev().copied().collect();
        Screen { width: PANEL, height: PANEL, pixels: Pixels::Indexed { indices, palette } }
    }

    pub fn frames(&self) -> u64 {
        self.display.frames
    }

    // --- power ----------------------------------------------------------

    /// HPSYS_AON's WSR: what would wake HCPU from deep sleep.
    fn wake_status(&self) -> u32 {
        let gpio = self.gpio_isr != [0; 2];
        let lptim = self.lptim[0].isr & 1 << 10 != 0;
        self.woken | u32::from(gpio) << 1 | u32::from(lptim) << 2 | u32::from(self.bells != 0) << 7
    }

    /// The interrupt lines asserted.
    pub fn interrupts(&self) -> [u32; 8] {
        let mut lines = [0u32; 8];
        let mut assert = |n: u32, on: bool| lines[n as usize / 32] |= u32::from(on) << (n % 32);
        assert(irq::AON, self.wake_status() & self.reg(Unit::HpsysAon, 0x20) != 0);
        for (dmac, first) in self.dmac.iter().zip([irq::DMAC1, irq::DMAC2]) {
            let pending = dmac.pending();
            for n in 0..8 {
                assert(first + n, pending >> n & 1 != 0);
            }
        }
        for (lptim, n) in self.lptim.iter().zip([irq::LPTIM1, irq::LPTIM2]) {
            assert(n, lptim.isr & lptim.ier != 0);
        }
        assert(irq::MAILBOX2, self.bells & self.reg(Unit::Mailbox2, 0) != 0);
        assert(irq::USART1, self.uart[0].pending());
        for (i2c, n) in self.i2c.iter().zip([irq::I2C1, irq::I2C2, irq::I2C3, irq::I2C4]) {
            assert(n, i2c.pending());
        }
        let setting = self.reg(Unit::Lcdc, lcdc::SETTING);
        assert(irq::LCDC, self.display.irq & lcdc::IRQ_EOF != 0 && setting & 1 != 0 || self.display.irq & lcdc::IRQ_LINE != 0 && setting & 1 << 4 != 0);
        assert(irq::GPIO, self.gpio_isr != [0; 2]);
        lines
    }

    // --- time -----------------------------------------------------------

    pub fn due(&self) -> Option<u64> {
        self.due
    }

    /// When the watchdog runs out: its count, of the 32 kHz clock.
    fn watchdog_due(&self) -> Option<u64> {
        let slow = self.reg(Unit::Pmuc, 0) & 1 == 0;
        let period = if slow { LRC10_PS } else { LRC32_PS };
        self.wdt.active.then(|| self.wdt.fed + u64::from(self.reg(Unit::Wdt1, 0)).max(1) * period)
    }

    /// Works out when the next thing happens by itself.
    fn reschedule(&mut self, now: u64) {
        if self.off {
            self.due = None;
            return;
        }
        if self.pdm.is_none() && self.reg(Unit::Pdm, 0) & 1 << 6 != 0 && self.reg(Unit::Pdm, 0) & 1 != 0 && self.dmac[0].channel(REQ_PDM_L).is_some() {
            self.pdm = Some(now + self.pdm_chunk().1);
        }
        let mut due = u64::MAX;
        let mut soonest = |at: Option<u64>| due = due.min(at.unwrap_or(u64::MAX));
        soonest(self.lptim[0].due(now));
        soonest(self.lptim[1].due(now));
        for uart in &self.uart {
            soonest(uart.due());
        }
        for i2c in &self.i2c {
            soonest(i2c.due());
        }
        for mpi in &self.mpi {
            soonest(mpi.due());
        }
        soonest(self.display.line);
        soonest(self.display.end);
        soonest(self.board.due());
        soonest(self.watchdog_due());
        soonest(self.radio.due());
        soonest(self.bt.due());
        soonest(self.pdm);
        soonest(self.tsen);
        // The shadows' next copy, while someone waits for one.
        soonest(self.rtc.rsf_cleared.map(|at| (at / LRC10_PS + 1) * LRC10_PS));
        self.due = (due != u64::MAX).then_some(due);
    }

    /// The samples until the microphone's DMA has something to say, and how
    /// long they take: 9.6 MHz, or the crystal's 48 / 5, divided by the
    /// clock's divider, the filter's rate and its last halving.
    fn pdm_chunk(&self) -> (u32, u64) {
        let (cfg, sinc) = (self.reg(Unit::Pdm, 0), self.reg(Unit::Pdm, 0x08));
        let halving = if self.reg(Unit::Pdm, 0x34) & 1 << 12 != 0 { 4 } else { 2 };
        let ratio = u64::from(cfg >> 2 & 0xF).max(1) * u64::from(sinc & 0xFF).max(1) * halving;
        let words = match self.dmac[0].channel(REQ_PDM_L) {
            Some(n) => {
                let (left, half) = (self.dmac[0].cndtr[n], self.dmac[0].reload[n] / 2);
                if left > half { left - half } else { left }
            }
            None => 1,
        };
        // Two samples to a word.
        (words, u64::from(words) * 2 * ratio * SECOND / 9_600_000)
    }

    pub fn advance(&mut self, now: u64) {
        for lptim in &mut self.lptim {
            // The compare is due in the cycle just begun, if it is.
            if lptim.since.is_some() && lptim.ier & Lptim::OC != 0 && lptim.count(now) == lptim.cmp % lptim.modulus() as u32 {
                lptim.isr |= Lptim::OC;
            }
        }
        for uart in &mut self.uart {
            if uart.shifting.is_some_and(|at| at <= now) {
                uart.shifting = uart.held.then(|| now + uart.frame());
                uart.tc |= !uart.held;
                uart.held = false;
            }
            while let Some(&(at, byte)) = uart.incoming.front().filter(|&&(at, _)| at <= now) {
                uart.incoming.pop_front();
                if uart.cr3 & Uart::DMAR != 0 {
                    self.given.push((REQ_USART1_RX, vec![byte]));
                } else if uart.rdr.is_some() {
                    uart.ore = true;
                } else {
                    uart.rdr = Some(byte);
                }
                uart.quiet = Some(at + uart.frame());
            }
            if uart.quiet.is_some_and(|at| at <= now) {
                uart.quiet = None;
                uart.idle = true;
            }
        }
        for n in 0..self.i2c.len() {
            if self.i2c[n].due().is_some_and(|at| at <= now) {
                if let Some(bytes) = self.i2c[n].advance(&mut self.board, n, now) {
                    self.given.push((REQ_I2C[n], bytes));
                }
            }
        }
        for mpi in &mut self.mpi {
            mpi.advance(now);
        }
        self.board.advance(now);
        if std::mem::take(&mut self.board.pmic.ship) {
            self.off = true;
            self.display.pixels.fill(0);
            self.display.frames += 1;
        }
        if self.display.line.is_some_and(|at| at <= now) {
            self.display.line = None;
            self.display.irq |= lcdc::IRQ_LINE;
        }
        if self.display.end.is_some_and(|at| at <= now) {
            self.display.irq |= lcdc::IRQ_EOF;
            self.display.sent = true;
            self.display.line = None;
            // Left enabled, it scans again.
            if self.reg(Unit::Lcdc, lcdc::PAR_CTRL) & 1 != 0 {
                self.display.began = Some(now);
                self.display.end = Some(now + self.frame_lines() * self.line_time());
                let line = u64::from(self.reg(Unit::Lcdc, lcdc::PAR_CTRL) >> 16).min(self.frame_lines());
                self.display.line = Some(now + line * self.line_time());
            } else {
                self.display.began = None;
                self.display.end = None;
            }
        }
        if self.pdm.is_some_and(|at| at <= now) {
            let (words, _) = self.pdm_chunk();
            let sound = (0..2 * words).flat_map(|_| self.heard.pop_front().unwrap_or_else(|| self.speech.sample()).to_le_bytes()).collect();
            self.given.push((REQ_PDM_L, sound));
            self.pdm = None;
        }
        if self.tsen.is_some_and(|at| at <= now) {
            self.tsen = None;
            self.set_reg(Unit::Tsen, 8, self.reg(Unit::Tsen, 8) | 1 << 2);
        }
        if self.rtc.rsf_cleared.is_some_and(|at| now / LRC10_PS > at / LRC10_PS) {
            self.rtc.rsf_cleared = None;
        }
        if self.watchdog_due().is_some_and(|at| at <= now) {
            self.wdt.active = false;
            self.wake_cause = WSR_WDT1;
            self.wants_reset = true;
        }
        self.radio.advance(now);
        self.pins_changed(now);
        self.reschedule(now);
    }

    /// Everything that masters the bus, as far as it can go: called after
    /// any store to a peripheral, and when time has brought something in.
    pub fn run_dma(&mut self, mem: &mut DmaPort, now: u64) {
        if std::mem::take(&mut self.quiet) {
            return;
        }
        let mut moved = false;
        for (request, bytes) in std::mem::take(&mut self.given) {
            self.dmac[0].give(request, &bytes, mem);
            moved = true;
        }
        for d in 0..2 {
            for n in 0..8 {
                let ccr = self.dmac[d].ccr[n];
                if ccr & (CCR_EN | CCR_MEM2MEM) != CCR_EN | CCR_MEM2MEM || self.dmac[d].cndtr[n] == 0 {
                    continue;
                }
                let items = self.dmac[d].cndtr[n];
                let size = 1u32 << (ccr >> 10 & 3);
                let (peripheral, memory) = (self.dmac[d].cpar[n], self.dmac[d].cm0ar[n]);
                let len = (items * size) as usize;
                if unit(peripheral).is_some_and(|(u, _)| u == Unit::BtCapture) {
                    let samples = self.radio.capture(items as usize, |u, o| self.reg(u, o));
                    mem.write(memory, &samples);
                } else {
                    let (from, to) = if ccr & CCR_DIR != 0 { (memory, peripheral) } else { (peripheral, memory) };
                    if ccr & CCR_PINC != 0 || ccr & CCR_DIR != 0 {
                        if let Some(bytes) = mem.read(from, len) {
                            mem.write(to, &bytes);
                        }
                    }
                }
                self.dmac[d].progress(n, items);
                self.dmac[d].cndtr[n] = 0;
                moved = true;
            }
        }
        if std::mem::take(&mut self.display.sent) {
            self.latch(mem);
        }
        self.crypto.run(mem);
        let radio = self.bt.due();
        if self.bt.run(mem, now) {
            // A bell's sender is who enables it: LCPU, for one to the host.
            self.set_reg(Unit::Mailbox2, 0, self.reg(Unit::Mailbox2, 0) | 1);
            self.bells |= 1;
            moved = true;
        }
        if moved || self.bt.due() != radio {
            self.reschedule(now);
        }
    }

    /// A line for each part on the board's buses.
    pub fn wired(&self) -> Vec<String> {
        self.board.wired()
    }
}

/// The trim at which the 48 MHz RC oscillator matches the crystal.
const HRC48_TRIM: i32 = 0x1A8;
/// TSEN_CTRL's RUN.
const TSEN_RUN: u32 = 1 << 2;

/// The factory's fuses: a word of the four banks. The first is the chip's
/// identity — a Bluetooth address, the sum of its bytes and a mark that it
/// is there — and the second what the tester trimmed the supplies to.
fn efuse(offset: u32) -> u32 {
    const ID: [u8; 8] = {
        let address = [0x01, 0x5A, 0x52, 0xAA, 0x51, 0xC0];
        let mut sum = 0u8;
        let mut i = 0;
        let mut out = [0; 8];
        while i < 6 {
            out[i] = address[i];
            sum = sum.wrapping_add(address[i]);
            i += 1;
        }
        out[6] = sum;
        out[7] = 0xA5;
        out
    };
    match offset {
        0x00 => u32::from_le_bytes([ID[0], ID[1], ID[2], ID[3]]),
        0x04 => u32::from_le_bytes([ID[4], ID[5], ID[6], ID[7]]),
        0x20..=0x3C => 0x0099_9999 * u32::from(offset != 0x2C && offset != 0x30) | 0x9900_0000 * u32::from(offset < 0x2C || offset > 0x30),
        _ => 0,
    }
}

fn crc_width(cr: u32) -> u32 {
    [32, 16, 8, 7][(cr >> 3 & 3) as usize]
}

/// The CRC unit fed a datum: of one to four bytes, reversed as told, most
/// significant bit first.
fn crc_in(crc: u32, value: u32, cr: u32, poly: u32) -> u32 {
    let bytes = (cr >> 1 & 3) + 1;
    let width = crc_width(cr);
    let data = match cr >> 5 & 3 {
        0 => value,
        1 => u32::from_le_bytes(value.to_le_bytes().map(u8::reverse_bits)),
        2 => (value & 0xFFFF).reverse_bits() >> 16 | (value >> 16).reverse_bits() & 0xFFFF_0000,
        _ => value.reverse_bits(),
    };
    // A word goes in as memory has it, its lowest byte first.
    let data = data.swap_bytes();
    let bits = 8 * bytes;
    let (top, mask) = (1u32 << (width - 1), if width == 32 { u32::MAX } else { (1 << width) - 1 });
    let mut crc = crc & mask;
    for i in 0..bits {
        let bit = data >> (31 - i) & 1 != 0;
        let carry = (crc & top != 0) != bit;
        crc = crc << 1 & mask;
        if carry {
            crc ^= poly & mask;
        }
    }
    crc
}

fn crc_out(crc: u32, cr: u32) -> u32 {
    if cr & 1 << 7 != 0 { crc.reverse_bits() >> (32 - crc_width(cr)) } else { crc }
}

/// The sound of someone speaking, to a microphone taking 16,000 samples a
/// second: no words, but what an encoder and an ear find in them, a voice's
/// pitch, wandering, and its loudness, rising and falling with syllables. A
/// quiet room before and after.
#[derive(Clone, Debug, Default)]
struct Speech {
    at: u32,
    samples: u32,
}

impl Speech {
    const RATE: u32 = 16_000;
    const SYLLABLE: u32 = Speech::RATE * 175 / 1000;

    fn sample(&mut self) -> i16 {
        if self.at >= self.samples {
            return 0;
        }
        let n = self.at;
        self.at += 1;
        // Loudest halfway through a syllable, of which each has its pitch.
        let within = n % Speech::SYLLABLE;
        let loud = within.min(Speech::SYLLABLE - within) as i32 * 2 * 3000 / Speech::SYLLABLE as i32;
        let hertz = 110 + n / Speech::SYLLABLE * 37 % 60;
        let period = (Speech::RATE / hertz) as i32;
        let phase = n as i32 % period;
        // A glottis's saw, and the mouth ringing with it.
        let saw = 2000 * phase / period - 1000;
        let ring = if phase / 12 % 2 == 0 { 500 } else { -500 } * (period - phase) / period;
        (loud * (saw + ring) / 1500) as i16
    }

    /// The microphone is off: what was being said is not said again.
    fn unheard(&mut self) {
        if self.at > 0 {
            *self = Speech::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_is_heard_once_and_is_neither_silent_nor_clipped() {
        let mut speech = Speech { at: 0, samples: 16_000 };
        speech.unheard(); // turned off before it began, as a driver does first
        let heard: Vec<i32> = (0..17_000).map(|_| i32::from(speech.sample())).collect();
        let loudest = heard.iter().map(|sample| sample.abs()).max().unwrap();
        assert!((1000..10_000).contains(&loudest), "{loudest}");
        assert!(heard[..16_000].iter().filter(|&&sample| sample == 0).count() < 2_000);
        assert!(heard[16_000..].iter().all(|&sample| sample == 0));
        let mut speech = Speech { at: 0, samples: 100 };
        speech.sample();
        speech.unheard();
        assert_eq!(speech.sample(), 0);
    }

    /// The two sums PebbleOS checks the unit with before it trusts it.
    #[test]
    fn crc_unit_passes_the_firmwares_self_test() {
        const POLY: u32 = 0x04C1_1DB7;
        let sum = |init: u32, cr: u32, swap: bool| {
            let words = b"0123456789abcdef".chunks(4).map(|word| u32::from_le_bytes(word.try_into().unwrap()));
            crc_out(words.fold(init, |crc, word| crc_in(crc, if swap { word.swap_bytes() } else { word }, cr, POLY)), cr)
        };
        assert_eq!(!sum(u32::MAX, 3 << 1 | 1 << 5 | 1 << 7, false), 0x68C4_F033);
        assert_eq!(sum(u32::MAX, 3 << 1, true), 0x50B6_63C0);
    }

    /// A watch whose bootloader is `code`, run for `ms` of its time.
    fn watch(code: &[u16], ms: u64) -> crate::Machine {
        let mut flash = vec![0xFF; 0x1_0000];
        for word in [0x2000_4000u32, 0x1201_0009] {
            flash.extend(word.to_le_bytes());
        }
        flash.extend(code.iter().flat_map(|half| half.to_le_bytes()));
        let mut machine = crate::Machine::new(crate::part::SF32LB52J, &flash).unwrap();
        machine.run_until(ms * 1_000_000_000, u64::MAX);
        machine
    }

    #[test]
    fn the_rom_boots_what_the_flash_table_names() {
        let mut flash = vec![0xFF; 0x4_0000];
        flash[..4].copy_from_slice(&0x5345_4346u32.to_le_bytes());
        let entry = 4 + 3 * 16;
        flash[entry..entry + 16].copy_from_slice(&[0x1203_0000u32, 0x1000, 0x1203_0000, 0].map(u32::to_le_bytes).concat());
        assert_eq!(boot(&flash), 0x1203_0000);
        assert_eq!(boot(&[]), 0x1201_0000, "with no table, where the bootloader is always put");
    }

    /// Software starts the cycle counter for itself, with no debugger there.
    #[test]
    fn a_program_counts_its_own_cycles() {
        // r0 = DEMCR, r1 = TRCENA; r2 = DWT, r3 = CYCCNTENA; then b .
        let code = [
            0xF64E, 0x50FC, 0xF2CE, 0x0000, 0xF04F, 0x7180, 0x6001, 0xF241, 0x0200, 0xF2CE, 0x0200, 0x2301, 0x6013, 0xBF00, 0xBF00, 0x6854, 0xE7FE,
        ];
        let machine = watch(&code, 1);
        assert!((2..200).contains(&machine.cpu.r[4]), "{}", machine.cpu.r[4]);
    }

    /// TT, on SRAM with the MPU off: nobody's region, readable, writable,
    /// Secure's.
    #[test]
    fn tt_says_what_an_address_is() {
        // mov.w r1, #0x20000000; tt r0, r1; b .
        let machine = watch(&[0xF04F, 0x5100, 0xE841, 0xF000, 0xE7FE], 1);
        assert_eq!(machine.cpu.r[0], 1 << 22 | 1 << 19 | 1 << 18);
        assert_eq!(machine.bus.scs.mpu.count, 12);
    }

    #[test]
    fn the_world_changes_around_the_watch() {
        let mut machine = watch(&[0xE7FE], 1);
        assert!(machine.flick());
        assert!(machine.change_world(|world| world.motion = [0, 1000, 0]));
        assert_eq!(machine.round_2().unwrap().world().motion, [0, 1000, 0]);
        assert_eq!((machine.is_watch(), machine.console_uart()), (true, Some(CONSOLE_UART)));
    }
}
