//! What is on a Pebble Round 2's I2C buses: each part as its data sheet and
//! its driver in Pebble OS have it, measuring the [`World`] the watch is in.
//!
//! | bus  | address | part                                               |
//! |------|---------|----------------------------------------------------|
//! | I2C1 | `0x19`  | LIS2DW12, the accelerometer                        |
//! | I2C1 | `0x30`  | MMC5603NJ, the magnetometer                        |
//! | I2C2 | `0x15`  | CST816S, the touch controller                      |
//! | I2C3 | `0x6B`  | nPM1300: charger, regulators, and the battery's ADC|
//! | I2C3 | `0x48`  | W1160, the ambient light sensor                    |
//! | I2C3 | `0x58`  | AW86225, the haptics' driver                       |

use std::collections::VecDeque;

use super::World;

const MS: u64 = 1_000_000_000;

/// The battery at rest: its voltage in millivolts at each of these charges,
/// from the board's description of it.
const OCV: [(u32, u32); 25] = [
    (0, 3113), (1, 3379), (2, 3470), (3, 3517), (5, 3641), (8, 3676), (10, 3683), (15, 3702), (20, 3734), (25, 3757), (30, 3780), (35, 3803),
    (40, 3825), (45, 3850), (50, 3879), (55, 3912), (60, 3952), (65, 4003), (70, 4061), (75, 4116), (80, 4171), (85, 4227), (90, 4284), (95, 4339),
    (100, 4394),
];

fn open_circuit(percent: u8) -> u32 {
    let percent = u32::from(percent.min(100));
    let above = OCV.iter().position(|&(p, _)| p >= percent).unwrap_or(OCV.len() - 1);
    let ((p1, v1), (p0, v0)) = (OCV[above], OCV[above.saturating_sub(1)]);
    if p1 == p0 { v1 } else { v0 + (v1 - v0) * (percent - p0) / (p1 - p0) }
}

/// The accelerometer.
#[derive(Clone, Debug)]
pub struct Accel {
    regs: [u8; 0x40],
    at: usize,
    addressed: bool,
    /// Its samples, in its own axes, 12 bits at the top of 16.
    fifo: VecDeque<[i16; 3]>,
    overrun: bool,
    last: [i16; 3],
    /// When it next samples.
    next: Option<u64>,
    /// The wake-up function's latch: the axes that did it.
    woke: u8,
    motion: [i32; 3],
    /// A flick of the wrist: what is left of it, a sample each.
    flick: VecDeque<[i32; 3]>,
}

mod lis {
    pub const CTRL1: usize = 0x20;
    pub const CTRL2: usize = 0x21;
    pub const CTRL3: usize = 0x22;
    pub const CTRL4: usize = 0x23;
    pub const CTRL5: usize = 0x24;
    pub const CTRL6: usize = 0x25;
    pub const STATUS: usize = 0x27;
    pub const OUT: usize = 0x28;
    pub const FIFO_CTRL: usize = 0x2E;
    pub const FIFO_SAMPLES: usize = 0x2F;
    pub const WAKE_UP_THS: usize = 0x34;
    pub const WAKE_UP_SRC: usize = 0x38;
    pub const ALL_INT_SRC: usize = 0x3B;
    pub const CTRL7: usize = 0x3F;
}

impl Default for Accel {
    fn default() -> Accel {
        let mut accel = Accel {
            regs: [0; 0x40],
            at: 0,
            addressed: false,
            fifo: VecDeque::new(),
            overrun: false,
            last: [0; 3],
            next: None,
            woke: 0,
            motion: World::default().motion,
            flick: VecDeque::new(),
        };
        accel.regs[0x0F] = 0x44;
        accel.regs[lis::CTRL2] = 0x04;
        accel
    }
}

impl Accel {
    fn period(&self) -> Option<u64> {
        // 1.6 Hz, 12.5, 25 and so on, doubling; in low power, at most 200.
        let micros = match self.regs[lis::CTRL1] >> 4 {
            0 => return None,
            1 => 625_000,
            n => 80_000 >> (n.min(6) - 2),
        };
        Some(micros * 1_000_000)
    }

