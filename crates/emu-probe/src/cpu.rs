//! Register writes, byte writes and write watches, for the combat, status, AI and input
//! probes (#664): py-desmume's `register_arm9.rN = v`, `set_next_instruction`, `write_byte`
//! and `memory.register_write`.

use std::sync::{Arc, Mutex, PoisonError};

use crate::{Cpu, Emu, Hit, HookId, Ram, Result, Session};

impl Ram {
    /// Sets an ARM9 register: 0-14 are r0-r14, 15 is the next instruction to execute
    /// (py-desmume's `r15 = addr` plus `set_next_instruction(addr)`), 16 is cpsr.
    pub fn set_reg(&self, reg: u32, value: u32) -> Result<()> {
        self.handle
            .block_on(self.session.set_reg(Cpu::Arm9, reg, value))
    }
}

impl Emu {
    /// Calls `handler` after each ARM9 store to the `size` bytes from `addr`
    /// (`emu.memory.register_write(addr, cb, size)`). `hit.value` is the value stored; an error
    /// the handler returns fails the [`Emu::cycle`] it happened in.
    pub fn register_write<F>(&self, addr: u32, size: u32, handler: F) -> Result<HookId>
    where
        F: FnMut(&Ram, &Hit) -> Result<()> + Send + 'static,
    {
        let handler = Arc::new(Mutex::new(handler));
        let ram = self.ram();
        let errors = Arc::clone(&self.errors);
        let on_hit = move |_: Session, hit: Hit| {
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
        let id = self.block_on(self.session.on_write(Cpu::Arm9, addr, size, &[], on_hit))?;
        self.hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(id);
        Ok(id)
    }
}
