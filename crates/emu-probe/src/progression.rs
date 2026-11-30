//! What the progression and save probes (#665) need beyond [`Emu::register_exec`]: py-desmume's
//! register writes and hooks added from inside a hook (return-address hooks), with its
//! one-callback-per-address rule, write watches, and byte writes.
//!
//! Handlers get a [`Ctx`] built on the session dust passes to them, which does not keep the
//! `dust-headless` process alive, so hooks added from a handler do not outlive the [`Emu`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::Handle;

use crate::{Cpu, Emu, Error, Hit, HookId, Ram, Result, Session};

/// One hook per address, as in py-desmume (`register_exec` on an address replaces its callback).
type Registry = Arc<Mutex<HashMap<(u32, bool), HookId>>>;

/// A hook handler's view of the emulator, stopped mid-frame at the hit.
#[derive(Clone)]
pub struct Ctx {
    pub ram: Ram,
    errors: Arc<Mutex<Vec<Error>>>,
    registry: Registry,
}

/// What a handler is: it gets the context and the hit (registers, frame).
pub trait Handler: FnMut(&Ctx, &Hit) -> Result<()> + Send + 'static {}
impl<F: FnMut(&Ctx, &Hit) -> Result<()> + Send + 'static> Handler for F {}

impl Ctx {
    /// Sets a register of the stopped ARM9: 0-14 are r0-r14, 15 the next instruction, 16 cpsr.
    pub fn set_reg(&self, reg: u32, value: u32) -> Result<()> {
        let s = &self.ram.session;
        self.ram.handle.block_on(s.set_reg(Cpu::Arm9, reg, value))
    }

    /// [`Emu::hook`] from inside a handler.
    pub fn hook(&self, addr: u32, handler: impl Handler) -> Result<HookId> {
        add(
            &self.ram.session,
            &self.ram.handle,
            &self.errors,
            &self.registry,
            addr,
            false,
            0,
            handler,
        )
    }
}

impl Ram {
    pub fn write(&self, addr: u32, data: &[u8]) -> Result<()> {
        self.handle
            .block_on(self.session.write(Cpu::Arm9, addr, data))
    }

    pub fn write_u8(&self, addr: u32, value: u8) -> Result<()> {
        self.handle
            .block_on(self.session.write_u8(Cpu::Arm9, addr, value))
    }
}

#[allow(clippy::too_many_arguments)]
fn add(
    session: &Session,
    handle: &Handle,
    errors: &Arc<Mutex<Vec<Error>>>,
    registry: &Registry,
    addr: u32,
    write: bool,
    size: u32,
    mut handler: impl Handler,
) -> Result<HookId> {
    let (handle2, errors2, registry2) = (handle.clone(), Arc::clone(errors), Arc::clone(registry));
    let handler = Arc::new(Mutex::new(move |session: Session, hit: Hit| {
        let ctx = Ctx {
            ram: Ram {
                session,
                handle: handle2.clone(),
            },
            errors: Arc::clone(&errors2),
            registry: Arc::clone(&registry2),
        };
        if let Err(err) = handler(&ctx, &hit) {
            errors2
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(err);
        }
    }));
    let on_hit = move |session: Session, hit: Hit| {
        let handler = Arc::clone(&handler);
        async move {
            // The handler makes blocking calls; let this runtime worker block for it.
            tokio::task::block_in_place(|| {
                (handler.lock().unwrap_or_else(PoisonError::into_inner))(session, hit);
            });
        }
    };
    let id = handle.block_on(async {
        if write {
            session.on_write(Cpu::Arm9, addr, size, &[], on_hit).await
        } else {
            session.on_exec(Cpu::Arm9, addr, &[], on_hit).await
        }
    })?;
    let old = registry
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert((addr, write), id);
    if let Some(old) = old {
        handle.block_on(session.remove_hook(old))?;
    }
    Ok(id)
}

/// The hooks of one probe run, one per address (py-desmume's rule); [`Ctx::hook`] adds to the
/// same set. Get it with [`Emu::hooks`].
pub struct Hooks {
    ram: Ram,
    errors: Arc<Mutex<Vec<Error>>>,
    registry: Registry,
}

impl Hooks {
    /// py-desmume's `register_exec` with register access: `handler` runs each time the ARM9 is
    /// about to execute `addr`, and replaces a handler added there before (also from a
    /// handler). An error it returns fails the [`Emu::cycle`] it happened in.
    pub fn exec(&self, addr: u32, handler: impl Handler) -> Result<HookId> {
        let r = &self.ram;
        add(
            &r.session,
            &r.handle,
            &self.errors,
            &self.registry,
            addr,
            false,
            0,
            handler,
        )
    }

    /// py-desmume's `register_write`: `handler` runs after each ARM9 store to the `size` bytes
    /// at `addr` (`hit.addr` is the address written).
    pub fn write(&self, addr: u32, size: u32, handler: impl Handler) -> Result<HookId> {
        let r = &self.ram;
        add(
            &r.session,
            &r.handle,
            &self.errors,
            &self.registry,
            addr,
            true,
            size,
            handler,
        )
    }
}

impl Emu {
    /// A new hook set; its handlers do not keep the server alive, so it needs no cleanup.
    pub fn hooks(&self) -> Hooks {
        Hooks {
            ram: self.ram(),
            errors: Arc::clone(&self.errors),
            registry: Registry::default(),
        }
    }

    /// Imports a cartridge save (`.sav`, or a `.dsv` without its footer), as py-desmume's
    /// `backup.import_file`.
    pub fn import_save(&self, path: impl AsRef<std::path::Path>) -> Result<()> {
        self.block_on(self.session.import_save(path))
    }

    /// Writes the cartridge save as a raw `.sav` (paths are read by the server).
    pub fn export_save(&self, path: impl AsRef<std::path::Path>) -> Result<()> {
        self.block_on(
            self.session
                .export_save(path, crate::dust_client::SaveFormat::Raw),
        )
    }

    /// The emulator's frame count.
    pub fn frame(&self) -> Result<u64> {
        Ok(self.block_on(self.session.status())?.frame)
    }
}