    /// What it measures: the watch's motion along its own axes, of which x
    /// is mounted the other way round.
    fn measure(&mut self) -> [i16; 3] {
        let flick = self.flick.pop_front().unwrap_or_default();
        let [x, y, z] = std::array::from_fn(|axis| self.motion[axis] + flick[axis]);
        let scale = 2000 << (self.regs[lis::CTRL6] >> 4 & 3);
        [-x, y, z].map(|mg| ((mg * 2048 / scale).clamp(-2048, 2047) << 4) as i16)
    }

    fn sample(&mut self) {
        let new = self.measure();
        // The wake-up function watches the change since the last sample, in
        // 64ths of full scale.
        let threshold = i32::from(self.regs[lis::WAKE_UP_THS] & 0x3F) * 512;
        let mut woke = 0;
        for axis in 0..3 {
            let change = (i32::from(new[axis]) - i32::from(self.last[axis])).abs() / 2;
            if threshold > 0 && change > threshold {
                woke |= 1 << (2 - axis);
            }
        }
        if self.regs[lis::CTRL7] & 1 << 5 != 0 {
            // Without LIR it is only as long as it lasts.
            self.woke = if self.regs[lis::CTRL3] & 1 << 4 != 0 { self.woke | woke } else { woke };
        }
        self.last = new;
        self.regs[lis::STATUS] |= 1;
        match self.regs[lis::FIFO_CTRL] >> 5 {
            0 => {}
            1 if self.fifo.len() == 32 => {}
            _ => {
                if self.fifo.len() == 32 {
                    self.fifo.pop_front();
                    self.overrun = true;
                }
                self.fifo.push_back(new);
            }
        }
    }

    fn reached(&self) -> bool {
        let threshold = usize::from(self.regs[lis::FIFO_CTRL] & 0x1F);
        threshold > 0 && self.fifo.len() >= threshold
    }

    /// INT1.
    pub fn line(&self) -> bool {
        let int1 = self.regs[lis::CTRL4];
        let enabled = self.regs[lis::CTRL7] & 1 << 5 != 0;
        let int2_too = self.regs[lis::CTRL7] & 1 << 6 != 0;
        enabled && int1 & 1 << 5 != 0 && self.woke != 0 || int1 & 1 << 1 != 0 && self.reached() || int2_too && self.regs[lis::CTRL5] & 1 << 3 != 0 && self.overrun
    }

    fn read(&mut self) -> u8 {
        let at = self.at;
        self.at = if at == lis::OUT + 5 { lis::OUT } else { (at + 1) % 0x40 };
        match at {
            _ if (lis::OUT..lis::OUT + 6).contains(&at) => {
                let byte = at - lis::OUT;
                let sample = self.fifo.front().copied().unwrap_or(self.last);
                if byte == 5 {
                    self.fifo.pop_front();
                    self.overrun = false;
                    self.regs[lis::STATUS] &= !1;
                }
                sample[byte / 2].to_le_bytes()[byte % 2]
            }
            lis::FIFO_SAMPLES => self.fifo.len() as u8 | u8::from(self.overrun) << 6 | u8::from(self.reached()) << 7,
            lis::WAKE_UP_SRC => {
                let woke = std::mem::take(&mut self.woke);
                woke | u8::from(woke != 0) << 3
            }
            lis::ALL_INT_SRC => u8::from(std::mem::take(&mut self.woke) != 0),
            _ => self.regs[at],
        }
    }

