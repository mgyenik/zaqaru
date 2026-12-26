//! The Pebble emulator machine: the board Pebble OS is built for when it
//! is to run under emulation rather than on a watch (its `qemu_pebble`
//! board), around a Cortex-M33.
//!
//! It is not any watch's hardware. Its devices were designed to be
//! emulated — a UART is four registers, the display a framebuffer and a
//! handful more — and the firmware for it is the firmware a watch runs,
//! above its drivers: the same kernel, the same applications, the same
//! screen. So this is the machine a Pebble Round 2 is emulated as, by its
//! own SDK: 260 by 260 pixels, round, 64 colours, four buttons and a
//! touchscreen.
//!
//! Each device is modelled from what Pebble OS's driver for it does (its
//! `drivers/*/qemu.c`, and the devicetree's `dts/qemu/pebble.dtsi`), which
//! is everything the firmware asks of the machine — and, for what no
//! driver asks, from what Pebble OS's own emulator answers when asked:
//! every register here reads, out of reset and after each write tried, as
//! that emulator's does (`tests/pebble_reference.rs`, whose questions and
//! answers `demo/pebble/reference` makes). The emulator was run for that,
//! and its source left unread.
//!
//! | at            | line | what                                         |
//! |---------------|------|----------------------------------------------|
//! | `0x4000_0000` | 0–2  | UART0 to UART2, a page each                  |
//! | `0x4000_3000` | 3, 4 | two timers, which Pebble OS leaves alone     |
//! | `0x4000_5000` | 5    | the clock: wall time, and a millisecond count |
//! | `0x4000_6000` | 6    | the buttons, as four pins                    |
//! | `0x4000_7000` |      | system control: why the machine last reset   |
//! | `0x4000_8000` | 7    | the display, and its backlight               |
//! | `0x4001_0000` |      | the external flash's erases                  |
//! | `0x4001_1000` | 9    | the touchscreen                              |
//! | `0x4001_2000` | 10   | the speaker                                  |
//! | `0x4001_3000` | 11   | the watchdog                                 |
//! | `0x4001_4000` | 12   | UART3                                        |
//!
//! And memory, which the bus holds ([`crate::bus`]): 4 MiB of flash at
//! zero with the firmware in it, 512 KiB of SRAM, 16 MiB of PSRAM, the
//! display's framebuffer at `0x5000_0000`, and the external flash's 32 MiB
//! mapped at `0x1000_0000` — read as memory, and written as a NOR flash is,
//! a store clearing bits that only an erase sets again.
//!
//! The UARTs are the machine's outside. UART1 carries the emulator's own
//! protocol, by which whatever stands for the phone and the world sets the
//! battery's charge, taps the watch, installs an application; UART2 is the
//! debug console — and, in frames among its text, Pebble Protocol's way in,
//! for a phone ([`crate::phone`]); UART3 is for a Bluetooth controller, and
//! there is none.
//! A byte sent is out at once, and a byte arriving waits in the receiver
//! for the firmware to read it: there is no line with a baud rate to wait
//! on.
//!
//! The clock's wall time is what whoever made the machine said it was at
//! power-on ([`Pebble::set_wall`]), plus the machine's own time since: no
//! host clock is read, so a run is a function of its inputs.
//!
//! What no register read can say is modelled as it is most plainly read,
//! and nothing of Pebble OS's depends on it: how fast the two timers count
//! (the core's clock, here — the firmware's tick is SysTick's, and it
//! leaves them alone); when the clock's alarm interrupts (never, here); and
//! how fast the speaker drains (at its sample rate), which plays nothing.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::clock::PS;
pub use crate::gpio::Edge;
use crate::ltdc::{Pixels, Screen};
use crate::trace::{Signal, Trace};
use crate::usart;

/// The emulated CPU's clock: what Pebble OS is told a cycle is.
pub const CORE_HZ: u64 = 64_000_000;

/// Where memory is.
pub const SRAM_SIZE: usize = 512 * 1024;
pub const PSRAM_BASE: u32 = 0x6000_0000;
pub const PSRAM_SIZE: usize = 16 * 1024 * 1024;
pub const FRAMEBUFFER_BASE: u32 = 0x5000_0000;
pub const FRAMEBUFFER_SIZE: usize = 4 * 1024 * 1024;
/// How much of the framebuffer says who wrote each of its words: twice
/// what a Round 2's panel shows, 260 rows of 260 bytes, so that a pixel of
/// the screen can be asked where it came from.
pub const FRAMEBUFFER_MARKED: usize = 128 * 1024;
pub const EXTFLASH_BASE: u32 = 0x1000_0000;
pub const EXTFLASH_SIZE: usize = 32 * 1024 * 1024;

/// The UARTs: their bases, and their lines.
pub const UARTS: [(u32, u32); 4] = [(0x4000_0000, 0), (0x4000_1000, 1), (0x4000_2000, 2), (0x4001_4000, 12)];
/// Which UART carries what, as Pebble OS's board has them.
pub const PROTOCOL_UART: usize = 1;
pub const CONSOLE_UART: usize = 2;

const RTC: u32 = 0x4000_5000;
const GPIO: u32 = 0x4000_6000;
const SYSCTRL: u32 = 0x4000_7000;
const DISPLAY: u32 = 0x4000_8000;
const EXTFLASH: u32 = 0x4001_0000;
const TOUCH: u32 = 0x4001_1000;
const AUDIO: u32 = 0x4001_2000;
const WATCHDOG: u32 = 0x4001_3000;

const IRQ_TIMERS: [u32; 2] = [3, 4];
const IRQ_GPIO: u32 = 6;
const IRQ_DISPLAY: u32 = 7;
const IRQ_TOUCH: u32 = 9;
const IRQ_AUDIO: u32 = 10;
const IRQ_WATCHDOG: u32 = 11;

/// The buttons, as the pins of the GPIO: Back, Up, Select, Down.
pub const BUTTONS: [&str; 4] = ["back", "up", "select", "down"];

/// A UART: a data register, whether it can send and has received, which
/// interrupts are enabled and which are pending.
#[derive(Clone, Debug, Default)]
pub struct Uart {
    /// Bytes that have arrived and not been read.
    pub received: VecDeque<u8>,
    ctrl: u32,
    pending: u32,
}

const UART_DATA: u32 = 0x00;
const UART_STATE: u32 = 0x04;
const UART_CTRL: u32 = 0x08;
const UART_INT: u32 = 0x0C;
const UART_TX: u32 = 1 << 0;
const UART_RX: u32 = 1 << 1;

impl Uart {
    fn state(&self) -> u32 {
        UART_TX | if self.received.is_empty() { 0 } else { UART_RX }
    }

    /// The line is the receive interrupt's, pending and enabled: a level,
    /// which the firmware clears before it empties the receiver.
    fn interrupt(&self) -> bool {
        self.pending & self.ctrl & UART_RX != 0
    }
}

/// Reset reasons, as system control's latch has them.
pub const RESET_POWER_ON: u32 = 1 << 0;
pub const RESET_SOFTWARE: u32 = 1 << 1;
pub const RESET_WATCHDOG: u32 = 1 << 2;

/// The display controller's registers, and the panel they describe.
#[derive(Clone, Debug)]
pub struct Display {
    ctrl: u32,
    pub width: u32,
    pub height: u32,
    /// The pixel format's code: see [`Display::scan`].
    pub format: u32,
    pub pitch: u32,
    /// Bit 0: the panel is round, its corners cut off by `mask`.
    pub flags: u32,
    pub brightness: u32,
    backlight: [u32; 3],
    status: u32,
    /// Whether an update shown raises the display's interrupt.
    interrupts: bool,
    /// For a round panel, how many pixels are cut from each end of each
    /// row of the top half; the bottom half mirrors it.
    pub mask: Vec<u8>,
    /// The shape written and not yet taken up: the controller keeps the
    /// one it has until it is next turned on, and then takes the new one
    /// whole, or none of it.
    asked: Shape,
    palette: Vec<u32>,
    /// How many times the panel has been shown the framebuffer.
    pub frames: u64,
}

