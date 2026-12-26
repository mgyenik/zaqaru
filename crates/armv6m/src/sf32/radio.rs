//! The radio's analog side, as far as its calibration can see it.
//!
//! Before Pebble OS starts the Bluetooth processor it calibrates the radio:
//! it sweeps the oscillators' capacitor banks and bias against a counter,
//! and finds the settings that null the transmitter's leakage by sampling
//! it. Nothing is transmitted here, but the search has to find something,
//! so each thing measured answers as a plausible radio's would: a counter
//! that falls as capacitance is added, a detector with a peak, a leakage
//! with a null.

use super::Unit;

mod rfc {
    pub const VCO_REG1: u32 = 0x800;
    pub const VCO_REG2: u32 = 0x804;
    pub const VCO_REG3: u32 = 0x808;
    pub const FBDV_REG1: u32 = 0x814;
    pub const FBDV_REG2: u32 = 0x818;
    pub const EDR_CAL_REG1: u32 = 0x824;
    pub const OSLO_REG: u32 = 0x828;
    pub const ROSCAL_REG2: u32 = 0x880;
    pub const RCROSCAL_REG: u32 = 0x884;
    pub const PACAL_REG: u32 = 0x888;
    pub const IQ_PWR_REG1: u32 = 0x8A8;
    pub const IQ_PWR_REG2: u32 = 0x8AC;
}
const PHY_TX_HFP_CFG: u32 = 0x118;
const MAC_RCCAL_CTRL: u32 = 0x114;
const MAC_RCCAL_RESULT: u32 = 0x118;

/// The bias at which either oscillator's amplitude is right.
const BIAS: u32 = 0x30;
/// Where this radio's nulls are: the offsets and the image's coefficients.
const NULL: (i32, i32, i32, i32) = (5, -7, 0x3800, 0x1010);

#[derive(Clone, Debug, Default)]
pub struct Radio {
    /// A measurement of the 10 kHz clock against the crystal: how many of
    /// its cycles, and when it is done.
    gate: Option<(u32, u64)>,
    counted: Option<u32>,
}

fn signed(value: u32, bits: u32) -> i32 {
    ((value << (32 - bits)) as i32) >> (32 - bits)
}

impl Radio {
    pub fn due(&self) -> Option<u64> {
        self.gate.map(|(_, at)| at)
    }

    pub fn advance(&mut self, now: u64) {
        if let Some((cycles, _)) = self.gate.filter(|&(_, at)| at <= now) {
            self.gate = None;
            // The crystal's 48 MHz, counted over cycles of 10 kHz.
            self.counted = Some(cycles * 4800);
        }
    }

    /// A register of the MAC's written.
    pub fn written(&mut self, offset: u32, value: u32, now: u64) {
        if offset == MAC_RCCAL_CTRL && value & 1 << 17 != 0 {
            let cycles = (value & 0xFFFF).max(1);
            self.counted = None;
            self.gate = Some((cycles, now + u64::from(cycles) * super::LRC10_PS));
        }
    }

    pub(super) fn read(&self, unit: Unit, offset: u32, stored: u32, reg: impl Fn(Unit, u32) -> u32, _now: u64) -> u32 {
        match (unit, offset) {
            (Unit::BtMac, MAC_RCCAL_RESULT) => self.counted.map_or(0, |count| count | 1 << 31),
            (Unit::BtMac, MAC_RCCAL_CTRL) => stored & !(1 << 17),
            // Each bank's amplitude: out of range but at its bias, and which
            // way to go to it.
            (Unit::BtRfc, rfc::VCO_REG2) => {
                let bias = |register: u32| reg(Unit::BtRfc, register) >> 8 & 0x7F;
                let (five, three) = (bias(rfc::VCO_REG3), bias(rfc::EDR_CAL_REG1));
                let flags = u32::from(three < BIAS) << 21 | u32::from(three != BIAS) << 22 | u32::from(five < BIAS) << 25 | u32::from(five != BIAS) << 26;
                stored & !(0b11 << 21 | 0b11 << 25) | flags
            }
            // The counter, done as soon as it runs.
            (Unit::BtRfc, rfc::FBDV_REG1) => stored & !1 | stored >> 2 & 1,
            (Unit::BtRfc, rfc::FBDV_REG2) => {
                let gate = stored & 0xFFFF;
                let (count, quoted) = if reg(Unit::BtRfc, rfc::VCO_REG1) & 1 << 12 != 0 {
                    let push = reg(Unit::BtPhy, PHY_TX_HFP_CFG) >> 22 & 0x3F;
                    (33_864 + 40 * (80 - (reg(Unit::BtRfc, rfc::VCO_REG3) & 0xFF) as i32) + 8 * push as i32, 7680)
                } else {
                    (33_670 + 35 * (80 - (reg(Unit::BtRfc, rfc::EDR_CAL_REG1) & 0xFF) as i32), 11_520)
                };
                // Each counts for its own gate, and is quoted for that.
                gate | ((i64::from(count) * i64::from(gate) / quoted).clamp(0, 0xFFFF) as u32) << 16
            }
            (Unit::BtRfc, rfc::OSLO_REG) => stored & !1 | u32::from(reg(Unit::BtRfc, rfc::EDR_CAL_REG1) >> 20 & 0x1F > 0x12),
            (Unit::BtRfc, rfc::ROSCAL_REG2) => stored | 1,
            // Its capacitor code, in the middle.
            (Unit::BtRfc, rfc::RCROSCAL_REG) => stored & !(1 << 20 | 0x1F << 26) | (stored >> 21 & 1) << 20 | 0x10 << 26,
            (Unit::BtRfc, rfc::PACAL_REG) => stored & !(0x1F << 2 | 0b10) | (stored & 1) << 1 | 8 << 3,
            _ => stored,
        }
    }

    /// What the general ADC sees of the peak detector: the most at one
    /// setting of the oscillator's tuning.
    pub fn detector(&self, edr_cal: u32) -> u32 {
        1600 - 200 * (edr_cal >> 16 & 7).abs_diff(3)
    }

    /// Samples of the receiver listening to the transmitter: a level, a
    /// tone for the carrier that leaks and one at twice it for the image,
    /// each as strong as what cancels it is wrong.
    pub(super) fn capture(&self, samples: usize, reg: impl Fn(Unit, u32) -> u32) -> Vec<u8> {
        let (power1, power2) = (reg(Unit::BtRfc, rfc::IQ_PWR_REG1), reg(Unit::BtRfc, rfc::IQ_PWR_REG2));
        let far = |a: i32, b: i32| f64::from(a).hypot(f64::from(b));
        let leak = far(signed(power2 >> 16 & 0x7FF, 11) - NULL.0, signed(power2 & 0x7FF, 11) - NULL.1);
        let image = far(signed(power1 & 0x3FFF, 14) - signed(NULL.2 as u32, 14), (power1 >> 14 & 0x3FFF) as i32 - NULL.3);
        let (leak, image) = ((2.0 * leak).min(150.0), (image / 32.0).min(100.0));
        let tuning = reg(Unit::BtRfc, rfc::EDR_CAL_REG1) >> 28;
        let level = 400.0 - 10.0 * f64::from(tuning.abs_diff(7));
        let period: [u32; 16] = std::array::from_fn(|k| {
            let phase = std::f64::consts::TAU * k as f64 / 16.0;
            (level + leak * phase.cos() + image * (2.0 * phase).cos()).round().clamp(0.0, 1023.0) as u32
        });
        (0..samples).flat_map(|k| period[k % 16].to_le_bytes()).collect()
    }
}