    fn write(&mut self, byte: u8, now: u64) {
        let at = self.at % 0x40;
        self.at = (at + 1) % 0x40;
        match at {
            lis::CTRL1 => {
                let was = self.period();
                self.regs[at] = byte;
                if self.period() != was {
                    self.next = self.period().map(|period| now + period);
                }
            }
            // A soft reset, or a reload of its trim, is over at once.
            lis::CTRL2 if byte & 1 << 6 != 0 => *self = Accel { motion: self.motion, addressed: true, at: self.at, ..Accel::default() },
            lis::CTRL2 => self.regs[at] = byte & !(1 << 7),
            lis::CTRL3 => {
                // One sample, asked for.
                if byte & 0b11 == 0b11 && self.regs[lis::CTRL1] >> 2 & 3 == 2 {
                    self.sample();
                }
                self.regs[at] = byte & !1;
            }
            lis::FIFO_CTRL => {
                self.regs[at] = byte;
                if byte >> 5 == 0 {
                    self.fifo.clear();
                    self.overrun = false;
                }
            }
            0x0F | lis::STATUS..=0x2D | lis::FIFO_SAMPLES | lis::WAKE_UP_SRC..=lis::ALL_INT_SRC => {}
            _ => self.regs[at] = byte,
        }
    }

    fn due(&self) -> Option<u64> {
        // Asked for one at a time, it does not go on by itself.
        self.next.filter(|_| self.regs[lis::CTRL1] >> 2 & 3 != 2)
    }

    fn advance(&mut self, now: u64) {
        while let (Some(at), Some(period)) = (self.due().filter(|&at| at <= now), self.period()) {
            self.sample();
            self.next = Some(at + period);
        }
    }
}

/// The magnetometer, somewhere in the northern hemisphere: a fifth of a
/// gauss towards the top of the face, and twice that down.
#[derive(Clone, Debug, Default)]
pub struct Magnetometer {
    regs: Vec<u8>,
    at: u8,
    addressed: bool,
    /// A measurement is ready then.
    ready: Option<u64>,
}

impl Magnetometer {
    const FIELD: [i32; 3] = [-205, 0, -410];

    fn done(&self, now: u64) -> bool {
        self.ready.is_some_and(|at| at <= now)
    }

    fn period(&self) -> Option<u64> {
        let continuous = self.regs[0x1D] & 1 << 4 != 0;
        continuous.then(|| 1000 * MS / u64::from(self.regs[0x1A]).max(1))
    }

    fn read(&mut self, now: u64) -> u8 {
        let at = self.at;
        self.at = self.at.wrapping_add(1);
        match at {
            0x00..=0x05 => {
                if at == 5 {
                    self.ready = self.period().map(|period| now + period);
                }
                let counts = (32768 + Self::FIELD[usize::from(at / 2)]) as u16;
                counts.to_be_bytes()[usize::from(at % 2)]
            }
            0x18 => 1 << 4 | u8::from(self.done(now)) << 6,
            0x39 => 0x10,
            _ => self.regs[usize::from(at)],
        }
    }

    fn write(&mut self, byte: u8, now: u64) {
        let at = usize::from(self.at);
        self.at = self.at.wrapping_add(1);
        self.regs[at] = byte;
        match at {
            0x1B if byte & 1 != 0 => self.ready = Some(now + 7 * MS),
            0x1C if byte & 1 << 7 != 0 => self.regs.fill(0),
            0x1D => self.ready = self.period().map(|period| now + period),
            _ => {}
        }
    }
}

/// The touch controller. It answers while it is awake; asleep, only its
/// reset pin wakes it. Each report is a pulse on its interrupt pin.
#[derive(Clone, Debug, Default)]
pub struct Touch {
    awake: bool,
    regs: Vec<u8>,
    at: u8,
    addressed: bool,
    /// The finger, and since when and where it came down.
    finger: Option<(u16, u16)>,
    began: Option<(u64, (u16, u16))>,
    moved: bool,
    /// Reports to make: where, whether it is down, and a gesture.
    reports: VecDeque<((u16, u16), bool, u8)>,
    next: Option<u64>,
    /// The pulse ends then.
    pulse: Option<u64>,
    /// A tap just made: a click, unless another follows.
    tapped: Option<(u64, (u16, u16))>,
    second: bool,
}

