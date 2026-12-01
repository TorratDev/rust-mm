//! What the RNG probes (#662) need beyond [`Emu`] and [`Ram`]: byte, halfword and register
//! writes from hook handlers (py-desmume's `write_byte`, `write_short`, `register_arm9.rX =`,
//! `set_next_instruction`), write watchpoints (`register_write`) and exec hooks added while a
//! hook runs (py-desmume can call `register_exec` from a callback).

use super::{Cpu, Emu, Hit, HookId, Ram, Result};
use std::sync::{Arc, Mutex, PoisonError};

pub fn write_u8(ram: &Ram, addr: u32, value: u8) -> Result<()> {
    ram.handle
        .block_on(ram.session.write_u8(Cpu::Arm9, addr, value))
}

pub fn write_u16(ram: &Ram, addr: u32, value: u16) -> Result<()> {
    ram.handle
        .block_on(ram.session.write_u16(Cpu::Arm9, addr, value))
}

/// Register `reg`: 0-14 are r0-r14, 15 sets the next instruction to execute
/// (py-desmume's `set_next_instruction`), 16 is cpsr.
pub fn set_reg(ram: &Ram, reg: u32, value: u32) -> Result<()> {
    ram.handle
        .block_on(ram.session.set_reg(Cpu::Arm9, reg, value))
}

/// [`Emu::register_exec`] for stores: calls `handler` after each ARM9 store to the `size`
/// bytes from `addr` (`Hit::value` is the value stored).
pub fn register_write<F>(emu: &Emu, addr: u32, size: u32, handler: F) -> Result<HookId>
where
    F: FnMut(&Ram, &Hit) -> Result<()> + Send + 'static,
{
    let handler = Arc::new(Mutex::new(handler));
    let ram = emu.ram();
    let errors = Arc::clone(&emu.errors);
    let on_hit = move |_, hit: Hit| {
        let (handler, ram, errors) = (Arc::clone(&handler), ram.clone(), Arc::clone(&errors));
        async move {
            tokio::task::block_in_place(|| {
                let mut handler = handler.lock().unwrap_or_else(PoisonError::into_inner);
                if let Err(err) = handler(&ram, &hit) {
                    errors
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(err);
                }
            });
        }
    };
    let id = emu.block_on(emu.session.on_write(Cpu::Arm9, addr, size, &[], on_hit))?;
    emu.hooks
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(id);
    Ok(id)
}

/// An exec hook added from inside a hook handler (py-desmume's `register_exec` in a callback).
/// It fires from the next time the ARM9 reaches `addr`. `handler` cannot fail the frame: keep
/// its errors yourself. The caller removes the hook with [`remove_hook`] before the `Emu` drops,
/// or the server outlives it.
pub fn register_exec_in_hook<F>(ram: &Ram, addr: u32, handler: F) -> Result<HookId>
where
    F: FnMut(&Ram, &Hit) + Send + 'static,
{
    let handler = Arc::new(Mutex::new(handler));
    let inner = ram.clone();
    let on_hit = move |_, hit: Hit| {
        let (handler, ram) = (Arc::clone(&handler), inner.clone());
        async move {
            tokio::task::block_in_place(|| {
                (handler.lock().unwrap_or_else(PoisonError::into_inner))(&ram, &hit);
            });
        }
    };
    ram.handle
        .block_on(ram.session.on_exec(Cpu::Arm9, addr, &[], on_hit))
}

pub fn remove_hook(emu: &Emu, hook: HookId) -> Result<()> {
    emu.block_on(emu.session.remove_hook(hook))
}
