//! The SF32LB52's I2C controllers: a byte at a time, each sent on its way
//! by a write to TCR and answered in SR when the bus would have carried it.
//!
//! A read can also be given whole to the DMA controller: DNR says how many
//! bytes, TCR's RXREQ starts it, and DMADONE says they are all in memory.

use super::parts::Board;

const CR_DMAEN: u32 = 1 << 4;
const CR_LASTSTOP: u32 = 1 << 6;
const CR_RSTREQ: u32 = 1 << 30;
const CR_UR: u32 = 1 << 31;

const TCR_TB: u32 = 1 << 0;
const TCR_START: u32 = 1 << 1;
const TCR_STOP: u32 = 1 << 2;
const TCR_NACK: u32 = 1 << 3;
const TCR_MA: u32 = 1 << 4;
const TCR_RXREQ: u32 = 1 << 6;

const SR_NACK: u32 = 1 << 1;
const SR_UB: u32 = 1 << 2;
const SR_TE: u32 = 1 << 6;
const SR_RF: u32 = 1 << 7;
const SR_BED: u32 = 1 << 10;
const SR_MSD: u32 = 1 << 12;
const SR_DMADONE: u32 = 1 << 13;

/// Nine bits at 400 kHz.
const BYTE: u64 = 22_500_000;

#[derive(Clone, Debug, Default)]
pub struct I2c {
    cr: u32,
    tcr: u32,
    ier: u32,
    sr: u32,
    dbr: u32,
    sar: u32,
    lcr: u32,
    wcr: u32,
    dnr: u32,
    /// What TCR asked for, and when the bus has done it.
    at: Option<u64>,
    /// In a transfer that reads, or that writes; the address it is to.
    transfer: Option<(u8, bool)>,
}

impl I2c {
    pub fn read(&self, offset: u32) -> u32 {
        match offset {
            0x00 => self.cr,
            0x04 => self.tcr,
            0x08 => self.ier,
            0x0C => self.sr | if self.transfer.is_some() { SR_UB } else { 0 },
            0x10 => self.dbr,
            0x14 => self.sar,
            0x18 => self.lcr,
            0x1C => self.wcr,
            0x28 => self.dnr,
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u32, value: u32, now: u64) {
        match offset {
            0x00 => {
                if value & (CR_UR | CR_RSTREQ) != 0 {
                    self.at = None;
                    self.transfer = None;
                    self.sr = 0;
                    self.tcr = 0;
                }
                self.cr = value & !CR_RSTREQ;
            }
            0x04 => {
                self.tcr = value;
                let bytes = match value {
                    v if v & TCR_RXREQ != 0 => u64::from(self.dnr).max(1),
                    v if v & (TCR_TB | TCR_MA) != 0 => 1,
                    _ => return,
                };
                self.at = Some(now + bytes * BYTE);
            }
            0x08 => self.ier = value,
            0x0C => self.sr &= !value,
            0x10 => self.dbr = value & 0xFF,
            0x14 => self.sar = value,
            0x18 => self.lcr = value,
            0x1C => self.wcr = value,
            0x28 => self.dnr = value & 0xFFFF,
            _ => {}
        }
    }

    pub fn pending(&self) -> bool {
        self.sr & self.ier != 0
    }

    pub fn due(&self) -> Option<u64> {
        self.at
    }

    fn stop(&mut self, board: &mut Board, bus: usize, now: u64) {
        if let Some((address, _)) = self.transfer.take() {
            board.stop(bus, address, now);
        }
        self.sr |= SR_MSD;
    }

    /// The bus has done what TCR asked: the bytes it read, if they are for
    /// the DMA controller.
    pub fn advance(&mut self, board: &mut Board, bus: usize, now: u64) -> Option<Vec<u8>> {
        self.at = None;
        let tcr = std::mem::take(&mut self.tcr);
        if tcr & TCR_MA != 0 {
            self.stop(board, bus, now);
            return None;
        }
        if tcr & TCR_RXREQ != 0 {
            let (address, _) = self.transfer?;
            let bytes = (0..self.dnr.max(1)).map(|_| board.read(bus, address, now)).collect();
            self.sr |= SR_DMADONE;
            if self.cr & CR_LASTSTOP != 0 {
                self.stop(board, bus, now);
            }
            return (self.cr & CR_DMAEN != 0).then_some(bytes);
        }
        if tcr & TCR_START != 0 {
            let (address, read) = ((self.dbr >> 1) as u8, self.dbr & 1 != 0);
            if board.start(bus, address, read, now) {
                self.transfer = Some((address, read));
                self.sr &= !SR_NACK;
                self.sr |= SR_TE;
            } else {
                // Nobody answers: the controller lets the bus go itself.
                self.transfer = None;
                self.sr |= SR_NACK | SR_BED | SR_MSD;
            }
            return None;
        }
        match self.transfer {
            Some((address, true)) => {
                self.dbr = u32::from(board.read(bus, address, now));
                self.sr |= SR_RF;
                if tcr & TCR_NACK != 0 {
                    self.sr |= SR_NACK;
                }
            }
            Some((address, false)) => {
                board.write(bus, address, self.dbr as u8, now);
                self.sr |= SR_TE;
            }
            None => self.sr |= SR_BED,
        }
        if tcr & TCR_STOP != 0 {
            self.stop(board, bus, now);
        }
        None
    }
}