/// The version of its own firmware a watch's touch controller has by the
/// time it is sold: what Pebble OS v4.48.4 compares it with, and would
/// write to it otherwise, which this does not take.
const TOUCH_VERSION: u8 = 7;
const CLICK: u8 = 0x05;
const DOUBLE_CLICK: u8 = 0x0B;

impl Touch {
    /// How often it scans, and how long its pulse is.
    const SCAN: u64 = 10 * MS;
    const PULSE: u64 = MS;

    pub fn line(&self) -> bool {
        self.pulse.is_none()
    }

    /// Its supply and its reset pin, both up or not.
    pub fn power(&mut self, on: bool, now: u64) {
        let finger = self.finger;
        *self = Touch { awake: on, regs: vec![0; 256], ..Touch::default() };
        self.regs[0xA7] = 0xB5;
        self.regs[0xA9] = TOUCH_VERSION;
        self.finger = finger;
        if on && finger.is_some() {
            self.finger(finger, now);
        }
    }

    pub fn finger(&mut self, at: Option<(u16, u16)>, now: u64) {
        let was = std::mem::replace(&mut self.finger, at);
        if !self.awake {
            return;
        }
        match (self.began, at) {
            (None, Some(at)) => {
                self.second = self.tapped.take().is_some();
                self.began = Some((now, at));
                self.moved = false;
                self.reports.push_back((at, true, 0));
            }
            (Some((_, from)), Some(at)) => {
                self.moved |= at.0.abs_diff(from.0).max(at.1.abs_diff(from.1)) > 12;
                // Only the latest place matters.
                let waiting = self.reports.len() > 1;
                match self.reports.back_mut() {
                    Some((place, true, _)) if waiting => *place = at,
                    _ => self.reports.push_back((at, true, 0)),
                }
            }
            (Some((since, from)), None) => {
                let at = was.unwrap_or(from);
                self.began = None;
                self.reports.push_back((at, false, 0));
                if !self.moved && now - since < 300 * MS {
                    if std::mem::take(&mut self.second) {
                        self.reports.push_back((at, false, DOUBLE_CLICK));
                    } else {
                        self.tapped = Some((now + 200 * MS, at));
                    }
                }
            }
            (None, None) => {}
        }
        if self.next.is_none() && !self.reports.is_empty() {
            self.next = Some(now + MS);
        }
    }

    fn due(&self) -> Option<u64> {
        [self.next, self.pulse, self.tapped.map(|(at, _)| at)].into_iter().flatten().min()
    }

    fn advance(&mut self, now: u64) {
        if self.pulse.is_some_and(|at| at <= now) {
            self.pulse = None;
        }
        if let Some((_, place)) = self.tapped.filter(|&(at, _)| at <= now) {
            self.tapped = None;
            self.reports.push_back((place, false, CLICK));
            self.next = self.next.or(Some(now));
        }
        if self.next.is_some_and(|at| at <= now) {
            self.next = None;
            if let Some(((x, y), down, gesture)) = self.reports.pop_front() {
                self.regs[1] = gesture;
                self.regs[2] = u8::from(down);
                self.regs[3..5].copy_from_slice(&x.to_be_bytes());
                self.regs[5..7].copy_from_slice(&y.to_be_bytes());
                self.pulse = Some(now + Self::PULSE);
                self.next = Some(now + Self::SCAN);
            }
        }
    }

    fn write(&mut self, byte: u8) {
        let at = usize::from(self.at);
        self.at = self.at.wrapping_add(1);
        self.regs[at] = byte;
        if at == 0xE5 && byte == 3 {
            let regs = std::mem::take(&mut self.regs);
            *self = Touch { regs, finger: self.finger, ..Touch::default() };
        }
    }
}

/// The power chip. Its registers are a page and an offset; most of its
/// "registers" are tasks, done by writing one.
#[derive(Clone, Debug)]
pub struct Pmic {
    regs: Vec<u8>,
    at: usize,
    addressed: u8,
    charging: bool,
    bucks: [bool; 2],
    switches: [bool; 2],
    battery: u8,
    plugged: bool,
    decicelsius: i32,
    /// Told to go into ship mode: everything off.
    pub ship: bool,
}

