//! Writes and probe-launch helpers for the floor, overlay and script probes (#663).
//!
//! py-desmume probes poke bytes and registers from their hooks (`emu.memory.write_byte`,
//! `register_arm9.r0 = ...`); [`Poke`] gives [`Ram`] the same. [`take_firmware`] takes the
//! dust-only `--firmware FILE` out of a probe's arguments.

use std::path::PathBuf;

use dust_client::{Cpu, LaunchOptions, Result, SessionOptions};

#[cfg(doc)]
use crate::Emu;
use crate::Ram;

/// Byte, halfword and register writes, usable from hook handlers (the emulator is stopped
/// there, so a register write takes effect before the hooked instruction runs).
pub trait Poke {
    fn poke_u8(&self, addr: u32, value: u8) -> Result<()>;
    fn poke_u16(&self, addr: u32, value: u16) -> Result<()>;
    /// `reg` 0-14 are r0-r14 (dust-client `Session::set_reg`).
    fn set_reg(&self, reg: u32, value: u32) -> Result<()>;
}

impl Poke for Ram {
    fn poke_u8(&self, addr: u32, value: u8) -> Result<()> {
        self.handle
            .block_on(self.session.write_u8(Cpu::Arm9, addr, value))
    }

    fn poke_u16(&self, addr: u32, value: u16) -> Result<()> {
        self.handle
            .block_on(self.session.write_u16(Cpu::Arm9, addr, value))
    }

    fn set_reg(&self, reg: u32, value: u32) -> Result<()> {
        self.handle
            .block_on(self.session.set_reg(Cpu::Arm9, reg, value))
    }
}

/// Removes `--firmware FILE` from `args` (anywhere) and returns launch options with it, for
/// [`Emu::launch`]. Pass DeSmuME's firmware to get DeSmuME's boot seed (docs/golden-traces.md,
/// "On dust").
pub fn take_firmware(args: &mut Vec<String>) -> LaunchOptions {
    let mut firmware = None;
    if let Some(i) = args.iter().position(|a| a == "--firmware") {
        args.remove(i);
        if i < args.len() {
            firmware = Some(PathBuf::from(args.remove(i)));
        }
    }
    LaunchOptions {
        headless_bin: None,
        session: SessionOptions {
            firmware,
            ..Default::default()
        },
    }
}
