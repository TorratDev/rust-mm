//! Runtime probe toolkit on the dust emulator (#660, #661).
//!
//! dust runs as its own process (`dust-headless`); this crate drives it over gRPC through
//! `dust-client`. The API follows the py-desmume probes in `verification/v7-trace`
//! (`retail_trace.py`, `pydesmume_dump.py`) so ports stay close to line by line, but it is
//! blocking, like py-desmume:
//!
//! | py-desmume | here |
//! |---|---|
//! | `DeSmuME(); emu.open(rom)` | [`Emu::launch`] |
//! | `emu.cycle(with_joystick=False)` | [`Emu::cycle`] |
//! | `emu.input.keypad_update(mask)` | [`Emu::keypad_update`] |
//! | `emu.memory.register_exec(addr, cb)` | [`Emu::register_exec`] |
//! | `emu.savestate.save_file` / `load_file` | [`Emu::save_state`] / [`Emu::load_state`] |
//! | `retail_trace.Ram(emu)` | [`Emu::ram`] |
//! | `keymask(Keys.KEY_A)` | [`keymask`]`(`[`keys::A`]`)` |
//!
//! Anything else `dust-client` offers (regs, writes, screenshots, saves) is on
//! [`Emu::session`], run with [`Emu::block_on`].
//!
//! dust timing differs from DeSmuME: frame numbers differ, game-logic values should not.
//! DeSmuME `.dst` states do not load in dust. The boot seed comes from the firmware MAC
//! (docs/re/rng.md), so pass the firmware DeSmuME uses ([`SessionOptions::firmware`]).

#![forbid(unsafe_code)]

pub mod cpu;
pub mod poke;

use std::collections::BTreeMap;
use std::future::Future;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

pub use dust_client::{
    self, Cpu, Error, Hit, HookId, LaunchOptions, Result, Session, SessionOptions, StateBytes,
};
use serde_json::{Value, json};
use tokio::runtime::{Handle, Runtime};

pub mod progression;
pub mod rng;

// Addresses from docs/re/*.md (supported EUR dump only), as in retail_trace.py.
/// `RunFractionalTurn_Async` (overlay 1).
pub const TRIGGER: u32 = 0x0214_11BC;
/// Pointer to the dungeon struct.
pub const G_DUNGEON: u32 = 0x020E_0788;
/// Global LCG state.
pub const S_PRNG: u32 = 0x020D_F704;
/// Dungeon LCG state (overlay 1).
pub const G_DUNGEON_RNG: u32 = 0x021B_3F58;
/// Dungeon preseed LCG state (overlay 1).
pub const G_DUNGEON_PRESEED: u32 = 0x021B_3F5C;
/// Tile grid offset and length in the dungeon struct.
pub const TILES: u32 = 0x34B8;
pub const TILES_LEN: u32 = 56 * 32 * 0x14;
/// Team (4) and wild (16) entity pointer arrays in the dungeon struct.
pub const TEAM: u32 = 0x11314;
pub const WILD: u32 = 0x11324;
/// Entity +0x20 is `isVisible` (`u8`).
pub const ENTITY_VISIBLE: u32 = 0x20;
/// Entity +0x70 is the info pointer.
pub const ENTITY_INFO: u32 = 0x70;
/// Start of the entity info status/speed/moves/belly block (`+0x99..+0x119`).
const INFO_V3_BASE: u32 = 0x99;
const INFO_V3_LEN: u32 = 0x80;
/// Pointer to the team inventory struct (`gTeamInventoryRef`).
pub const INV_PTR: u32 = 0x020D_ECF8;
/// Money offset inside the team inventory (`s32`).
pub const INV_MONEY: u32 = 0x234;
/// Bag slot count (20 × 3 bytes).
pub const BAG_SLOTS: usize = 20;
/// Held item offset inside entity info (`3` bytes).
pub const INFO_HELD: u32 = 0x5A;
/// Floor item high-water mark (`s16`), item byte array (`3 * 64`), and entity pointer array (`4 * 64`).
pub const NUM_ITEMS: u32 = 0x3424;
pub const FLOOR_ITEMS: u32 = 0x3364;
pub const ITEM_ENTS: u32 = 0x113B4;
pub const FLOOR_ITEM_SLOTS: usize = 64;
const ENTITY_TYPE_ITEM: u32 = 3;
/// Stairs spawn position (`s16 x, s16 y`, `-1` when unset) in the dungeon struct.
pub const STAIRS_SPAWN: u32 = 0xC0BC;
/// Trap entity pointer array (`64 * 4` bytes) in the dungeon struct.
pub const TRAPS: u32 = 0x114B4;
pub const TRAP_SLOTS: usize = 64;
const ENTITY_TYPE_TRAP: u32 = 2;