/// Its events come in groups — of the ADC, the charger in three, its
/// ship-mode button, the supply in two, its GPIOs — each of four registers:
/// set, clear, and the same for which of them interrupt.
mod event {
    pub const ADC: usize = 0x02;
    pub const CHARGER1: usize = 0x0A;
    pub const VBUSIN0: usize = 0x16;
}

impl Default for Pmic {
    fn default() -> Pmic {
        let world = World::default();
        Pmic {
            regs: vec![0; 0x1000],
            at: 0,
            addressed: 0,
            charging: false,
            bucks: [true; 2],
            switches: [false; 2],
            battery: world.battery,
            plugged: world.plugged,
            decicelsius: world.decicelsius,
            ship: false,
        }
    }
}

impl Pmic {
    /// GPIO1, which the driver makes the interrupt's output.
    pub fn line(&self) -> bool {
        self.regs[0x0601] == 5 && (0x02..0x22).step_by(4).any(|group| self.regs[group] & self.regs[group + 2] != 0)
    }

    fn raise(&mut self, group: usize, events: u8) {
        self.regs[group] |= events;
    }

    fn set_world(&mut self, world: &World) {
        if world.plugged != self.plugged {
            self.raise(event::VBUSIN0, if world.plugged { 1 } else { 2 });
        }
        if self.plugged && self.charging && self.battery < 100 && world.battery == 100 {
            self.raise(event::CHARGER1, 1 << 4);
        }
        (self.battery, self.plugged, self.decicelsius) = (world.battery, world.plugged, world.decicelsius);
    }

    /// Milliamperes into the battery, or out of it.
    fn current(&self) -> i32 {
        match (self.plugged && self.charging, self.battery) {
            (true, 100) => 0,
            (true, 90..) => 70 * i32::from(100 - self.battery) / 10,
            (true, _) => 70,
            _ => -4,
        }
    }

    pub fn millivolts(&self) -> u32 {
        // Three ohms inside it.
        (open_circuit(self.battery) as i32 + 3 * self.current()).max(0) as u32
    }

    fn measure(&mut self, msb: usize, lsbs: usize, shift: u32, raw: u32) {
        let raw = raw.min(1023);
        self.regs[msb] = (raw >> 2) as u8;
        self.regs[lsbs] = self.regs[lsbs] & !(3 << shift) | ((raw & 3) as u8) << shift;
    }

    fn read(&mut self) -> u8 {
        let at = self.at;
        self.at = (at + 1) % 0x1000;
        match at {
            // An event's two registers read the same, and so do its enables.
            0x02..=0x21 => self.regs[at & !1],
            0x0207 => u8::from(self.plugged),
            0x0334 => match (self.plugged && self.charging, self.battery) {
                (false, _) => 0,
                (true, 100) => 1 << 1,
                (true, 90..) => 1 << 4,
                (true, 0..=2) => 1 << 2,
                _ => 1 << 3,
            },
            // Each buck gives what it was asked for, in PFM, and is good.
            0x0410 | 0x0411 => self.regs[0x0408 + 2 * (at - 0x0410)],
            0x0434 => u8::from(self.bucks[0]) << 2 | u8::from(self.bucks[1]) << 6,
            0x0804 => (0..2).fold(0, |status, n| {
                let on = if self.regs[0x0808 + n] & 1 != 0 { 2 } else { 1 };
                status | if self.switches[n] { on << (2 * n) } else { 0 }
            }),
            0x061E => (0..5).fold(0, |levels, n| levels | u8::from(self.regs[0x0600 + n] == 8) << n),
            _ => self.regs[at],
        }
    }