const DISP_CTRL: u32 = 0x000;
const DISP_WIDTH: u32 = 0x008;
const DISP_HEIGHT: u32 = 0x00C;
const DISP_FORMAT: u32 = 0x010;
const DISP_FLAGS: u32 = 0x014;
const DISP_BRIGHTNESS: u32 = 0x018;
const DISP_INT_STATUS: u32 = 0x01C;
const DISP_INT_ENABLE: u32 = 0x020;
const DISP_BL_RED: u32 = 0x024;
const DISP_BL_BLUE: u32 = 0x02C;
const DISP_PITCH: u32 = 0x030;
const DISP_MASK: u32 = 0x400;
const DISP_MASK_SIZE: u32 = 512;
const DISP_PALETTE: u32 = 0x800;
const DISP_ENABLE: u32 = 1 << 0;
const DISP_UPDATE: u32 = 1 << 1;
pub const DISP_ROUND: u32 = 1 << 0;

/// A display's shape, as the firmware asks for it: its size, the pixel
/// format's code, the bytes from one row to the next, whether it is round
/// and the mask that rounds it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shape {
    width: u32,
    height: u32,
    format: u32,
    pitch: u32,
    flags: u32,
    mask: Vec<u8>,
}

/// The most pixels a display may be across, or down: the mask has a byte
/// for each row of half that.
const DISP_MOST: u32 = 2 * DISP_MASK_SIZE;

impl Shape {
    /// How many bits a pixel is in the format, if it is one.
    fn bits(format: u32) -> Option<u32> {
        match format {
            1 => Some(1),
            2 => Some(2),
            3 | 4 => Some(4),
            8..=10 => Some(8),
            16 | 17 => Some(16),
            24 => Some(24),
            32 => Some(32),
            _ => None,
        }
    }

    /// Whether the controller takes the shape: a size it can mask, a
    /// format it knows, rows that hold their pixels, and all of it within
    /// the framebuffer.
    fn fits(&self) -> bool {
        let sized = (1..=DISP_MOST).contains(&self.width) && (1..=DISP_MOST).contains(&self.height);
        sized
            && Self::bits(self.format).is_some_and(|bits| u64::from(self.pitch) >= (u64::from(self.width) * u64::from(bits)).div_ceil(8))
            && u64::from(self.pitch) * u64::from(self.height) <= FRAMEBUFFER_SIZE as u64
    }
}

impl Default for Display {
    /// As the machine comes up: a Pebble Time 2's panel, off, until the
    /// firmware says which watch's it is.
    fn default() -> Self {
        let shape = Shape { width: 200, height: 228, format: 8, pitch: 200, flags: 0, mask: vec![0; DISP_MASK_SIZE as usize] };
        Display {
            ctrl: 0,
            width: shape.width,
            height: shape.height,
            format: shape.format,
            pitch: shape.pitch,
            flags: shape.flags,
            brightness: 0xFF,
            backlight: [0xFF; 3],
            status: 0,
            interrupts: false,
            mask: shape.mask.clone(),
            asked: shape,
            palette: vec![0; 256],
            frames: 0,
        }
    }
}

/// What Pebble OS's backlight driver writes as the panel's brightness
/// with the light off, and with it fully on: on this board the light is a
/// brightening of the picture, not a lamp of its own.
const BACKLIGHT_OFF_LEVEL: u32 = 180;
const BACKLIGHT_ON_LEVEL: u32 = 255;

impl Display {
    /// The backlight, from 0, off, to 100. A panel that is off shows no
    /// light, whatever its brightness register holds — which is full, out
    /// of reset.
    pub fn backlight_percent(&self) -> u8 {
        if self.ctrl & 1 == 0 {
            return 0;
        }
        let above = self.brightness.clamp(BACKLIGHT_OFF_LEVEL, BACKLIGHT_ON_LEVEL) - BACKLIGHT_OFF_LEVEL;
        (above * 100 / (BACKLIGHT_ON_LEVEL - BACKLIGHT_OFF_LEVEL)) as u8
    }

    fn read(&self, offset: u32) -> u32 {
        match offset {
            DISP_CTRL => self.ctrl,
            DISP_WIDTH => self.width,
            DISP_HEIGHT => self.height,
            DISP_FORMAT => self.format,
            DISP_FLAGS => self.flags,
            DISP_BRIGHTNESS => self.brightness,
            DISP_INT_STATUS => self.status,
            DISP_INT_ENABLE => self.interrupts as u32,
            DISP_BL_RED..=DISP_BL_BLUE => self.backlight[((offset - DISP_BL_RED) / 4) as usize],
            DISP_PITCH => self.pitch,
            o if (DISP_MASK..DISP_MASK + DISP_MASK_SIZE).contains(&o) => {
                let at = (o - DISP_MASK) as usize;
                u32::from_le_bytes(self.mask[at..at + 4].try_into().unwrap())
            }
            o if (DISP_PALETTE..DISP_PALETTE + 0x400).contains(&o) => self.palette[((o - DISP_PALETTE) / 4) as usize],
            _ => 0,
        }
    }