/// The global LCG multiplier: `s = s * LCG_MUL + 1` (docs/re/rng.md).
pub const LCG_MUL: u32 = 0x5D58_8B65;
/// 6 bytes, the console MAC address copied at boot; `SeedRng` seeds [`S_PRNG`] from them.
pub const SEED_SOURCE: u32 = 0x027F_FCF4;

/// `SeedRng`'s state from the 6 MAC bytes at [`SEED_SOURCE`]:
/// `m4*m5 + m2*m3 + m0*m1 + 0xD305` (docs/re/rng.md).
pub fn seed_state(mac: &[u8; 6]) -> u32 {
    let m = mac.map(u32::from);
    m[4] * m[5] + m[2] * m[3] + m[0] * m[1] + 0xD305
}

/// Counts global-LCG steps from the boot seed: the game's own clock, which advances 2 to 6
/// steps a frame (docs/re/rng.md, per-frame steps), so two emulators can be compared by it
/// where their frame numbers drift apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LcgClock {
    pub state: u32,
    /// Steps from the seed.
    pub index: u64,
}

impl LcgClock {
    pub fn new(seed: u32) -> Self {
        LcgClock {
            state: seed,
            index: 0,
        }
    }

    /// Steps forward until the state is `value`; `None` (unchanged) if it is not within
    /// `max` steps.
    pub fn advance_to(&mut self, value: u32, max: u64) -> Option<u64> {
        let (mut state, mut index) = (self.state, self.index);
        while state != value {
            if index - self.index >= max {
                return None;
            }
            state = state.wrapping_mul(LCG_MUL).wrapping_add(1);
            index += 1;
        }
        (self.state, self.index) = (state, index);
        Some(index)
    }
}

/// py-desmume's key numbers (`desmume.controls.Keys`); [`keymask`] turns one into a mask bit.
pub mod keys {
    pub const A: u32 = 1;
    pub const B: u32 = 2;
    pub const SELECT: u32 = 3;
    pub const START: u32 = 4;
    pub const RIGHT: u32 = 5;
    pub const LEFT: u32 = 6;
    pub const UP: u32 = 7;
    pub const DOWN: u32 = 8;
    pub const R: u32 = 9;
    pub const L: u32 = 10;
    pub const X: u32 = 11;
    pub const Y: u32 = 12;
}

/// The keypad mask bit of a key, in py-desmume's order (what [`Emu::keypad_update`] takes).
pub const fn keymask(key: u32) -> u32 {
    1 << (key - 1)
}

/// A key by its input-file name (`A`, `START`, ...; any case).
pub fn key_by_name(name: &str) -> Option<u32> {
    use keys::*;
    Some(match name.to_ascii_uppercase().as_str() {
        "A" => A,
        "B" => B,
        "SELECT" => SELECT,
        "START" => START,
        "RIGHT" => RIGHT,
        "LEFT" => LEFT,
        "UP" => UP,
        "DOWN" => DOWN,
        "R" => R,
        "L" => L,
        "X" => X,
        "Y" => Y,
        _ => return None,
    })
}