    fn write(&mut self, byte: u8) {
        let at = self.at;
        self.at = (at + 1) % 0x1000;
        match at {
            0x02..=0x21 if at & 1 == 0 => self.regs[at] |= byte,
            0x02..=0x21 => self.regs[at - 1] &= !byte,
            0x0304 if byte & 1 != 0 => self.charging = true,
            0x0305 if byte & 1 != 0 => self.charging = false,
            0x0400..=0x0403 if byte & 1 != 0 => self.bucks[(at - 0x0400) / 2] = at & 1 == 0,
            0x0800..=0x0803 if byte & 1 != 0 => self.switches[(at - 0x0800) / 2] = at & 1 == 0,
            0x0500 if byte & 1 != 0 => {
                self.measure(0x0511, 0x0515, 0, self.millivolts() * 1023 / 5000);
                self.raise(event::ADC, 1 << 0);
                if self.regs[0x0524] & 1 != 0 {
                    // Of full scale: the charge's own current and a quarter
                    // more, or the discharge limit and an eighth.
                    let current = self.current();
                    let limit = if self.regs[0x030A] > 100 { 1000 } else { 200 };
                    let set = 4 * i32::from(self.regs[0x0308]) + 2 * i32::from(self.regs[0x0309] & 1);
                    let (mode, full) = if current > 0 { (3, set.max(1) * 125) } else { (1, limit * 112) };
                    self.regs[0x0510] = mode << 2;
                    self.measure(0x0518, 0x051A, 4, (current.abs() * 100 * 1023 / full) as u32);
                    self.raise(event::ADC, 1 << 6);
                }
            }
            0x0501 if byte & 1 != 0 => {
                // A 10k thermistor of beta 3380, against its like.
                let kelvin = f64::from(self.decicelsius) / 10.0 + 273.15;
                let raw = 1024.0 / (1.0 + (3380.0 * (1.0 / 298.15 - 1.0 / kelvin)).exp());
                self.measure(0x0512, 0x0515, 2, raw.round() as u32);
                self.raise(event::ADC, 1 << 1);
            }
            0x0503 if byte & 1 != 0 => {
                self.measure(0x0514, 0x0515, 6, self.millivolts() * 1023 / 6375);
                self.raise(event::ADC, 1 << 3);
            }
            0x0B02 if byte & 1 != 0 => self.ship = !self.plugged,
            _ => self.regs[at] = byte,
        }
    }
}

/// The light sensor, on the first of the power chip's load switches.
#[derive(Clone, Debug, Default)]
pub struct Light {
    regs: Vec<u8>,
    at: u8,
    addressed: bool,
    ready: Option<u64>,
    lux: u32,
}

impl Light {
    fn read(&mut self, now: u64) -> u8 {
        let at = self.at;
        self.at = self.at.wrapping_add(1);
        let ready = self.ready.is_some_and(|at| at <= now);
        // 517 counts to 50 lux, as the board has it calibrated.
        let counts = if ready { (self.lux * 517 / 50).min(0xFFFF) as u16 } else { 0 };
        match at {
            0x10 => u8::from(ready) << 7,
            0x13 => counts.to_be_bytes()[0],
            0x14 => counts.to_be_bytes()[1],
            0x3E => 0xE5,
            _ => self.regs[usize::from(at)],
        }
    }

    fn write(&mut self, byte: u8, now: u64) {
        let at = usize::from(self.at);
        self.at = self.at.wrapping_add(1);
        self.regs[at] = byte;
        match at {
            // A first integration takes 99 ms.
            0x00 if byte & 0b10 == 0 => self.ready = None,
            0x00 => self.ready = self.ready.or(Some(now + 99 * MS)),
            0x80 => {
                self.regs.fill(0);
                self.ready = None;
            }
            _ => {}
        }
    }
}

/// The haptics' driver, and the motor on it.
#[derive(Clone, Debug, Default)]
pub struct Haptics {
    on: bool,
    regs: Vec<u8>,
    at: u8,
    addressed: bool,
    /// Playing, until then if it ends by itself.
    playing: Option<Option<u64>>,
    /// How many times it has begun to.
    pub starts: u64,
    millivolts: u32,
}

impl Haptics {
    pub fn power(&mut self, on: bool) {
        *self = Haptics { on, regs: vec![0; 256], millivolts: self.millivolts, starts: self.starts, ..Haptics::default() };
    }