    fn write(&mut self, offset: u32, value: u32) {
        match offset {
            DISP_CTRL => {
                // Turned on, it takes up the shape it was last given, if
                // that is one it can show.
                if value & DISP_ENABLE != 0 && self.ctrl & DISP_ENABLE == 0 && self.asked.fits() {
                    let Shape { width, height, format, pitch, flags, mask } = self.asked.clone();
                    (self.width, self.height, self.format, self.pitch, self.flags, self.mask) = (width, height, format, pitch, flags, mask);
                }
                self.ctrl = value & DISP_ENABLE;
                // A request to show the framebuffer is met at once: the
                // panel is whatever memory holds when someone looks.
                if value & DISP_UPDATE != 0 {
                    self.frames += 1;
                    self.status |= 1;
                }
            }
            DISP_WIDTH => self.asked.width = value,
            DISP_HEIGHT => self.asked.height = value,
            DISP_FORMAT => self.asked.format = value,
            DISP_FLAGS => self.asked.flags = value & DISP_ROUND,
            DISP_BRIGHTNESS => self.brightness = value & 0xFF,
            DISP_INT_STATUS => self.status &= !value,
            DISP_INT_ENABLE => self.interrupts = value & 1 != 0,
            DISP_BL_RED..=DISP_BL_BLUE => self.backlight[((offset - DISP_BL_RED) / 4) as usize] = value & 0xFF,
            DISP_PITCH => self.asked.pitch = value,
            o if (DISP_MASK..DISP_MASK + DISP_MASK_SIZE).contains(&o) => {
                let at = (o - DISP_MASK) as usize;
                self.asked.mask[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
            o if (DISP_PALETTE..DISP_PALETTE + 0x400).contains(&o) => self.palette[((o - DISP_PALETTE) / 4) as usize] = value & 0x00FF_FFFF,
            _ => {}
        }
    }

    /// The display's line: an update shown and not acknowledged, enabled.
    fn interrupt(&self) -> bool {
        self.interrupts && self.status & 1 != 0
    }

    /// Whether the pixel at (`x`, `y`) is on the panel: all of them, but
    /// for a round panel's corners.
    pub fn shows(&self, x: u32, y: u32) -> bool {
        let inset = self.inset(y);
        x >= inset && x < self.width.saturating_sub(inset)
    }

    /// How many pixels at each end of row `y` a round panel does not have.
    fn inset(&self, y: u32) -> u32 {
        if self.flags & DISP_ROUND == 0 {
            return 0;
        }
        let row = y.min(self.height.saturating_sub(1).saturating_sub(y));
        self.mask.get(row as usize).copied().map_or(0, u32::from)
    }

    /// The panel's width and height, or `None` while it is off.
    pub fn size(&self) -> Option<(usize, usize)> {
        (self.ctrl & DISP_ENABLE != 0 && self.width != 0 && self.height != 0).then_some((self.width as usize, self.height as usize))
    }

    /// The 256 colours a byte of the framebuffer can be, for the formats
    /// that are a byte a pixel: Pebble's 64 colours, greys, or the panel's
    /// own table.
    fn colours(&self) -> Option<Vec<u32>> {
        matches!(self.format, 8..=10).then(|| {
            (0..256u32)
                .map(|i| match self.format {
                    8 => (i >> 4 & 3) * 85 << 16 | (i >> 2 & 3) * 85 << 8 | (i & 3) * 85,
                    9 => i << 16 | i << 8 | i,
                    _ => self.palette[i as usize],
                })
                .collect()
        })
    }

    /// The frame in memory the panel shows, if it is on and a byte a
    /// pixel: where it is, its shape, and its colours — what says which
    /// word of memory a pixel of the screen is.
    pub fn scanned(&self) -> Option<crate::ltdc::Scanned> {
        if self.ctrl & DISP_ENABLE == 0 || self.width == 0 || self.height == 0 {
            return None;
        }
        Some(crate::ltdc::Scanned {
            address: FRAMEBUFFER_BASE,
            pitch: self.pitch as usize,
            width: self.width as usize,
            height: self.height as usize,
            format: crate::ltdc::Format::L8,
            clut: Some(self.colours()?),
        })
    }

    /// What the panel shows of `framebuffer`, or `None` while it is off or
    /// has no size: the framebuffer's pixels in the controller's format,
    /// and black where a round panel has none.
    ///
    /// The formats are the driver's codes: 1, a bit a pixel; 2 and 4, two
    /// and four bits of grey; 3, a bit each of red, green and blue; 8,
    /// Pebble's own — two bits each of alpha, red, green and blue, a byte
    /// a pixel — and 9 a byte of grey; 10, a byte into the palette; 16 and
    /// 17, RGB565 either way round; 24 and 32, a byte a channel.
    pub fn scan(&self, framebuffer: &[u8]) -> Option<Screen> {
        let (width, height) = self.size()?;
        let pitch = self.pitch as usize;
        let byte = |at: usize| framebuffer.get(at).copied().unwrap_or(0);
        // A byte a pixel through a table of colours stays that: a quarter
        // of the bytes to send, and what the page draws fastest.
        if let Some(palette) = self.colours() {
            let black = palette.iter().position(|&colour| colour == 0).unwrap_or(0) as u8;
            // A row at a time: black but for the run of it that shows.
            let mut indices = vec![black; width * height];
            for (y, row) in indices.chunks_exact_mut(width).enumerate() {
                let inset = self.inset(y as u32) as usize;
                for (x, pixel) in row.iter_mut().enumerate().take(width.saturating_sub(inset)).skip(inset) {
                    *pixel = byte(y * pitch + x);
                }
            }
            return Some(Screen { width, height, pixels: Pixels::Indexed { indices, palette } });
        }
        let mut rgb = Vec::with_capacity(3 * width * height);
        for y in 0..height {
            let row = y * pitch;
            for x in 0..width {
                let colour = if !self.shows(x as u32, y as u32) {
                    [0, 0, 0]
                } else {
                    match self.format {
                        1 => [if byte(row + x / 8) >> (x % 8) & 1 != 0 { 255 } else { 0 }; 3],
                        2 => [(byte(row + x / 4) >> (2 * (x % 4)) & 3) * 85; 3],
                        4 => [(byte(row + x / 2) >> (4 * (x % 2)) & 15) * 17; 3],
                        3 => {
                            let bits = byte(row + x / 2) >> (4 * (x % 2));
                            [(bits >> 2 & 1) * 255, (bits >> 1 & 1) * 255, (bits & 1) * 255]
                        }
                        16 | 17 => {
                            let (a, b) = (byte(row + 2 * x), byte(row + 2 * x + 1));
                            let v = if self.format == 16 { u16::from_le_bytes([a, b]) } else { u16::from_be_bytes([a, b]) };
                            [((v >> 11 & 31) * 255 / 31) as u8, ((v >> 5 & 63) * 255 / 63) as u8, ((v & 31) * 255 / 31) as u8]
                        }
                        24 => [byte(row + 3 * x + 2), byte(row + 3 * x + 1), byte(row + 3 * x)],
                        _ => [byte(row + 4 * x + 2), byte(row + 4 * x + 1), byte(row + 4 * x)],
                    }
                };
                rgb.extend(colour);
            }
        }
        Some(Screen { width, height, pixels: Pixels::Rgb(rgb) })
    }
}

/// The watchdog, ARM's CMSDK one on a 1 MHz clock: a counter that runs
/// down from LOAD, raises its interrupt the first time it gets to zero, and
/// resets the machine the second, unless the interrupt is cleared in
/// between — which also reloads it.
#[derive(Clone, Debug)]
pub struct Watchdog {
    load: u32,
    control: u32,
    locked: bool,
    /// When the counter last started down from LOAD, in picoseconds.
    since: u64,
    /// The interrupt is raised: the counter got to zero once.
    raised: bool,
    /// The integration test register's one bit, which is kept and no more.
    test: u32,
}

impl Default for Watchdog {
    fn default() -> Self {
        Watchdog { load: u32::MAX, control: 0, locked: false, since: 0, raised: false, test: 0 }
    }
}

const WDOG_LOAD: u32 = 0x000;
const WDOG_VALUE: u32 = 0x004;
const WDOG_CONTROL: u32 = 0x008;
const WDOG_INTCLR: u32 = 0x00C;
const WDOG_RIS: u32 = 0x010;
const WDOG_MIS: u32 = 0x014;
const WDOG_LOCK: u32 = 0xC00;
const WDOG_ITCR: u32 = 0xF00;
/// What the part says it is, a byte a word, from 0xFD0: ARM's CMSDK
/// watchdog, and a PrimeCell.
const WDOG_ID: u32 = 0xFD0;
const WDOG_IDS: [u8; 12] = [0x04, 0, 0, 0, 0x24, 0xB8, 0x1B, 0x00, 0x0D, 0xF0, 0x05, 0xB1];
const WDOG_INTEN: u32 = 1 << 0;
const WDOG_RESEN: u32 = 1 << 1;
const WDOG_UNLOCK: u32 = 0x1ACC_E551;
/// Picoseconds a count.
const WDOG_TICK: u64 = PS / 1_000_000;

impl Watchdog {
    fn running(&self) -> bool {
        self.control & WDOG_INTEN != 0 && self.load != 0
    }

    /// When the counter next gets to zero.
    fn due(&self) -> Option<u64> {
        self.running().then(|| self.since + u64::from(self.load) * WDOG_TICK)
    }

    /// Runs the counter to `now`; true if the machine is to be reset.
    fn advance(&mut self, now: u64) -> bool {
        while let Some(due) = self.due().filter(|&due| due <= now) {
            self.since = due;
            if self.raised && self.control & WDOG_RESEN != 0 {
                return true;
            }
            self.raised = true;
        }
        false
    }

    fn value(&self, now: u64) -> u32 {
        match self.due() {
            Some(due) => (due.saturating_sub(now) / WDOG_TICK) as u32,
            None => self.load,
        }
    }
}

/// One of the machine's two timers, which nothing in Pebble OS uses — its
/// devicetree does not name them — and which are here as its own emulator
/// has them: a count that starts down from LOAD when the timer is turned
/// on and stops at zero, latching that it got there.
#[derive(Clone, Debug, Default)]
pub struct Timer {
    load: u32,
    ctrl: u32,
    /// A word that is kept; what it is for is not known.
    other: u32,
    /// When the count last started down from LOAD.
    since: u64,
    expired: bool,
}

const TIMERS_FIRST: u32 = 0x4000_3000;
const TIMERS_SECOND: u32 = 0x4000_4000;
const TIMER_LOAD: u32 = 0x00;
const TIMER_VALUE: u32 = 0x04;
const TIMER_CTRL: u32 = 0x08;
const TIMER_STATUS: u32 = 0x0C;
const TIMER_OTHER: u32 = 0x10;
const TIMER_ENABLE: u32 = 1 << 0;
const TIMER_INTERRUPT: u32 = 1 << 1;
/// Once at zero, the timer turns itself off.
const TIMER_ONCE: u32 = 1 << 2;
/// Picoseconds a count: the machine's 64 MHz clock.
const TIMER_TICK: u64 = PS / CORE_HZ;

impl Timer {
    fn due(&self) -> Option<u64> {
        // Even from zero, getting there takes a count.
        (self.ctrl & TIMER_ENABLE != 0 && !self.expired).then(|| self.since + u64::from(self.load.max(1)) * TIMER_TICK)
    }

    fn advance(&mut self, now: u64) {
        if self.due().is_some_and(|due| due <= now) {
            self.expired = true;
            if self.ctrl & TIMER_ONCE != 0 {
                self.ctrl &= !TIMER_ENABLE;
            }
        }
    }

    fn read(&self, offset: u32, now: u64) -> u32 {
        match offset {
            TIMER_LOAD => self.load,
            TIMER_VALUE => self.due().map_or(0, |due| ((due.saturating_sub(now) / TIMER_TICK) as u32).min(self.load)),
            TIMER_CTRL => self.ctrl,
            TIMER_STATUS => self.expired as u32,
            TIMER_OTHER => self.other,
            _ => 0,
        }
    }

    fn write(&mut self, offset: u32, value: u32, now: u64) {
        self.advance(now);
        match offset {
            // Loaded, a running count starts again from there.
            TIMER_LOAD => {
                self.load = value;
                self.since = now;
            }
            TIMER_CTRL => {
                if value & TIMER_ENABLE != 0 && self.ctrl & TIMER_ENABLE == 0 {
                    self.since = now;
                }
                self.ctrl = value & (TIMER_ENABLE | TIMER_INTERRUPT | TIMER_ONCE);
            }
            TIMER_STATUS => self.expired &= value & 1 == 0,
            TIMER_OTHER => self.other = value,
            _ => {}
        }
    }

    fn interrupt(&self) -> bool {
        self.expired && self.ctrl & TIMER_INTERRUPT != 0
    }
}

/// The speaker: samples written wait in a buffer of [`AUDIO_BUFFER`] and
/// leave it at the sample rate, to nowhere; the interrupt says there is
/// room again once half of it has gone.
#[derive(Clone, Debug)]
pub struct Audio {
    ctrl: u32,
    rate: u32,
    interrupts: bool,
    pending: bool,
    volume: u32,
    queued: u32,
    /// The instant `queued` was true of, in picoseconds.
    at: u64,
}

impl Default for Audio {
    fn default() -> Self {
        Audio { ctrl: 0, rate: 16_000, interrupts: false, pending: false, volume: AUDIO_LOUDEST, queued: 0, at: 0 }
    }
}

impl Audio {
    fn playing(&self) -> bool {
        self.ctrl & 1 != 0 && self.rate != 0
    }

    /// Plays to `now`: what has left the buffer leaves it.
    fn advance(&mut self, now: u64) {
        if !self.playing() {
            self.at = now;
            return;
        }
        let sample = PS / u64::from(self.rate);
        let played = (now.saturating_sub(self.at) / sample.max(1)).min(u64::from(self.queued)) as u32;
        let before = self.queued;
        self.queued -= played;
        self.at = if self.queued == 0 { now } else { self.at + u64::from(played) * sample };
        if before > AUDIO_BUFFER / 2 && self.queued <= AUDIO_BUFFER / 2 {
            self.pending = true;
        }
    }

    /// When half of a fuller buffer will have been played.
    fn due(&self) -> Option<u64> {
        (self.playing() && self.queued > AUDIO_BUFFER / 2)
            .then(|| self.at + u64::from(self.queued - AUDIO_BUFFER / 2) * (PS / u64::from(self.rate)))
    }

    fn read(&self, offset: u32) -> u32 {
        match offset {
            AUDIO_CTRL => self.ctrl,
            AUDIO_STATUS => 1,
            AUDIO_SAMPLERATE => self.rate,
            AUDIO_INTCTRL => self.interrupts as u32,
            AUDIO_INTSTAT => self.pending as u32,
            AUDIO_BUFAVAIL => AUDIO_BUFFER - self.queued,
            AUDIO_VOLUME => self.volume,
            _ => 0,
        }
    }

    fn write(&mut self, offset: u32, value: u32, now: u64) {
        self.advance(now);
        match offset {
            AUDIO_CTRL => {
                // Turned on, it has room, and says so.
                if value & 1 != 0 && self.ctrl & 1 == 0 {
                    self.pending = true;
                }
                self.ctrl = value & 1;
            }
            AUDIO_SAMPLERATE => self.rate = value,
            AUDIO_DATA => self.queued = (self.queued + 1).min(AUDIO_BUFFER),
            AUDIO_INTCTRL => self.interrupts = value & 1 != 0,
            AUDIO_INTSTAT => self.pending &= value & 1 == 0,
            AUDIO_VOLUME => self.volume = value.min(AUDIO_LOUDEST),
            _ => {}
        }
    }
}

#[derive(Clone, Debug)]
pub struct Pebble {
    pub uarts: [Uart; 4],
    /// Bytes the UARTs sent since the machine last drained them.
    pub serial: Vec<usart::Byte>,
    /// Never any: the machine has no output pins. Kept for the machine,
    /// which asks every chip for its edges.
    pub edges: Vec<Edge>,
    /// The wall clock, in seconds since 1970, at the instant `wall_at`.
    wall: u64,
    wall_at: u64,
    /// The clock's other registers: its alarm, and the words Pebble OS
    /// keeps in it across resets.
    retained: BTreeMap<u32, u32>,
    /// The buttons' levels, a bit each; the edges seen and not cleared;
    /// and whether they interrupt.
    pub buttons: u32,
    button_edges: u32,
    button_interrupts: bool,
    /// Why the machine last reset: a latch, cleared by writing it.
    pub reset_reason: u32,
    /// The Bluetooth address the watch is to use, or zero for it to make
    /// one up — which is what the machine has unless it is given one.
    pub bluetooth_address: u64,
    /// The display's controller.
    pub display: Display,
    /// The external flash, as its 32 MiB are mapped; the bus reads it.
    pub extflash: Vec<u8>,
    extflash_address: u32,
    extflash_sync: u32,
    /// Whether a finger is on the touchscreen, and where; whether that has
    /// changed since the firmware last cleared it, and whether it
    /// interrupts.
    pub touch: Option<(u16, u16)>,
    touch_at: (u16, u16),
    touch_pending: bool,
    touch_interrupts: bool,
    pub audio: Audio,
    pub watchdog: Watchdog,
    /// The watchdog ran out twice: the machine is owed a reset.
    pub watchdog_reset: bool,
    pub timers: [Timer; 2],
    /// Register addresses software touched that the model only pretends
    /// to have.
    pub unmodelled: BTreeSet<u32>,
    /// What crosses the UARTs and the buttons, for whoever is watching.
    pub trace: Trace,
}

const RTC_TIME_LO: u32 = 0x00;
const RTC_TIME_HI: u32 = 0x04;
const RTC_ALARM: u32 = 0x08;
const RTC_CTRL: u32 = 0x0C;
const RTC_TICKS: u32 = 0x10;
/// Sixteen words the clock keeps across resets.
const RTC_BACKUP: u32 = 0x40;
const RTC_BACKUP_END: u32 = RTC_BACKUP + 16 * 4;

const GPIO_STATE: u32 = 0x00;
const GPIO_INTCTRL: u32 = 0x08;
const GPIO_INTSTAT: u32 = 0x0C;

/// Which machine this is, what it has, and the panel it comes up with:
/// what Pebble OS's own emulator says of itself, and no firmware asks.
const SYSCTRL_BOARD: u32 = 0x00;
const SYSCTRL_FEATURES: u32 = 0x04;
const SYSCTRL_DISPLAY_WIDTH: u32 = 0x08;
const SYSCTRL_DISPLAY_HEIGHT: u32 = 0x0C;
const SYSCTRL_DISPLAY_FORMAT: u32 = 0x10;
const SYSCTRL_RESET_REASON: u32 = 0x14;
const SYSCTRL_BT_ADDR_LO: u32 = 0x18;
const SYSCTRL_BT_ADDR_HI: u32 = 0x1C;

const FLASH_CMD: u32 = 0x00;
const FLASH_ADDR: u32 = 0x04;
const FLASH_STATUS: u32 = 0x08;
const FLASH_SIZE: u32 = 0x14;
const FLASH_SYNC_LEN: u32 = 0x18;
const FLASH_SYNC: u32 = 0x1C;
const FLASH_SUBSECTOR: usize = 4 * 1024;
const FLASH_SECTOR: usize = 64 * 1024;

const TOUCH_STATE: u32 = 0x00;
const TOUCH_X: u32 = 0x04;
const TOUCH_Y: u32 = 0x08;
const TOUCH_INTCTRL: u32 = 0x0C;
const TOUCH_INTSTAT: u32 = 0x10;

const AUDIO_CTRL: u32 = 0x00;
const AUDIO_STATUS: u32 = 0x04;
const AUDIO_SAMPLERATE: u32 = 0x08;
const AUDIO_DATA: u32 = 0x0C;
const AUDIO_INTCTRL: u32 = 0x10;
const AUDIO_INTSTAT: u32 = 0x14;
const AUDIO_BUFAVAIL: u32 = 0x18;
const AUDIO_VOLUME: u32 = 0x1C;
/// Samples the speaker holds.
const AUDIO_BUFFER: u32 = 4096;
/// The volume is a percentage.
const AUDIO_LOUDEST: u32 = 100;

impl Default for Pebble {
    fn default() -> Self {
        Pebble {
            uarts: Default::default(),
            serial: Vec::new(),
            edges: Vec::new(),
            wall: 0,
            wall_at: 0,
            // The first of the backup registers comes up holding 2, as it
            // does on Pebble OS's own emulator.
            retained: BTreeMap::from([(RTC_BACKUP, 2)]),
            buttons: 0,
            button_edges: 0,
            button_interrupts: false,
            reset_reason: RESET_POWER_ON,
            bluetooth_address: 0,
            display: Display::default(),
            extflash: vec![0xFF; EXTFLASH_SIZE],
            extflash_address: 0,
            extflash_sync: 0,
            touch: None,
            touch_at: (0, 0),
            touch_pending: false,
            touch_interrupts: false,
            audio: Audio::default(),
            watchdog: Watchdog::default(),
            watchdog_reset: false,
            timers: Default::default(),
            unmodelled: BTreeSet::new(),
            trace: Trace::default(),
        }
    }
}

impl Pebble {
    /// A system reset, for the reason given: the devices back as they come
    /// up, with what a reset keeps — the wall clock and the words kept in
    /// it, the external flash, the reason latch's earlier reasons, and
    /// what is outside: a button held, a finger down, bytes on their way.
    pub fn reset(&mut self, reason: u32) {
        self.reset_reason |= reason;
        self.button_edges = 0;
        self.button_interrupts = false;
        self.display = Display { frames: self.display.frames, ..Display::default() };
        self.extflash_address = 0;
        self.extflash_sync = 0;
        self.touch_pending = false;
        self.touch_interrupts = false;
        self.audio = Audio::default();
        self.watchdog = Watchdog::default();
        self.watchdog_reset = false;
        self.timers = Default::default();
        for uart in &mut self.uarts {
            uart.ctrl = 0;
            uart.pending = 0;
        }
    }

    /// Says what time it is: `seconds` since 1970, at the machine's `now`.
    pub fn set_wall(&mut self, seconds: u64, now: u64) {
        self.wall = seconds;
        self.wall_at = now;
    }

    /// The wall clock at `now`, in seconds since 1970.
    pub fn wall(&self, now: u64) -> u64 {
        self.wall + now.saturating_sub(self.wall_at) / PS
    }

    pub fn contains(addr: u32) -> bool {
        (0x4000_0000..0x4001_5000).contains(&addr)
    }

    /// Whether a load at `addr` changes something or reads something that
    /// changes by itself: a UART's data, the clock, the watchdog's count.
    pub fn impure(addr: u32) -> bool {
        Self::uart(addr).is_some_and(|(_, offset)| offset == UART_DATA)
            || matches!(addr, a if a == RTC + RTC_TIME_LO || a == RTC + RTC_TIME_HI || a == RTC + RTC_TICKS || a == WATCHDOG + WDOG_VALUE)
            || matches!(addr, a if a == TIMERS_FIRST + TIMER_VALUE || a == TIMERS_SECOND + TIMER_VALUE || a == AUDIO + AUDIO_BUFAVAIL || a == AUDIO + AUDIO_INTSTAT)
    }

    fn uart(addr: u32) -> Option<(usize, u32)> {
        UARTS.iter().position(|&(base, _)| (base..base + 0x1000).contains(&addr)).map(|n| (n, addr - UARTS[n].0))
    }

    fn modelled(addr: u32) -> bool {
        Self::uart(addr).is_some_and(|(_, offset)| offset <= UART_INT)
            || (RTC..RTC + 0x1000).contains(&addr)
            || matches!(addr & !0xFFF, GPIO | DISPLAY | TOUCH | AUDIO | WATCHDOG)
            || (SYSCTRL..=SYSCTRL + SYSCTRL_BT_ADDR_HI).contains(&addr)
            || matches!(addr & !0xFFF, TIMERS_FIRST | TIMERS_SECOND)
            || (EXTFLASH..EXTFLASH + 0x20).contains(&addr)
    }

    pub fn read(&mut self, addr: u32, now: u64) -> Option<u32> {
        if !Self::contains(addr) {
            return None;
        }
        if !Self::modelled(addr) {
            self.unmodelled.insert(addr);
        }
        if let Some((n, UART_DATA)) = Self::uart(addr) {
            let uart = &mut self.uarts[n];
            return Some(uart.received.pop_front().map_or(0, u32::from));
        }
        Some(self.peek(addr, now))
    }

    pub fn peek(&self, addr: u32, now: u64) -> u32 {
        if let Some((n, offset)) = Self::uart(addr) {
            let uart = &self.uarts[n];
            return match offset {
                UART_DATA => uart.received.front().copied().map_or(0, u32::from),
                UART_STATE => uart.state(),
                UART_CTRL => uart.ctrl,
                UART_INT => uart.pending,
                _ => 0,
            };
        }
        let offset = addr & 0xFFF;
        match addr - offset {
            RTC => match offset {
                RTC_TIME_LO => self.wall(now) as u32,
                RTC_TIME_HI => (self.wall(now) >> 32) as u32,
                // Milliseconds since power-on.
                RTC_TICKS => (now / (PS / 1000)) as u32,
                RTC_ALARM | RTC_CTRL | RTC_BACKUP..RTC_BACKUP_END => self.retained.get(&offset).copied().unwrap_or(0),
                _ => 0,
            },
            GPIO => match offset {
                GPIO_STATE => self.buttons,
                GPIO_INTCTRL => self.button_interrupts as u32,
                GPIO_INTSTAT => self.button_edges,
                _ => 0,
            },
            SYSCTRL => match offset {
                SYSCTRL_BOARD => 4,
                SYSCTRL_FEATURES => 3,
                SYSCTRL_DISPLAY_WIDTH => 200,
                SYSCTRL_DISPLAY_HEIGHT => 228,
                SYSCTRL_DISPLAY_FORMAT => 8,
                SYSCTRL_RESET_REASON => self.reset_reason,
                SYSCTRL_BT_ADDR_LO => self.bluetooth_address as u32,
                SYSCTRL_BT_ADDR_HI => (self.bluetooth_address >> 32) as u32 & 0xFFFF,
                _ => 0,
            },
            DISPLAY => self.display.read(offset),
            EXTFLASH => match offset {
                FLASH_ADDR => self.extflash_address,
                // An erase is done as soon as it is asked for.
                FLASH_STATUS => 0,
                FLASH_SIZE => EXTFLASH_SIZE as u32,
                FLASH_SYNC_LEN => self.extflash_sync,
                _ => 0,
            },
            TOUCH => match offset {
                TOUCH_STATE => self.touch.is_some() as u32,
                TOUCH_X => u32::from(self.touch_at.0),
                TOUCH_Y => u32::from(self.touch_at.1),
                TOUCH_INTCTRL => self.touch_interrupts as u32,
                TOUCH_INTSTAT => self.touch_pending as u32,
                _ => 0,
            },
            AUDIO => {
                let mut audio = self.audio.clone();
                audio.advance(now);
                audio.read(offset)
            }
            WATCHDOG => match offset {
                WDOG_LOAD => self.watchdog.load,
                WDOG_VALUE => self.watchdog.value(now),
                WDOG_CONTROL => self.watchdog.control,
                WDOG_RIS => self.watchdog.raised as u32,
                WDOG_MIS => (self.watchdog.raised && self.watchdog.control & WDOG_INTEN != 0) as u32,
                WDOG_LOCK => self.watchdog.locked as u32,
                WDOG_ITCR => self.watchdog.test,
                WDOG_ID..=0xFFC => u32::from(WDOG_IDS[((offset - WDOG_ID) / 4) as usize]),
                _ => 0,
            },
            TIMERS_FIRST | TIMERS_SECOND => self.timers[((addr - TIMERS_FIRST) >> 12) as usize].read(offset, now),
            _ => 0,
        }
    }

    pub fn write(&mut self, addr: u32, value: u32, now: u64) -> Option<()> {
        if !Self::contains(addr) {
            return None;
        }
        if !Self::modelled(addr) {
            self.unmodelled.insert(addr);
        }
        if let Some((n, offset)) = Self::uart(addr) {
            let uart = &mut self.uarts[n];
            match offset {
                UART_DATA => {
                    let byte = value as u8;
                    uart.pending |= UART_TX;
                    self.serial.push(usart::Byte { port: n as u8, byte });
                    self.trace.record(now, Signal::Usart { port: n as u8, received: false, byte });
                }
                UART_CTRL => uart.ctrl = value & (UART_TX | UART_RX),
                UART_INT => {
                    uart.pending &= !value;
                }
                _ => {}
            }
            return Some(());
        }
        let offset = addr & 0xFFF;
        match addr - offset {
            RTC => match offset {
                // Each word written keeps the other, as the driver's
                // order of writing them expects.
                RTC_TIME_LO => self.set_wall(self.wall(now) & !0xFFFF_FFFF | u64::from(value), now),
                RTC_TIME_HI => self.set_wall(self.wall(now) & 0xFFFF_FFFF | u64::from(value) << 32, now),
                RTC_CTRL => {
                    self.retained.insert(offset, value & 1);
                }
                RTC_ALARM | RTC_BACKUP..RTC_BACKUP_END => {
                    self.retained.insert(offset, value);
                }
                _ => {}
            },
            GPIO => match offset {
                GPIO_INTCTRL => self.button_interrupts = value & 1 != 0,
                GPIO_INTSTAT => self.button_edges &= !value,
                _ => {}
            },
            SYSCTRL => match offset {
                SYSCTRL_RESET_REASON => self.reset_reason &= !value,
                _ => {}
            },
            DISPLAY => self.display.write(offset, value),
            EXTFLASH => match offset {
                FLASH_ADDR => self.extflash_address = value,
                FLASH_CMD => {
                    let size = match value {
                        1 => FLASH_SUBSECTOR,
                        2 => FLASH_SECTOR,
                        _ => 0,
                    };
                    let at = self.extflash_address.wrapping_sub(EXTFLASH_BASE) as usize;
                    if size != 0 && at < self.extflash.len() {
                        let start = at - at % size;
                        self.extflash[start..start + size].fill(0xFF);
                    }
                }
                // What was written is to be kept: it already is.
                FLASH_SYNC_LEN => self.extflash_sync = value,
                FLASH_SYNC => {}
                _ => {}
            },
            TOUCH => match offset {
                TOUCH_INTCTRL => self.touch_interrupts = value & 1 != 0,
                TOUCH_INTSTAT => self.touch_pending &= value & 1 == 0,
                _ => {}
            },
            AUDIO => self.audio.write(offset, value, now),
            WATCHDOG => {
                if offset == WDOG_LOCK {
                    self.watchdog.locked = value != WDOG_UNLOCK;
                } else if !self.watchdog.locked {
                    self.watchdog_reset |= self.watchdog.advance(now);
                    match offset {
                        WDOG_LOAD => {
                            self.watchdog.load = value;
                            self.watchdog.since = now;
                        }
                        WDOG_CONTROL => {
                            if !self.watchdog.running() {
                                self.watchdog.since = now;
                            }
                            self.watchdog.control = value & (WDOG_INTEN | WDOG_RESEN);
                        }
                        // Fed: the interrupt cleared, the counter reloaded.
                        WDOG_INTCLR => {
                            self.watchdog.raised = false;
                            self.watchdog.since = now;
                        }
                        WDOG_ITCR => self.watchdog.test = value & 1,
                        _ => {}
                    }
                }
            }
            TIMERS_FIRST | TIMERS_SECOND => self.timers[((addr - TIMERS_FIRST) >> 12) as usize].write(offset, value, now),
            _ => {}
        }
        Some(())
    }

    /// A store into the external flash, mapped: it can only clear bits.
    pub fn program(&mut self, offset: usize, size: u32, value: u32) {
        for (i, byte) in value.to_le_bytes().into_iter().take(size as usize).enumerate() {
            if let Some(cell) = self.extflash.get_mut(offset + i) {
                *cell &= byte;
            }
        }
    }

    pub fn interrupts(&self) -> [u32; 8] {
        let mut lines = 0;
        for (n, uart) in self.uarts.iter().enumerate() {
            if uart.interrupt() {
                lines |= 1 << UARTS[n].1;
            }
        }
        if self.button_interrupts && self.button_edges != 0 {
            lines |= 1 << IRQ_GPIO;
        }
        if self.touch_interrupts && self.touch_pending {
            lines |= 1 << IRQ_TOUCH;
        }
        if self.audio.interrupts && self.audio.pending {
            lines |= 1 << IRQ_AUDIO;
        }
        if self.display.interrupt() {
            lines |= 1 << IRQ_DISPLAY;
        }
        for (timer, irq) in self.timers.iter().zip(IRQ_TIMERS) {
            if timer.interrupt() {
                lines |= 1 << irq;
            }
        }
        if self.watchdog.raised && self.watchdog.control & WDOG_INTEN != 0 {
            lines |= 1 << IRQ_WATCHDOG;
        }
        [lines, 0, 0, 0, 0, 0, 0, 0]
    }

    /// A byte arriving at UART `port`: always taken, and kept until read.
    pub fn receive(&mut self, port: usize, byte: u8, now: u64) -> bool {
        let Some(uart) = self.uarts.get_mut(port) else { return false };
        uart.received.push_back(byte);
        uart.pending |= UART_RX;
        self.trace.record(now, Signal::Usart { port: port as u8, received: true, byte });
        true
    }

    /// A button pressed (`Some(true)`) or let go: `pin` of the one port.
    pub fn drive(&mut self, port: usize, pin: u8, level: Option<bool>, now: u64) {
        if port != 0 || usize::from(pin) >= BUTTONS.len() {
            return;
        }
        let before = self.buttons;
        let bit = 1 << pin;
        self.buttons = if level == Some(true) { before | bit } else { before & !bit };
        if self.buttons != before {
            self.button_edges |= bit;
            self.trace.record(now, Signal::Pin { port: 0, pin, high: self.buttons & bit != 0 });
        }
    }

    /// A finger put on the touchscreen at a pixel, moved there, or lifted.
    pub fn touch(&mut self, at: Option<(u16, u16)>) {
        if at == self.touch {
            return;
        }
        self.touch = at;
        if let Some(at) = at {
            self.touch_at = at;
        }
        self.touch_pending = true;
    }

    pub fn due(&self) -> Option<u64> {
        [self.watchdog.due(), self.audio.due(), self.timers[0].due(), self.timers[1].due()].into_iter().flatten().min()
    }

    pub fn advance(&mut self, now: u64) {
        self.watchdog_reset |= self.watchdog.advance(now);
        self.audio.advance(now);
        for timer in &mut self.timers {
            timer.advance(now);
        }
    }

    /// The one port's pins: the buttons' levels, as inputs.
    pub fn ports(&self) -> Vec<(u16, u16, u32)> {
        vec![(self.buttons as u16, 0, 0)]
    }

    /// The framebuffer's bytes the panel shows: its rows, pitch apart.
    pub fn framebuffer_len(&self) -> usize {
        (self.display.pitch as usize * self.display.height as usize).min(FRAMEBUFFER_SIZE)
    }
}

/// The serial protocol the firmware speaks on [`PROTOCOL_UART`] with
/// whoever stands in for the world around the watch: the phone's
/// connection, the battery, taps and shakes — what on a watch would be
/// chips, and on this machine is the firmware's own pretence, told what to
/// pretend.
///
/// A frame is a signature, 0xFEED; which protocol; the payload's length;
/// the payload; and a footer, 0xBEEF — each of the four a 16-bit number,
/// the high byte first.
pub mod protocol {
    pub const SIGNATURE: u16 = 0xFEED;
    pub const FOOTER: u16 = 0xBEEF;
    /// The most a frame's payload may be.
    pub const MAX_PAYLOAD: usize = 2048;

    /// Pebble Protocol itself, as a phone speaks it, either way — in the
    /// protocol's definition; Pebble OS as built for this board has no
    /// handler for it here, and says so on its console if sent one.
    pub const SPP: u16 = 1;
    /// A tap: an axis (0 for X) and a direction, 1 or -1.
    pub const TAP: u16 = 2;
    /// Whether the phone is connected: one byte.
    pub const BLUETOOTH: u16 = 3;
    /// The battery: its percentage, and whether the charger is on.
    pub const BATTERY: u16 = 5;
    /// From the firmware: whether the vibration motor is on, one byte.
    pub const VIBRATION: u16 = 7;
    /// Whether the time is shown on a 24-hour clock: one byte.
    pub const TIME_FORMAT: u16 = 9;
    /// Whether the timeline's peek shows: one byte.
    pub const TIMELINE_PEEK: u16 = 10;
    /// A health metric — 0 for steps — and its value, four bytes.
    pub const HEALTH: u16 = 12;
    /// A heart rate, beats a minute, and how good the reading is, 0 to 4.
    pub const HEART_RATE: u16 = 13;

    /// A frame of `protocol` around `payload`.
    pub fn frame(protocol: u16, payload: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(payload.len() + 8);
        frame.extend(SIGNATURE.to_be_bytes());
        frame.extend(protocol.to_be_bytes());
        frame.extend((payload.len() as u16).to_be_bytes());
        frame.extend(payload);
        frame.extend(FOOTER.to_be_bytes());
        frame
    }

    /// Frames out of a stream of bytes: fed a byte at a time, answering a
    /// frame's protocol and payload as its footer arrives. What is not a
    /// frame is passed over, to the next signature.
    #[derive(Debug, Default)]
    pub struct Deframer {
        held: Vec<u8>,
    }

    impl Deframer {
        pub fn feed(&mut self, byte: u8) -> Option<(u16, Vec<u8>)> {
            self.held.push(byte);
            let held = &self.held;
            let word = |at: usize| u16::from_be_bytes([held[at], held[at + 1]]);
            // Not a signature, so far: drop the first byte and look again
            // from the next, which may begin one.
            let begins = match held.len() {
                0 => true,
                1 => held[0] == SIGNATURE.to_be_bytes()[0],
                _ => word(0) == SIGNATURE,
            };
            if !begins || held.len() >= 6 && usize::from(word(4)) > MAX_PAYLOAD {
                self.held.remove(0);
                while !self.held.is_empty() && self.held[0] != SIGNATURE.to_be_bytes()[0] {
                    self.held.remove(0);
                }
                return None;
            }
            if held.len() < 6 || held.len() < 8 + usize::from(word(4)) {
                return None;
            }
            let length = usize::from(word(4));
            let frame = (word(6 + length) == FOOTER).then(|| (word(2), held[6..6 + length].to_vec()));
            self.held.clear();
            frame
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_protocol_frame_comes_back_out_of_a_stream_with_noise_around_it() {
        use protocol::*;
        assert_eq!(frame(BATTERY, &[80, 1]), [0xFE, 0xED, 0, 5, 0, 2, 80, 1, 0xBE, 0xEF]);
        let mut stream = vec![0x12, 0xFE, 0x00];
        stream.extend(frame(VIBRATION, &[1]));
        stream.extend(frame(SPP, &[]));
        // A frame whose footer is wrong is no frame.
        stream.extend([0xFE, 0xED, 0, 7, 0, 1, 0, 0xBE, 0xEE]);
        stream.extend(frame(VIBRATION, &[0]));
        let mut deframer = Deframer::default();
        let frames: Vec<_> = stream.into_iter().filter_map(|byte| deframer.feed(byte)).collect();
        assert_eq!(frames, [(VIBRATION, vec![1]), (SPP, vec![]), (VIBRATION, vec![0])]);
    }

    #[test]
    fn a_uart_sends_at_once_and_keeps_what_arrives_until_it_is_read() {
        let mut soc = Pebble::default();
        let base = UARTS[CONSOLE_UART].0;
        soc.write(base + UART_DATA, u32::from(b'h'), 0).unwrap();
        assert_eq!(soc.serial, [usart::Byte { port: CONSOLE_UART as u8, byte: b'h' }]);
        assert_eq!(soc.peek(base + UART_STATE, 0), UART_TX);

        assert!(soc.receive(CONSOLE_UART, b'a', 0));
        assert!(soc.receive(CONSOLE_UART, b'b', 0));
        assert_eq!(soc.peek(base + UART_STATE, 0), UART_TX | UART_RX);
        // Pending, but no line until its interrupt is enabled.
        assert_eq!(soc.interrupts()[0], 0);
        soc.write(base + UART_CTRL, UART_RX, 0).unwrap();
        assert_eq!(soc.interrupts()[0], 1 << UARTS[CONSOLE_UART].1);
        // Cleared, and then emptied, as the driver's handler does.
        soc.write(base + UART_INT, UART_RX, 0).unwrap();
        assert_eq!(soc.interrupts()[0], 0);
        assert_eq!(soc.read(base + UART_DATA, 0), Some(u32::from(b'a')));
        assert_eq!(soc.read(base + UART_DATA, 0), Some(u32::from(b'b')));
        assert_eq!(soc.peek(base + UART_STATE, 0), UART_TX);
    }

    #[test]
    fn the_clock_keeps_wall_time_from_what_it_was_told_and_counts_milliseconds() {
        let mut soc = Pebble::default();
        soc.set_wall(1_800_000_000, 0);
        assert_eq!(soc.peek(RTC + RTC_TIME_LO, 3 * PS + 5), 1_800_000_003);
        assert_eq!(soc.peek(RTC + RTC_TICKS, 3 * PS), 3000);
        // Set as the driver sets it: low word zeroed, high, then low.
        let now = 10 * PS;
        soc.write(RTC + RTC_TIME_LO, 0, now).unwrap();
        soc.write(RTC + RTC_TIME_HI, 1, now).unwrap();
        soc.write(RTC + RTC_TIME_LO, 7, now).unwrap();
        assert_eq!((soc.peek(RTC + RTC_TIME_HI, now + PS), soc.peek(RTC + RTC_TIME_LO, now + PS)), (1, 8));
        // The rest of it keeps what is written, across a reset.
        soc.write(RTC + 0x40, 0xFEED, now).unwrap();
        soc.reset(RESET_SOFTWARE);
        assert_eq!(soc.peek(RTC + 0x40, now), 0xFEED);
        assert_eq!(soc.reset_reason, RESET_POWER_ON | RESET_SOFTWARE);
    }

    #[test]
    fn a_button_flags_both_its_edges_and_interrupts_while_one_is_flagged() {
        let mut soc = Pebble::default();
        soc.write(GPIO + GPIO_INTCTRL, 1, 0).unwrap();
        soc.drive(0, 2, Some(true), 0);
        assert_eq!((soc.peek(GPIO + GPIO_STATE, 0), soc.peek(GPIO + GPIO_INTSTAT, 0)), (4, 4));
        assert_eq!(soc.interrupts()[0], 1 << IRQ_GPIO);
        soc.write(GPIO + GPIO_INTSTAT, 4, 0).unwrap();
        assert_eq!(soc.interrupts()[0], 0);
        soc.drive(0, 2, None, 0);
        assert_eq!((soc.peek(GPIO + GPIO_STATE, 0), soc.peek(GPIO + GPIO_INTSTAT, 0)), (0, 4));
        // Held, and held again: no edge.
        soc.write(GPIO + GPIO_INTSTAT, 4, 0).unwrap();
        soc.drive(0, 2, None, 0);
        assert_eq!(soc.peek(GPIO + GPIO_INTSTAT, 0), 0);
    }

    #[test]
    fn the_external_flash_is_programmed_by_clearing_bits_and_erased_by_command() {
        let mut soc = Pebble::default();
        soc.program(0x1_2345, 4, 0x1234_5678);
        soc.program(0x1_2345, 1, 0x0F);
        assert_eq!(soc.extflash[0x1_2345..0x1_2349], [0x08, 0x56, 0x34, 0x12]);
        // A subsector erase takes the 4 KiB the address is in, no more.
        soc.program(0x1_3000, 1, 0);
        soc.write(EXTFLASH + FLASH_ADDR, EXTFLASH_BASE + 0x1_2345, 0).unwrap();
        soc.write(EXTFLASH + FLASH_CMD, 1, 0).unwrap();
        assert_eq!(soc.extflash[0x1_2345], 0xFF);
        assert_eq!(soc.extflash[0x1_3000], 0);
        assert_eq!(soc.peek(EXTFLASH + FLASH_STATUS, 0), 0);
        soc.write(EXTFLASH + FLASH_CMD, 2, 0).unwrap();
        assert_eq!(soc.extflash[0x1_3000], 0xFF);
    }

    #[test]
    fn the_watchdog_interrupts_once_and_resets_the_second_time_unless_fed() {
        let mut soc = Pebble::default();
        // A second: half of it a count.
        soc.write(WATCHDOG + WDOG_LOCK, WDOG_UNLOCK, 0).unwrap();
        soc.write(WATCHDOG + WDOG_LOAD, 500_000, 0).unwrap();
        soc.write(WATCHDOG + WDOG_CONTROL, WDOG_INTEN | WDOG_RESEN, 0).unwrap();
        assert_eq!(soc.due(), Some(PS / 2));
        soc.advance(PS / 2);
        assert_eq!(soc.interrupts()[0], 1 << IRQ_WATCHDOG);
        assert!(!soc.watchdog_reset);
        // Fed, it starts again from there.
        soc.write(WATCHDOG + WDOG_INTCLR, 1, PS / 2).unwrap();
        assert_eq!((soc.interrupts()[0], soc.due()), (0, Some(PS)));
        soc.advance(PS);
        soc.advance(3 * PS / 2);
        assert!(soc.watchdog_reset);
    }

    #[test]
    fn a_round_panel_shows_its_framebuffer_in_pebbles_colours_less_its_corners() {
        let mut display = Display::default();
        assert_eq!(display.scan(&[]), None);
        // As the machine comes up, the panel is a Pebble Time 2's, and
        // what is written of another is not it until the display is on.
        assert_eq!((display.read(DISP_WIDTH), display.read(DISP_HEIGHT), display.read(DISP_PITCH), display.read(DISP_BRIGHTNESS)), (200, 228, 200, 255));
        display.write(DISP_WIDTH, 4);
        assert_eq!(display.read(DISP_WIDTH), 200);
        display.write(DISP_HEIGHT, 4);
        display.write(DISP_FORMAT, 8);
        display.write(DISP_PITCH, 4);
        display.write(DISP_FLAGS, DISP_ROUND);
        // The top row loses a pixel at each end, and so the bottom.
        display.write(DISP_MASK, 1);
        display.write(DISP_CTRL, DISP_ENABLE | DISP_UPDATE);
        assert_eq!((display.frames, display.read(DISP_INT_STATUS)), (1, 1));
        // 0b11_11_00_00: opaque red.
        let screen = display.scan(&[0xF0; 16]).unwrap();
        let Pixels::Indexed { indices, palette } = screen.pixels else { panic!("a byte a pixel") };
        assert_eq!(palette[0xF0], 0xFF_00_00);
        let black = indices[0];
        assert_eq!(palette[black as usize], 0);
        assert_eq!(indices[..8], [black, 0xF0, 0xF0, black, 0xF0, 0xF0, 0xF0, 0xF0]);
        assert_eq!(indices[12..], [black, 0xF0, 0xF0, black]);
    }

    #[test]
    fn the_display_takes_a_shape_whole_when_it_is_turned_on_or_not_at_all() {
        let mut display = Display::default();
        let shaped = |display: &Display| (display.read(DISP_WIDTH), display.read(DISP_HEIGHT), display.read(DISP_FORMAT), display.read(DISP_PITCH), display.read(DISP_FLAGS));
        // A Round 2's, as its driver writes it.
        for (register, value) in [(DISP_WIDTH, 260), (DISP_HEIGHT, 260), (DISP_FORMAT, 8), (DISP_PITCH, 260), (DISP_FLAGS, 3), (DISP_MASK, 0x6266_6b71)] {
            display.write(register, value);
        }
        display.write(DISP_CTRL, DISP_ENABLE);
        assert_eq!(shaped(&display), (260, 260, 8, 260, DISP_ROUND));
        assert_eq!(display.read(DISP_MASK), 0x6266_6b71);
        // On, it keeps it whatever is written; and off and on again, a
        // shape it cannot show — rows too short for their pixels, a format
        // it has not, more than the framebuffer holds — changes nothing,
        // not even what of it would have done.
        display.write(DISP_WIDTH, 144);
        display.write(DISP_CTRL, DISP_ENABLE);
        assert_eq!(shaped(&display).0, 260);
        for (register, value) in [(DISP_PITCH, 100), (DISP_FORMAT, 5), (DISP_HEIGHT, 1025), (DISP_PITCH, 0x1_0000)] {
            display.write(DISP_CTRL, 0);
            display.write(DISP_WIDTH, 144);
            display.write(DISP_PITCH, 144);
            display.write(DISP_FLAGS, 0);
            display.write(register, value);
            display.write(DISP_CTRL, DISP_ENABLE);
            assert_eq!(shaped(&display), (260, 260, 8, 260, DISP_ROUND), "{register:#x} = {value}");
            display.write(register, if register == DISP_FORMAT { 8 } else { 260 });
        }
        display.write(DISP_CTRL, 0);
        display.write(DISP_PITCH, 144);
        display.write(DISP_HEIGHT, 168);
        display.write(DISP_CTRL, DISP_ENABLE);
        assert_eq!(shaped(&display), (144, 168, 8, 144, 0));
        // An update shown is latched, and interrupts if that is enabled.
        display.write(DISP_INT_ENABLE, 1);
        assert!(!display.interrupt());
        display.write(DISP_CTRL, DISP_ENABLE | DISP_UPDATE);
        assert!(display.interrupt());
        display.write(DISP_INT_STATUS, 1);
        assert!(!display.interrupt());
    }
}