/// Reads an input file: frame -> keypad mask that takes effect on that frame.
///
/// One `FRAME KEY KEY ...` line per change, keys held until the next line, `-` releases all
/// keys, `#` starts a comment.
pub fn parse_inputs(path: impl AsRef<Path>) -> io::Result<BTreeMap<u32, u32>> {
    let path = path.as_ref();
    parse_inputs_str(&std::fs::read_to_string(path)?)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

/// [`parse_inputs`] on the file's text.
pub fn parse_inputs_str(text: &str) -> io::Result<BTreeMap<u32, u32>> {
    let bad = |msg: String| io::Error::new(io::ErrorKind::InvalidData, msg);
    let mut changes = BTreeMap::new();
    for line in text.lines() {
        let mut words = line.split('#').next().unwrap_or("").split_whitespace();
        let Some(frame) = words.next() else { continue };
        let frame = frame
            .parse()
            .map_err(|_| bad(format!("bad frame number {frame:?}")))?;
        let mut mask = 0;
        for name in words.filter(|&w| w != "-") {
            mask |= keymask(key_by_name(name).ok_or_else(|| bad(format!("unknown key {name:?}")))?);
        }
        changes.insert(frame, mask);
    }
    Ok(changes)
}

/// One dust session driven with blocking calls. Hook handlers run while the emulator is
/// stopped mid-frame, as py-desmume's callbacks do.
pub struct Emu {
    // Dropped before the runtime: a launched dust-headless is killed with the session.
    session: Session,
    errors: Arc<Mutex<Vec<Error>>>,
    /// Removed on drop: a handler holds a [`Ram`], so a session clone, which would keep the
    /// server process alive.
    hooks: Mutex<Vec<HookId>>,
    rt: Runtime,
}

impl Drop for Emu {
    fn drop(&mut self) {
        let hooks = std::mem::take(&mut *self.hooks.lock().unwrap_or_else(PoisonError::into_inner));
        for hook in hooks {
            // The server goes away with the session anyway; nothing to do on failure.
            let _ = self.rt.block_on(self.session.remove_hook(hook));
        }
    }
}

impl Emu {
    /// Starts `dust-headless` (`opts.headless_bin`, else `$DUST_HEADLESS`, else `PATH`) with
    /// `rom`. The server stops when the `Emu` drops.
    pub fn launch(rom: impl AsRef<Path>, opts: &LaunchOptions) -> Result<Self> {
        let rt = Runtime::new()?;
        let session = rt.block_on(dust_client::launch(rom, opts))?;
        Ok(Emu {
            session,
            errors: Arc::default(),
            hooks: Mutex::default(),
            rt,
        })
    }

    /// The `dust-client` session, for calls this crate does not wrap; run them with
    /// [`Emu::block_on`].
    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.rt.block_on(future)
    }

    /// The main-RAM reader (`retail_trace.Ram`).
    pub fn ram(&self) -> Ram {
        Ram {
            session: self.session.clone(),
            handle: self.rt.handle().clone(),
        }
    }

    /// Runs one frame. Fails with the first error a hook handler returned during it.
    pub fn cycle(&self) -> Result<()> {
        self.block_on(self.session.cycle(1))?;
        let mut errors = self.session.take_handler_errors();
        errors.append(&mut self.errors.lock().unwrap_or_else(PoisonError::into_inner));
        errors.into_iter().next().map_or(Ok(()), Err)
    }

    /// Replaces the held keys with `mask` (see [`keymask`]).
    pub fn keypad_update(&self, mask: u32) -> Result<()> {
        self.block_on(self.session.keypad(mask))
    }

    /// Calls `handler` each time the ARM9 is about to execute `addr`. An error it returns
    /// fails the [`Emu::cycle`] it happened in.
    pub fn register_exec<F>(&self, addr: u32, handler: F) -> Result<HookId>
    where
        F: FnMut(&Ram, &Hit) -> Result<()> + Send + 'static,
    {
        let handler = Arc::new(Mutex::new(handler));
        let ram = self.ram();
        let errors = Arc::clone(&self.errors);
        let on_hit = move |_: Session, hit: Hit| {
            let (handler, ram, errors) = (Arc::clone(&handler), ram.clone(), Arc::clone(&errors));
            async move {
                // The handler makes blocking reads; let this runtime worker block for it.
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
        let id = self.block_on(self.session.on_exec(Cpu::Arm9, addr, &[], on_hit))?;
        self.hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(id);
        Ok(id)
    }

    /// Writes a dust state file (with the cartridge save). Paths are read by the server.
    pub fn save_state(&self, path: impl AsRef<Path>) -> Result<()> {
        self.block_on(self.session.save_state(path, true))
    }

    /// Loads a state from [`Emu::save_state`]. DeSmuME `.dst` files do not load. Register
    /// exec hooks on overlay code after this: one registered before did not fire in dust
    /// (seen on overlay 0, `0x02142344`, #661).
    pub fn load_state(&self, path: impl AsRef<Path>) -> Result<()> {
        self.block_on(self.session.load_state(path)).map(drop)
    }

    /// An in-memory state (with the cartridge save), for rewinds.
    pub fn save_state_bytes(&self) -> Result<StateBytes> {
        self.block_on(self.session.save_state_bytes(true))
    }

    pub fn load_state_bytes(&self, state: &StateBytes) -> Result<()> {
        self.block_on(self.session.load_state_bytes(state))
            .map(drop)
    }
}

/// Main RAM as the ARM9 sees it (`retail_trace.Ram`, plus a word write). Usable from hook
/// handlers.
#[derive(Clone)]
pub struct Ram {
    session: Session,
    handle: Handle,
}

impl Ram {
    pub fn bytes(&self, addr: u32, n: u32) -> Result<Vec<u8>> {
        self.handle.block_on(self.session.read(Cpu::Arm9, addr, n))
    }

    pub fn u8(&self, addr: u32) -> Result<u8> {
        self.handle.block_on(self.session.read_u8(Cpu::Arm9, addr))
    }

    pub fn u16(&self, addr: u32) -> Result<u16> {
        self.handle.block_on(self.session.read_u16(Cpu::Arm9, addr))
    }

    pub fn s16(&self, addr: u32) -> Result<i16> {
        self.u16(addr).map(|v| v as i16)
    }

    pub fn u32(&self, addr: u32) -> Result<u32> {
        self.handle.block_on(self.session.read_u32(Cpu::Arm9, addr))
    }

    pub fn write_u32(&self, addr: u32, value: u32) -> Result<()> {
        self.handle
            .block_on(self.session.write_u32(Cpu::Arm9, addr, value))
    }
}

fn block_u8(block: &[u8], info_off: u32) -> u8 {
    block
        .get((info_off - INFO_V3_BASE) as usize)
        .copied()
        .unwrap_or(0)
}

fn block_u16(block: &[u8], info_off: u32) -> u16 {
    let i = (info_off - INFO_V3_BASE) as usize;
    block
        .get(i..i + 2)
        .and_then(|s| s.try_into().ok())
        .map_or(0, u16::from_le_bytes)
}

fn block_s16(block: &[u8], info_off: u32) -> i16 {
    block_u16(block, info_off) as i16
}

fn block_s32(block: &[u8], info_off: u32) -> i32 {
    let i = (info_off - INFO_V3_BASE) as usize;
    block
        .get(i..i + 4)
        .and_then(|s| s.try_into().ok())
        .map_or(0, i32::from_le_bytes)
}

fn block_arr5(block: &[u8], info_off: u32) -> [u8; 5] {
    let i = (info_off - INFO_V3_BASE) as usize;
    block
        .get(i..i + 5)
        .and_then(|s| s.try_into().ok())
        .unwrap_or([0; 5])
}

/// An entity's row fields, or `None` when `ptr` is 0 or the entity is not valid (type 0).
pub fn entity(ram: &Ram, ptr: u32) -> Result<Option<Value>> {
    if ptr == 0 || ram.u32(ptr)? == 0 {
        return Ok(None); // EntityIsValid: type != 0
    }
    let info = ram.u32(ptr + ENTITY_INFO)?;
    let block = ram.bytes(info + INFO_V3_BASE, INFO_V3_LEN)?;
    let moves: Vec<Value> = (0..4)
        .map(|i| {
            let base = 0xF4 + i * 6;
            json!({
                "flags": block_u8(&block, base),
                "flags2": block_u8(&block, base + 1),
                "id": block_u16(&block, base + 2),
                "pp": block_u8(&block, base + 4),
                "ginseng": block_u8(&block, base + 5),
            })
        })
        .collect();
    let statuses = json!({
        "sleep": block_u8(&block, 0x99),
        "sleepTurns": block_u8(&block, 0x9A),
        "burn": block_u8(&block, 0x9B),
        "burnTurns": block_u8(&block, 0x9C),
        "burnDamageCountdown": block_u8(&block, 0x9D),
        "badPoisonDamageIndex": block_u8(&block, 0x9E),
        "frozen": block_u8(&block, 0xA0),
        "frozenTurns": block_u8(&block, 0xA8),
        "cringe": block_u8(&block, 0xAC),
        "cringeTurns": block_u8(&block, 0xAD),
        "bide": block_u8(&block, 0xAE),
        "bideTurns": block_u8(&block, 0xAF),
        "reflect": block_u8(&block, 0xB1),
        "reflectTurns": block_u8(&block, 0xB2),
        "curse": block_u8(&block, 0xB3),
        "curseTurns": block_u8(&block, 0xB6),
        "leechSeed": block_u8(&block, 0xB8),
        "leechSeedTurns": block_u8(&block, 0xC1),
        "sureShot": block_u8(&block, 0xC4),
        "sureShotTurns": block_u8(&block, 0xC5),
        "invisible": block_u8(&block, 0xC7),
        "invisibleTurns": block_u8(&block, 0xC8),
        "blinker": block_u8(&block, 0xC9),
        "blinkerTurns": block_u8(&block, 0xCA),
        "muzzled": block_u8(&block, 0xCB),
        "muzzledTurns": block_u8(&block, 0xCC),
        "terrifiedTurns": block_u8(&block, 0xD7),
        "speedUpCounters": block_arr5(&block, 0xE4),
        "speedDownCounters": block_arr5(&block, 0xE9),
    });
    let belly = json!({
        "whole": block_s16(&block, 0x10E),
        "frac": block_s16(&block, 0x110),
        "maxWhole": block_s16(&block, 0x112),
        "maxFrac": block_s16(&block, 0x114),
        "empty": block_u8(&block, 0x118) != 0,
    });
    Ok(Some(json!({
        "type": ram.u32(ptr)?,
        "x": ram.s16(ptr + 0x4)?, "y": ram.s16(ptr + 0x6)?,
        "species": ram.s16(info + 0x2)?, "level": ram.u8(info + 0x9)?,
        "hp": ram.s16(info + 0xE)?, "maxHp": ram.s16(info + 0x10)?,
        "speedStage": block_s32(&block, 0xE0),
        "belly": belly,
        "statuses": statuses,
        "moves": moves,
    })))
}

/// Active traps on the floor (`gDungeon+0x114B4`, 64 slots, `type == 2`).
pub fn traps_snapshot(ram: &Ram, dungeon: u32) -> Result<Vec<Value>> {
    let mut traps = Vec::new();
    for i in 0..TRAP_SLOTS {
        let ptr = ram.u32(dungeon + TRAPS + 4 * i as u32)?;
        if ptr != 0 && ram.u32(ptr)? == ENTITY_TYPE_TRAP {
            let info = ram.u32(ptr + ENTITY_INFO)?;
            let pair = ram.bytes(info, 2)?;
            traps.push(json!({
                "x": ram.s16(ptr + 0x4)?,
                "y": ram.s16(ptr + 0x6)?,
                "id": pair.first().copied().unwrap_or(0),
                "flags": pair.get(1).copied().unwrap_or(0),
                "visible": ram.u8(ptr + ENTITY_VISIBLE)? != 0,
            }));
        }
    }
    Ok(traps)
}

/// Stairs position (`gDungeon+0xC0BC`/`+0xC0BE`), or `None` when unset (`-1`).
pub fn stairs_snapshot(ram: &Ram, dungeon: u32) -> Result<Option<Value>> {
    let x = ram.s16(dungeon + STAIRS_SPAWN)?;
    let y = ram.s16(dungeon + STAIRS_SPAWN + 2)?;
    Ok((x >= 0 && y >= 0).then(|| json!({ "x": x, "y": y })))
}

fn item_json(bytes: &[u8]) -> Option<Value> {
    (bytes[0] & 1 != 0).then(|| json!({ "flags": bytes[0], "qty": bytes[1], "id": bytes[2] }))
}

/// The `items` group of a trace row (`docs/golden-traces.md`, `docs/re/items.md` P1/P7).
pub fn items_snapshot(ram: &Ram, dungeon: u32) -> Result<Value> {
    let inv = ram.u32(INV_PTR)?;
    let (money, bag) = if inv != 0 {
        let money = ram.u32(inv + INV_MONEY)? as i32;
        let raw = ram.bytes(inv, (BAG_SLOTS * 3) as u32)?;
        let bag = raw.chunks_exact(3).map(item_json).collect::<Vec<_>>();
        (money, bag)
    } else {
        (0, vec![None; BAG_SLOTS])
    };

    let mut held = Vec::with_capacity(4);
    for i in 0..4 {
        let ptr = ram.u32(dungeon + TEAM + 4 * i)?;
        let slot = if ptr != 0 && ram.u32(ptr)? != 0 {
            let info = ram.u32(ptr + ENTITY_INFO)?;
            let raw = ram.bytes(info + INFO_HELD, 3)?;
            item_json(&raw)
        } else {
            None
        };
        held.push(slot);
    }

    let num_items = u16::try_from(ram.s16(dungeon + NUM_ITEMS)?).unwrap_or(0);
    let active = usize::from(num_items).min(FLOOR_ITEM_SLOTS);
    let mut floor = vec![None; FLOOR_ITEM_SLOTS];
    if active > 0 {
        let raw = ram.bytes(dungeon + FLOOR_ITEMS, (active * 3) as u32)?;
        for (i, slot_bytes) in raw.chunks_exact(3).enumerate() {
            let p = ram.u32(dungeon + ITEM_ENTS + 4 * i as u32)?;
            if p != 0 && ram.u32(p)? == ENTITY_TYPE_ITEM {
                floor[i] = Some(json!({
                    "x": ram.s16(p + 0x4)?,
                    "y": ram.s16(p + 0x6)?,
                    "item": {
                        "flags": slot_bytes[0],
                        "qty": slot_bytes[1],
                        "id": slot_bytes[2],
                    },
                }));
            }
        }
    }

    Ok(json!({
        "money": money,
        "bag": bag,
        "held": held,
        "floor": floor,
        "numItems": num_items,
    }))
}

/// The golden-trace row fields read at [`TRIGGER`] (without `tilesSha256`, `frame` and
/// `actions`, which the caller adds).
pub fn snapshot(ram: &Ram, dungeon: u32) -> Result<Value> {
    let mut team = Vec::new();
    for i in 0..4 {
        team.push(entity(ram, ram.u32(dungeon + TEAM + 4 * i)?)?);
    }
    let mut wild = Vec::new();
    for i in 0..16 {
        wild.extend(entity(ram, ram.u32(dungeon + WILD + 4 * i)?)?);
    }
    let mut row = json!({
        "fractionalTurn": ram.s16(dungeon + 0x650)?,
        "runSeed": ram.u32(dungeon + 0x66C)?,
        "floorSeed": ram.u32(dungeon + 0x670)?,
        "sPRNGState": ram.u32(S_PRNG)?,
        "dungeonRng": ram.u32(G_DUNGEON_RNG)?,
        "dungeonPreseed": ram.u32(G_DUNGEON_PRESEED)?,
        "team": team,
        "wild": wild,
        "items": items_snapshot(ram, dungeon)?,
        "traps": traps_snapshot(ram, dungeon)?,
    });
    if let Some(stairs) = stairs_snapshot(ram, dungeon)? {
        row["stairs"] = stairs;
    }
    Ok(row)
}

/// `pydesmume_dump.py`: plays `frames` frames with `inputs` and appends `len` bytes at `addr`
/// to `out` each time the ARM9 reaches `trigger`, or at the end of every frame without one.
/// Returns the number of dumps.
pub fn dump<W: Write + Send + 'static>(
    emu: &Emu,
    out: W,
    frames: u32,
    addr: u32,
    len: u32,
    trigger: Option<u32>,
    inputs: &BTreeMap<u32, u32>,
) -> Result<u64> {
    let out = Arc::new(Mutex::new((out, 0u64)));
    let write = move |ram: &Ram, out: &Mutex<(W, u64)>| -> Result<()> {
        let data = ram.bytes(addr, len)?;
        let mut out = out.lock().unwrap_or_else(PoisonError::into_inner);
        out.0.write_all(&data)?;
        out.1 += 1;
        Ok(())
    };
    if let Some(trigger) = trigger {
        let out = Arc::clone(&out);
        emu.register_exec(trigger, move |ram, _| write(ram, &out))?;
    }
    let ram = emu.ram();
    for frame in 0..frames {
        if let Some(&mask) = inputs.get(&frame) {
            emu.keypad_update(mask)?;
        }
        emu.cycle()?;
        if trigger.is_none() {
            write(&ram, &out)?;
        }
    }
    let mut out = out.lock().unwrap_or_else(PoisonError::into_inner);
    out.0.flush()?;
    Ok(out.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keymask_matches_py_desmume() {
        // py-desmume: keymask(k) = 1 << (k - 1), KEY_A = 1 ... KEY_Y = 12.
        assert_eq!(keymask(keys::A), 0x001);
        assert_eq!(keymask(keys::START), 0x008);
        assert_eq!(keymask(keys::DOWN), 0x080);
        assert_eq!(keymask(keys::Y), 0x800);
    }

    #[test]
    fn parse_inputs_reads_changes() {
        let text = "# header\n0 A\n4 -\n\n30 up a  # comment\n40 SELECT START\n";
        let parsed = parse_inputs_str(text).unwrap();
        let expected = BTreeMap::from([
            (0, keymask(keys::A)),
            (4, 0),
            (30, keymask(keys::UP) | keymask(keys::A)),
            (40, keymask(keys::SELECT) | keymask(keys::START)),
        ]);
        assert_eq!(parsed, expected);
    }

    #[test]
    fn lcg_clock_counts_steps() {
        // DeSmuME's firmware MAC 00:09:BF:12:34:56 gives 0xF1EB (docs/re/rng.md).
        let seed = seed_state(&[0x00, 0x09, 0xBF, 0x12, 0x34, 0x56]);
        assert_eq!(seed, 0xF1EB);
        let mut clock = LcgClock::new(seed);
        let third = (0..3).fold(seed, |s, _| s.wrapping_mul(LCG_MUL).wrapping_add(1));
        assert_eq!(clock.advance_to(third, 10), Some(3));
        assert_eq!(clock.advance_to(seed, 10), None);
        assert_eq!(clock.index, 3);
    }

    #[test]
    fn parse_inputs_rejects_bad_lines() {
        assert!(parse_inputs_str("10 Z\n").is_err());
        assert!(parse_inputs_str("x A\n").is_err());
    }
}