    pub fn running(&self) -> bool {
        self.playing.is_some()
    }

    /// How hard the motor is driven, of 255.
    pub fn gain(&self) -> u8 {
        if self.running() { self.regs[0x07] } else { 0 }
    }

    fn read(&mut self) -> u8 {
        let at = usize::from(self.at);
        self.at = self.at.wrapping_add(1);
        // The resonance it last found, 240 Hz, as a period of 384 kHz.
        let [high, low] = (384_000u32 / 240).to_be_bytes()[2..] else { unreachable!() };
        let battery = self.millivolts * 1024 / 6100;
        match at {
            0x25 => high,
            0x26 => low,
            0x3F => if self.running() { 7 } else { 0 },
            0x55 => (battery >> 2) as u8,
            0x57 => (battery as u8 & 3) << 4,
            _ => self.regs[at],
        }
    }

    fn write(&mut self, byte: u8, now: u64) {
        let at = usize::from(self.at);
        // The waveform memory's port stays where it is.
        if at != 0x42 {
            self.at = self.at.wrapping_add(1);
        }
        match at {
            0x00 => self.regs.fill(0),
            0x09 => {
                if byte & 0b10 != 0 {
                    self.playing = None;
                } else if byte & 1 != 0 {
                    self.starts += u64::from(self.playing.is_none());
                    self.playing = match self.regs[0x08] & 3 {
                        // A cycle of 50 samples at 12 kHz, looped.
                        0 => match self.regs[0x12] >> 4 {
                            0xF => Some(None),
                            loops => Some(Some(now + (u64::from(loops) + 1) * 50 * 1000 * MS / 12_000)),
                        },
                        2 => Some(Some(now + 60 * MS)),
                        _ => None,
                    };
                }
            }
            0x44 => {
                self.regs[at] = byte;
                if byte & 1 << 6 != 0 {
                    self.playing = None;
                }
            }
            _ => self.regs[at] = byte,
        }
    }

    fn due(&self) -> Option<u64> {
        self.playing.flatten()
    }
}

#[derive(Clone, Debug)]
pub struct Board {
    pub world: World,
    pub accel: Accel,
    pub magnetometer: Magnetometer,
    pub touch: Touch,
    pub pmic: Pmic,
    pub light: Light,
    pub haptics: Haptics,
    /// How often each has been spoken to, and addresses nobody has.
    pub spoken: [u32; 6],
    pub unanswered: std::collections::BTreeSet<(usize, u8)>,
}

impl Default for Board {
    fn default() -> Board {
        let world = World::default();
        let mut board = Board {
            accel: Accel::default(),
            magnetometer: Magnetometer { regs: vec![0; 256], ..Magnetometer::default() },
            touch: Touch { regs: vec![0; 256], ..Touch::default() },
            pmic: Pmic::default(),
            light: Light { regs: vec![0; 256], lux: world.lux, ..Light::default() },
            haptics: Haptics { regs: vec![0; 256], ..Haptics::default() },
            spoken: [0; 6],
            unanswered: Default::default(),
            world,
        };
        board.haptics.millivolts = board.pmic.millivolts();
        board
    }
}

const PARTS: [(usize, u8, &str); 6] = [
    (0, 0x19, "LIS2DW12 accelerometer"),
    (0, 0x30, "MMC5603NJ magnetometer"),
    (1, 0x15, "CST816S touch controller"),
    (2, 0x6B, "nPM1300 power management"),
    (2, 0x48, "W1160 light sensor"),
    (2, 0x58, "AW86225 haptics driver"),
];

impl Board {
    fn part(bus: usize, address: u8) -> Option<usize> {
        PARTS.iter().position(|&(b, a, _)| (b, a) == (bus, address))
    }

    pub fn wired(&self) -> Vec<String> {
        PARTS.iter().map(|(bus, address, name)| format!("I2C{} {address:#04x} {name}", bus + 1)).collect()
    }

    /// The wrist flicked, as it is to see the time.
    pub fn flick(&mut self) {
        self.accel.flick = [[300, 900, 700], [-400, -1100, -900], [500, 1300, 800], [-300, -900, -700], [200, 500, 300], [-100, -200, -100]].into();
    }

    pub fn set_world(&mut self, world: World, _now: u64) {
        self.accel.motion = world.motion;
        self.light.lux = world.lux;
        self.pmic.set_world(&world);
        self.haptics.millivolts = self.pmic.millivolts();
        self.world = world;
    }

    /// The chip reset: a transfer cut off is over. The parts, each with its
    /// own supply and reset, go on.
    pub fn reset(&mut self) {
        for (bus, address, _) in PARTS {
            self.stop(bus, address, 0);
        }
    }

    pub fn start(&mut self, bus: usize, address: u8, read: bool, _now: u64) -> bool {
        let Some(part) = Self::part(bus, address) else {
            self.unanswered.insert((bus, address));
            return false;
        };
        let answers = match part {
            2 => self.touch.awake,
            4 => self.pmic.switches[0],
            5 => self.haptics.on,
            _ => true,
        };
        if answers {
            self.spoken[part] += 1;
            if !read {
                self.unaddress(part);
            }
        }
        answers
    }

    /// The next byte written is the register's address.
    fn unaddress(&mut self, part: usize) {
        match part {
            0 => self.accel.addressed = false,
            1 => self.magnetometer.addressed = false,
            2 => self.touch.addressed = false,
            3 => self.pmic.addressed = 0,
            4 => self.light.addressed = false,
            _ => self.haptics.addressed = false,
        }
    }

    pub fn write(&mut self, bus: usize, address: u8, byte: u8, now: u64) {
        let first = |addressed: &mut bool| !std::mem::replace(addressed, true);
        match Self::part(bus, address) {
            Some(0) if first(&mut self.accel.addressed) => self.accel.at = usize::from(byte & 0x3F),
            Some(0) => self.accel.write(byte, now),
            Some(1) if first(&mut self.magnetometer.addressed) => self.magnetometer.at = byte,
            Some(1) => self.magnetometer.write(byte, now),
            Some(2) if first(&mut self.touch.addressed) => self.touch.at = byte,
            Some(2) => self.touch.write(byte),
            Some(3) => match self.pmic.addressed {
                0 | 1 => {
                    self.pmic.at = (self.pmic.at << 8 | usize::from(byte)) % 0x1000;
                    self.pmic.addressed += 1;
                }
                _ => self.pmic.write(byte),
            },
            Some(4) if first(&mut self.light.addressed) => self.light.at = byte,
            Some(4) => self.light.write(byte, now),
            Some(5) if first(&mut self.haptics.addressed) => self.haptics.at = byte,
            Some(5) => self.haptics.write(byte, now),
            _ => {}
        }
    }

    pub fn read(&mut self, bus: usize, address: u8, now: u64) -> u8 {
        match Self::part(bus, address) {
            Some(0) => self.accel.read(),
            Some(1) => self.magnetometer.read(now),
            Some(2) => {
                let at = usize::from(self.touch.at);
                self.touch.at = self.touch.at.wrapping_add(1);
                self.touch.regs[at]
            }
            Some(3) => self.pmic.read(),
            Some(4) => self.light.read(now),
            Some(5) => self.haptics.read(),
            _ => 0xFF,
        }
    }

    pub fn stop(&mut self, bus: usize, address: u8, _now: u64) {
        if let Some(part) = Self::part(bus, address) {
            self.unaddress(part);
        }
    }

    pub fn due(&self) -> Option<u64> {
        [self.accel.due(), self.touch.due(), self.haptics.due()].into_iter().flatten().min()
    }

    pub fn advance(&mut self, now: u64) {
        self.accel.advance(now);
        self.touch.advance(now);
        if self.haptics.due().is_some_and(|at| at <= now) {
            self.haptics.playing = None;
        }
    }
}
