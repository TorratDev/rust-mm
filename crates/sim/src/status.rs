//! The nine statuses of the first dungeon (`docs/re/status.md`, "First dungeon statuses (#359)"
//! and "Per-turn order"): paralysis, burn, sleep, flinch, whiffer, Focus Energy, enraged, Leech
//! Seed and a lowered speed. The fields live on [`EntityInfo`], so a snapshot keeps them.
//!
//! A setter follows its game routine: the checks that refuse come first, and the duration roll
//! (`CalculateStatusTurns`, `0219CF28`) is drawn where the routine draws it. Integer math only.

use serde::{Deserialize, Serialize};

use crate::items::Item;
use crate::rng::DungeonRng;
use crate::state::{EntityInfo, MoveSlot};

/// The turns value that never counts down (`DecrementStatusTurns`, `0219BF1C`).
pub const NO_END: u8 = 0x7F;

/// `+0x99` sleep class: sleep.
pub const SLEEP: u8 = 1;
/// `+0x9B` burn class: burn, poison, badly poisoned, and paralysis.
pub const BURN: u8 = 1;
/// See [`BURN`].
pub const POISON: u8 = 2;
/// See [`BURN`].
pub const BADLY_POISONED: u8 = 3;
/// See [`BURN`].
pub const PARALYSIS: u8 = 4;
/// `+0xA0` frozen class: frozen and petrified.
pub const FROZEN: u8 = 1;
/// See [`FROZEN`].
pub const PETRIFIED: u8 = 6;
/// `+0xAC` cringe class: flinch.
pub const FLINCH: u8 = 1;
/// `+0xAC` cringe class: confused (`ChooseAIMove` rolls 70% to skip the move choice).
pub const CONFUSED: u8 = 2;
/// `+0xB1` reflect class: Safeguard.
pub const SAFEGUARD: u8 = 2;
/// `+0xB3` curse class: cursed and decoy.
pub const CURSED: u8 = 1;
/// See [`CURSED`].
pub const DECOY: u8 = 2;
/// `+0xC4` sure-shot class: the target's attacks always miss.
pub const WHIFFER: u8 = 2;
/// `+0xC4` sure-shot class: Focus Energy.
pub const FOCUS_ENERGY: u8 = 4;
/// `+0xC7` invisible class: invisible and mobile.
pub const INVISIBLE: u8 = 1;
/// See [`INVISIBLE`].
pub const MOBILE: u8 = 3;
/// `+0xC9` blinker class: blinker, cross-eyed, and eyedrops.
pub const BLINKER: u8 = 1;
/// See [`BLINKER`].
pub const CROSS_EYED: u8 = 2;
/// See [`BLINKER`].
pub const EYEDROPS: u8 = 3;
/// `+0xCB` muzzled class: muzzled.
pub const MUZZLED: u8 = 1;
/// `+0xD7` terrified class: terrified (runs away).
pub const TERRIFIED: u8 = 1;
/// `+0xAE` bide class: enraged (Rage).
pub const ENRAGED: u8 = 0xC;
/// `+0xB8` leech seed class: Leech Seed.
pub const LEECH_SEED: u8 = 1;

/// IQ skill bit numbers used by status checks (`021805B0`).
pub const IQ_NON_SLEEPER: u8 = 0x11;
pub const IQ_SELF_CURER: u8 = 0x12;

/// The `(min, max)` pairs each setter passes to `CalculateStatusTurns` (overlay 1 words,
/// `docs/re/status.md`, "Setters, durations and effects"). The roll is `DungeonRandRange`, which
/// draws nothing when the two are equal.
const PARALYSIS_TURNS: (i32, i32) = (1, 2);
const BURN_TURNS: (i32, i32) = (127, 127);
const SLEEP_TURNS: (i32, i32) = (3, 7);
const FLINCH_TURNS: (i32, i32) = (1, 1);
const WHIFFER_TURNS: (i32, i32) = (1, 6);
const FOCUS_ENERGY_TURNS: (i32, i32) = (2, 4);
const RAGE_TURNS: (i32, i32) = (4, 10);
const LEECH_SEED_TURNS: (i32, i32) = (10, 12);
const SPEED_DOWN_TURNS: (i32, i32) = (6, 8);
const SPEED_UP_TURNS: (i32, i32) = (5, 8);

/// Burn's damage: 5 (`021AA1BC`) every 20 end-of-turns (`021AA224`).
const BURN_DAMAGE: i16 = 5;
const BURN_PERIOD: u8 = 20;
/// Poison's damage: 4 every 10 end-of-turns; Badly Poisoned: 6 every 2 end-of-turns.
const POISON_DAMAGE: i16 = 4;
const POISON_PERIOD: u8 = 10;
const BADLY_POISONED_DAMAGE: i16 = 6;
const BADLY_POISONED_PERIOD: u8 = 2;
/// Status duration bounds for newly added setters.
const POISON_TURNS: (i32, i32) = (127, 127);
const FROZEN_TURNS: (i32, i32) = (4, 6);
const PETRIFIED_TURNS: (i32, i32) = (10, 12);
const SAFEGUARD_TURNS: (i32, i32) = (10, 12);
const CONFUSED_TURNS: (i32, i32) = (8, 12);
const INVISIBLE_TURNS: (i32, i32) = (15, 25);
const BLINKER_TURNS: (i32, i32) = (15, 25);
const MUZZLED_TURNS: (i32, i32) = (10, 10);
const TERRIFIED_TURNS: (i32, i32) = (8, 12);

/// The abilities the setters test (`docs/re/status.md`), by id.
const LIMBER: u8 = 0x16;
const WATER_VEIL: u8 = 0x42;
const INSOMNIA: u8 = 0x36;
const VITAL_SPIRIT: u8 = 0x49;
const EARLY_BIRD: u8 = 0x2F;
const FLINCH_BLOCK: u8 = 0x1F;
const TURNS_CAP: u8 = 0x14;
/// Ability `:` (0x3A) on the seeded victim: the drain hurts the seeder instead [hypothesis:
/// Liquid Ooze; the name was not read].
const LEECH_REVERSE: u8 = 0x3A;
/// The s16 at `0x021AA208`: the drain countdown reload (runtime read: 2).
const LEECH_RELOAD: u8 = 2;
/// The s16 at `0x021AA250`: HP drained and healed (runtime read: 10).
const LEECH_DAMAGE: i16 = 10;
/// Fire (`MonsterIsType(e, 2)`) and Grass (`MonsterIsType(e, 4)`) type ids.
const FIRE: u8 = 2;
const GRASS: u8 = 4;

/// The speed stage a wild monster has before its counters: the wild loop gates every wild
/// monster at stage 1 (see [`crate::ai`]).
// shortcut: the wild species' movement speed is not kept, so the base is the loop's stage 1.
pub(crate) const WILD_BASE_STAGE: i32 = 1;

/// The status bytes of one monster (`docs/re/structs.md`, "Entity info"). The speed counters are
/// [`EntityInfo::speed_up`] and [`EntityInfo::speed_down`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// `+0x99`: sleep class, 0 or [`SLEEP`].
    pub sleep: u8,
    /// `+0x9A`: sleep turns left.
    pub sleep_turns: u8,
    /// `+0x9B`: burn class, 0, [`BURN`] or [`PARALYSIS`].
    pub burn_class: u8,
    /// `+0x9C`: burn class turns left.
    pub burn_turns: u8,
    /// `+0x9D`: end-of-turns until the burn's next damage.
    pub burn_countdown: u8,
    /// `+0xA0`: frozen class (0 none, 6 petrified; 1, 2, 3, 4, 5, 7 block ally-swap).
    #[serde(default)]
    pub frozen: u8,
    /// `+0xA1`: frozen class turns left.
    #[serde(default)]
    pub frozen_turns: u8,
    /// `+0xAC`: cringe class, 0 or [`FLINCH`].
    pub cringe: u8,
    /// `+0xAD`: cringe turns left.
    pub cringe_turns: u8,
    /// `+0xAE`: bide class, 0 or [`ENRAGED`].
    pub enraged: u8,
    /// `+0xAF`: enraged turns left.
    pub enraged_turns: u8,
    /// `+0xB1`: reflect class (0 none, 2 Safeguard).
    #[serde(default)]
    pub reflect: u8,
    /// `+0xB2`: reflect class turns left.
    #[serde(default)]
    pub reflect_turns: u8,
    /// `+0xB3`: curse class (0 none, 1 cursed, 2 decoy).
    #[serde(default)]
    pub curse: u8,
    /// `+0xB4`: curse class turns left.
    #[serde(default)]
    pub curse_turns: u8,
    /// `+0xB8`: leech seed class, 0 or [`LEECH_SEED`].
    pub leech_seed: u8,
    /// `+0xBC`: the seeder's `info+0x8C` id.
    pub seeder_id: u16,
    /// `+0xC0`: the seeder's slot in the 0x14-entity table (`0xFF` for none).
    pub seeder_slot: u8,
    /// `+0xC1`: leech seed turns left.
    pub leech_turns: u8,
    /// `+0xC2`: end-of-turns until the next drain; the setter writes 0.
    pub leech_countdown: u8,
    /// `+0xC4`: sure-shot class, 0, [`WHIFFER`] or [`FOCUS_ENERGY`].
    pub sure_shot: u8,
    /// `+0xC5`: sure-shot turns left.
    pub sure_shot_turns: u8,
    /// `+0xC7`: invisible/mobile class (0 none, 1 invisible, 3 mobile).
    #[serde(default)]
    pub invisible: u8,
    /// `+0xC8`: invisible class turns left.
    #[serde(default)]
    pub invisible_turns: u8,
    /// `+0xC9`: blinker class (0 none, 1 blinker, 2 cross-eyed, 3 eyedrops).
    #[serde(default)]
    pub blinker: u8,
    /// `+0xCA`: blinker class turns left.
    #[serde(default)]
    pub blinker_turns: u8,
    /// `+0xCB`: muzzled flag (0 or 1).
    #[serde(default)]
    pub muzzled: u8,
    /// `+0xCC`: muzzled turns left.
    #[serde(default)]
    pub muzzled_turns: u8,
    /// `+0xD7`: terrified flag (0 or 1).
    #[serde(default)]
    pub terrified: u8,
    /// `+0xD8`: terrified turns left.
    #[serde(default)]
    pub terrified_turns: u8,
}

/// One of the statuses, as a setter call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Inflict {
    Paralysis,
    Burn,
    Poison,
    BadlyPoison,
    Sleep,
    Freeze,
    Petrify,
    Flinch,
    Confuse,
    Safeguard,
    Whiffer,
    FocusEnergy,
    Enraged,
    LeechSeed,
    SpeedDown,
    SpeedUp,
    #[allow(dead_code)] // #692 will wire remaining item setters
    Blinker,
    #[allow(dead_code)] // #692 will wire remaining item setters
    CrossEyed,
    #[allow(dead_code)] // #692 will wire remaining item setters
    Eyedrops,
    Invisible,
    Mobile,
    Muzzle,
    Terrify,
    Expose,
}

impl Inflict {
    /// Whether the move's range is the user (status lands on the user).
    pub(crate) const fn on_user(self) -> bool {
        matches!(
            self,
            Self::FocusEnergy
                | Self::Enraged
                | Self::Safeguard
                | Self::Eyedrops
                | Self::Invisible
                | Self::Mobile
                | Self::SpeedUp
        )
    }
}

/// `CalculateStatusTurns` (`0219CF28`): one `DungeonRandRange` on `pair`, then, with `flag`,
/// halving for `IQ_SELF_CURER` (`0x12`), a cap of 5 above 4 for ability `0x14`, and at least 1.
pub(crate) fn status_turns(
    rng: &mut DungeonRng,
    target: &EntityInfo,
    pair: (i32, i32),
    flag: bool,
) -> u8 {
    let mut roll = rng.range(pair.0, pair.1);
    if flag && roll != i32::from(NO_END) {
        if target.has_iq_skill(IQ_SELF_CURER) {
            roll = (roll / 2).max(1);
        }
        if target.has_ability(TURNS_CAP) && roll > 4 {
            roll = 5;
        }
    }
    u8::try_from(roll.max(1)).unwrap_or(NO_END)
}

/// Runs the setter of `kind` on `target`. `same` is whether the user is the target; `base_stage`
/// is the speed stage before the counters (the leader's species speed, or [`WILD_BASE_STAGE`]).
// shortcut: Synchronize (`0x19`) after a paralysis or burn is not modelled.
pub(crate) fn inflict(
    kind: Inflict,
    rng: &mut DungeonRng,
    target: &mut EntityInfo,
    same: bool,
    base_stage: i32,
    held: Item,
) {
    match kind {
        Inflict::Paralysis => paralyse(rng, target),
        Inflict::Burn => burn(rng, target),
        Inflict::Poison => poison(rng, target),
        Inflict::BadlyPoison => badly_poison(rng, target),
        Inflict::Sleep => sleep(rng, target, held),
        Inflict::Freeze => freeze(rng, target),
        Inflict::Petrify => petrify(rng, target),
        Inflict::Flinch => flinch(rng, target),
        Inflict::Confuse => confuse(rng, target),
        Inflict::Safeguard => safeguard(rng, target),
        Inflict::Whiffer => whiffer(rng, target),
        Inflict::FocusEnergy => focus_energy(rng, target),
        Inflict::Enraged => enrage(rng, target),
        Inflict::LeechSeed => leech_seed(rng, target, same),
        Inflict::SpeedDown => lower_speed(rng, target, base_stage),
        Inflict::SpeedUp => raise_speed(rng, target),
        Inflict::Blinker => set_blinker(rng, target, BLINKER),
        Inflict::CrossEyed => set_blinker(rng, target, CROSS_EYED),
        Inflict::Eyedrops => set_blinker(rng, target, EYEDROPS),
        Inflict::Invisible => set_invisible(rng, target, INVISIBLE),
        Inflict::Mobile => set_invisible(rng, target, MOBILE),
        Inflict::Muzzle => muzzle(rng, target),
        Inflict::Terrify => terrify(rng, target),
        Inflict::Expose => expose(target),
    }
}

/// `021885A0`: Safeguard and Limber block; an already paralysed target keeps its turns; the draw
/// comes after both. Resets the burn countdown, which shares the class.
pub(crate) fn paralyse(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.reflect == SAFEGUARD || t.has_ability(LIMBER) || t.status.burn_class == PARALYSIS {
        return;
    }
    t.status.burn_class = PARALYSIS;
    t.status.burn_turns = status_turns(rng, t, PARALYSIS_TURNS, true).saturating_add(1);
    t.status.burn_countdown = 0;
}

/// `0218A710`: Safeguard, Water Veil, a Fire type and an already burned target stop it; the roll is
/// a constant pair, so no draw.
// shortcut: the water-tile block (a water tile with a non-lava dungeon) is not modelled: floors
// 1 to 3 of dungeon 0 have no such tile in the notes, and the sim keeps no per-monster tile test.
pub(crate) fn burn(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.reflect == SAFEGUARD
        || t.has_ability(WATER_VEIL)
        || t.types.contains(&FIRE)
        || t.status.burn_class == BURN
    {
        return;
    }
    t.status.burn_class = BURN;
    t.status.burn_turns = status_turns(rng, t, BURN_TURNS, true).saturating_add(1);
    t.status.burn_countdown = 0;
}

/// `0215E07C` then `0218B2D0` and `0218B420`: the roll is drawn first, even for a target that is
/// immune. Safeguard, Insomnia, Vital Spirit, `IQ_NON_SLEEPER`, and Insomniscope block; a sleeper
/// keeps its turns; Early Bird halves a finite roll to at least 1.
fn sleep(rng: &mut DungeonRng, t: &mut EntityInfo, held: Item) {
    sleep_with(rng, t, SLEEP_TURNS, held);
}

/// [`sleep`] with the duration range of the caller (the Sleep Seed's, `02146840`). `held` is the
/// target's held item: Insomniscope (`0x15`) refuses like Insomnia (`CannotSleep`, `HasHeldItem`).
pub(crate) fn sleep_with(rng: &mut DungeonRng, t: &mut EntityInfo, pair: (i32, i32), held: Item) {
    let mut turns = status_turns(rng, t, pair, true);
    if t.status.reflect == SAFEGUARD
        || t.has_ability(INSOMNIA)
        || t.has_ability(VITAL_SPIRIT)
        || t.has_iq_skill(IQ_NON_SLEEPER)
        || held.holds(crate::items::INSOMNISCOPE)
        || t.status.sleep == SLEEP
    {
        return;
    }
    if turns != NO_END && t.has_ability(EARLY_BIRD) {
        turns = (turns / 2).max(1);
    }
    t.status.sleep = SLEEP;
    t.status.sleep_turns = turns;
}

/// `0218FD80`: ends the burn-class status (`+0x9B`) when its class is one of `classes`; returns
/// whether it did (else the handler prints a "nothing" message).
pub(crate) fn cure_burn_class(t: &mut EntityInfo, classes: &[u8]) -> bool {
    if !classes.contains(&t.status.burn_class) {
        return false;
    }
    t.status.burn_class = 0;
    t.status.burn_turns = 0;
    t.status.burn_countdown = 0;
    true
}

/// `02190100`, the Heal Seed's cure-all: clears every modelled bad status.
pub(crate) fn cure_all(t: &mut EntityInfo) {
    t.status.sleep = 0;
    t.status.sleep_turns = 0;
    cure_burn_class(t, &[BURN, POISON, BADLY_POISONED, PARALYSIS]);
    t.status.frozen = 0;
    t.status.frozen_turns = 0;
    t.status.cringe = 0;
    t.status.cringe_turns = 0;
    if t.status.curse == CURSED {
        t.status.curse = 0;
        t.status.curse_turns = 0;
    }
    t.status.leech_seed = 0;
    t.status.leech_turns = 0;
    t.status.leech_countdown = 0;
    t.status.seeder_slot = 0xFF;
    if t.status.sure_shot == WHIFFER {
        t.status.sure_shot = 0;
        t.status.sure_shot_turns = 0;
    }
    if matches!(t.status.blinker, BLINKER | CROSS_EYED) {
        t.status.blinker = 0;
        t.status.blinker_turns = 0;
    }
    t.status.muzzled = 0;
    t.status.muzzled_turns = 0;
    t.status.terrified = 0;
    t.status.terrified_turns = 0;
}

/// `021887E0`: Safeguard and ability `0x1F` block; an already flinching target keeps its turns.
fn flinch(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.reflect == SAFEGUARD || t.has_ability(FLINCH_BLOCK) || t.status.cringe == FLINCH {
        return;
    }
    t.status.cringe = FLINCH;
    t.status.cringe_turns = status_turns(rng, t, FLINCH_TURNS, true).saturating_add(1);
}

/// Smokescreen (`0215D5BC`): the wrapper rolls first, then `0218D778` stores roll + 1 unless
/// Safeguard blocks or the target is already a whiffer.
fn whiffer(rng: &mut DungeonRng, t: &mut EntityInfo) {
    let turns = status_turns(rng, t, WHIFFER_TURNS, true);
    if t.status.reflect == SAFEGUARD || t.status.sure_shot == WHIFFER {
        return;
    }
    t.status.sure_shot = WHIFFER;
    t.status.sure_shot_turns = turns.saturating_add(1);
}

/// `0218D5F0`: the roll sits after the already-set check, with the flag 0.
fn focus_energy(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.sure_shot == FOCUS_ENERGY {
        return;
    }
    t.status.sure_shot = FOCUS_ENERGY;
    t.status.sure_shot_turns = status_turns(rng, t, FOCUS_ENERGY_TURNS, false).saturating_add(1);
}

/// `0218E428` with `0xC`: returns at once if already enraged; else sets the class and rolls
/// with the flag 0.
// shortcut: the move slot (`+0xB0`) and the flag `+0x11C` the game sets are not stored: no first
// dungeon reader of them is known.
fn enrage(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.enraged == ENRAGED {
        return;
    }
    t.status.enraged = ENRAGED;
    t.status.enraged_turns = status_turns(rng, t, RAGE_TURNS, false).saturating_add(1);
}

/// `0218DAE4`: refuses a user that is its own target, a Grass target and an existing seed; the
/// roll comes after all three.
// shortcut: the seeder's slot and id (`+0xC0`, `+0xBC`) are set by the caller with
// `set_seeder`; the setter resets the drain counter (`+0xC2`) to 0 and the slot (`+0xC0`) to 0xFF (`docs/re/status.md`). The game's flag for the roll is read as 1 (`docs/re/status.md`, "Duration roll").
fn leech_seed(rng: &mut DungeonRng, t: &mut EntityInfo, same: bool) {
    if same
        || t.status.reflect == SAFEGUARD
        || t.types.contains(&GRASS)
        || t.status.leech_seed == LEECH_SEED
    {
        return;
    }
    t.status.leech_seed = LEECH_SEED;
    t.status.leech_countdown = 0;
    t.status.seeder_slot = 0xFF;
    t.status.leech_turns = status_turns(rng, t, LEECH_SEED_TURNS, true).saturating_add(1);
}

/// Sets Poison (`+0x9B = 2`). Refused by Safeguard, Poison/Steel types, Immunity, or existing
/// `POISON`/`BADLY_POISONED`.
pub(crate) fn poison(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.reflect == SAFEGUARD
        || t.types.contains(&7)
        || t.types.contains(&17)
        || matches!(t.status.burn_class, POISON | BADLY_POISONED)
    {
        return;
    }
    t.status.burn_class = POISON;
    t.status.burn_turns = status_turns(rng, t, POISON_TURNS, true).saturating_add(1);
    t.status.burn_countdown = 0;
}

/// Sets Badly Poisoned (`+0x9B = 3`).
pub(crate) fn badly_poison(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.reflect == SAFEGUARD
        || t.types.contains(&7)
        || t.types.contains(&17)
        || t.status.burn_class == BADLY_POISONED
    {
        return;
    }
    t.status.burn_class = BADLY_POISONED;
    t.status.burn_turns = status_turns(rng, t, POISON_TURNS, true).saturating_add(1);
    t.status.burn_countdown = 0;
}

/// Sets Frozen (`+0xA0 = 1`), refused by Safeguard or Ice type.
pub(crate) fn freeze(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.reflect == SAFEGUARD || t.types.contains(&6) || t.status.frozen == FROZEN {
        return;
    }
    t.status.frozen = FROZEN;
    t.status.frozen_turns = status_turns(rng, t, FROZEN_TURNS, true).saturating_add(1);
}

/// Sets Petrified (`+0xA0 = 6`), refused by Safeguard.
pub(crate) fn petrify(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.reflect == SAFEGUARD || t.status.frozen == PETRIFIED {
        return;
    }
    t.status.frozen = PETRIFIED;
    t.status.frozen_turns = status_turns(rng, t, PETRIFIED_TURNS, true).saturating_add(1);
}

/// Sets Safeguard (`+0xB1 = 2`).
pub(crate) fn safeguard(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.reflect == SAFEGUARD {
        return;
    }
    t.status.reflect = SAFEGUARD;
    t.status.reflect_turns = status_turns(rng, t, SAFEGUARD_TURNS, false).saturating_add(1);
}

/// Sets Confused (`+0xAC = 2`), refused by Safeguard.
pub(crate) fn confuse(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.reflect == SAFEGUARD || t.status.cringe == CONFUSED {
        return;
    }
    t.status.cringe = CONFUSED;
    t.status.cringe_turns = status_turns(rng, t, CONFUSED_TURNS, true).saturating_add(1);
}

/// Sets Blinker/Cross-Eyed/Eyedrops (`+0xC9`). Bad classes (`BLINKER`/`CROSS_EYED`) respect Safeguard.
pub(crate) fn set_blinker(rng: &mut DungeonRng, t: &mut EntityInfo, kind: u8) {
    let bad = matches!(kind, BLINKER | CROSS_EYED);
    if (bad && t.status.reflect == SAFEGUARD) || t.status.blinker == kind {
        return;
    }
    t.status.blinker = kind;
    t.status.blinker_turns = status_turns(rng, t, BLINKER_TURNS, bad).saturating_add(1);
}

/// Sets Invisible/Mobile (`+0xC7`).
pub(crate) fn set_invisible(rng: &mut DungeonRng, t: &mut EntityInfo, kind: u8) {
    if t.status.invisible == kind {
        return;
    }
    t.status.invisible = kind;
    t.status.invisible_turns = status_turns(rng, t, INVISIBLE_TURNS, false).saturating_add(1);
}

/// Sets Muzzled (`+0xCB = 1`), refused by Safeguard.
pub(crate) fn muzzle(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.reflect == SAFEGUARD || t.status.muzzled == MUZZLED {
        return;
    }
    t.status.muzzled = MUZZLED;
    t.status.muzzled_turns = status_turns(rng, t, MUZZLED_TURNS, true).saturating_add(1);
}

/// Sets Terrified (`+0xD7 = 1`), refused by Safeguard.
pub(crate) fn terrify(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if t.status.reflect == SAFEGUARD || t.status.terrified == TERRIFIED {
        return;
    }
    t.status.terrified = TERRIFIED;
    t.status.terrified_turns = status_turns(rng, t, TERRIFIED_TURNS, true).saturating_add(1);
}

/// Adds one speed-up stage (`+0xE4..+0xE8`) using the first free counter.
pub(crate) fn raise_speed(rng: &mut DungeonRng, t: &mut EntityInfo) {
    if let Some(i) = t.speed_up.iter().position(|&c| c == 0) {
        let turns = status_turns(rng, t, SPEED_UP_TURNS, false);
        t.speed_up[i] = turns.saturating_add(1);
    }
}

/// `ExposeMoveAction` (`0218BD60`): marks Ghost exposed (`+0xD2`) and resets evasion stage to 10.
pub(crate) fn expose(t: &mut EntityInfo) {
    t.exposed = true;
    t.evasion_stage = 10;
}

/// `021882D0` with one stage: at speed stage 0 nothing changes and nothing is drawn; else the
/// first free down counter takes roll + 1 (no free one: no draw).
fn lower_speed(rng: &mut DungeonRng, t: &mut EntityInfo, base_stage: i32) {
    if speed_stage(t, base_stage) == 0 {
        return;
    }
    if let Some(i) = t.speed_down.iter().position(|&c| c == 0) {
        let turns = status_turns(rng, t, SPEED_DOWN_TURNS, true);
        t.speed_down[i] = turns.saturating_add(1);
    }
}

/// `CalcSpeedStage` (`02181E58`): `base_stage` plus one per speed-up counter, minus one per
/// speed-down counter and one for paralysis, clamped to 0 to 4.
// shortcut: the terms the sim has no state for are left out: snow on an ice type, Deoxys in
// Speed form, and a Kecleon that stole (see `Dungeon::calc_speed_stage`).
pub(crate) fn speed_stage(info: &EntityInfo, base_stage: i32) -> u8 {
    let count = |counters: &[u8; 5]| counters.iter().map(|&c| i32::from(c != 0)).sum::<i32>();
    let stage = base_stage + count(&info.speed_up)
        - count(&info.speed_down)
        - i32::from(info.status.burn_class == PARALYSIS);
    u8::try_from(stage.clamp(0, 4)).unwrap_or(4)
}

/// `DecrementStatusTurns` (`0219BF1C`): a nonzero value other than [`NO_END`] goes down by one.
/// Returns whether the value is 0 afterwards.
fn count_down(turns: &mut u8) -> bool {
    if *turns != 0 && *turns != NO_END {
        *turns -= 1;
    }
    *turns == 0
}

impl EntityInfo {
    /// Whether the monster does not act: `0217FD78` is true for a sleeper (`+0x99` of 1, 3 or 5).
    #[must_use]
    pub fn is_asleep(&self) -> bool {
        self.status.sleep != 0
    }

    /// The modelled part of `02181530(self, 0)`, the first gate of `ChooseAIMove` (`02192D24`):
    /// `+0x99` not 0, 2 or 4 (sleep), `+0xA0` frozen/petrified (`1..=4 | 6 | 7`), `+0xAC` of 1, 3 or 7
    /// (flinch), or `+0x9B == 4` (paralysis). Confusion (`+0xAC == 2`) is not in the list.
    #[must_use]
    pub(crate) fn skips_move_choice(&self) -> bool {
        let s = &self.status;
        !matches!(s.sleep, 0 | 2 | 4)
            || matches!(s.frozen, 1 | 2 | 3 | 4 | 6 | 7)
            || matches!(s.cringe, 1 | 3 | 7)
            || s.burn_class == PARALYSIS
    }

    /// Whether `+0xAC == 2` (confused).
    #[must_use]
    pub(crate) fn is_confused(&self) -> bool {
        self.status.cringe == CONFUSED
    }

    /// `02181904` (`HasNegativeStatus`, `docs/re/ai.md`): whether the monster has a negative status.
    #[must_use]
    pub(crate) fn has_negative_status(&self) -> bool {
        let s = &self.status;
        matches!(s.sleep, 1 | 3 | 4)
            || s.burn_class != 0
            || (s.frozen != 0 && s.frozen != 5)
            || s.cringe != 0
            || matches!(s.curse, CURSED | DECOY)
            || s.leech_seed != 0
            || s.sure_shot == WHIFFER
            || matches!(s.blinker, BLINKER | CROSS_EYED)
            || s.muzzled == MUZZLED
            || self.speed_down.iter().any(|&c| c != 0)
            || self
                .moves
                .iter()
                .any(|m| m.flags & MoveSlot::HOLDS_MOVE != 0 && m.flags2 & MoveSlot::SEALED != 0)
    }

    /// Whether `02172ADC` refuses the monster's attack: flinching (`+0xAC == 1`), frozen/petrified,
    /// or paralysed (`+0x9B == 4`).
    #[must_use]
    pub(crate) fn attack_refused(&self) -> bool {
        self.status.cringe == FLINCH
            || self.status.burn_class == PARALYSIS
            || matches!(self.status.frozen, FROZEN | PETRIFIED)
    }

    /// The countdowns of `TickStatusAndHealthRegen` (`02185C70`), in the chain's order. A class
    /// ends when its turns reach 0. It draws nothing.
    pub(crate) fn tick_status(&mut self) {
        let s = &mut self.status;
        if s.sleep != 0 && count_down(&mut s.sleep_turns) {
            s.sleep = 0;
        }
        if s.burn_class != 0 && count_down(&mut s.burn_turns) {
            s.burn_class = 0;
        }
        if s.frozen != 0 && count_down(&mut s.frozen_turns) {
            s.frozen = 0;
        }
        if s.cringe != 0 && count_down(&mut s.cringe_turns) {
            s.cringe = 0;
        }
        if s.reflect != 0 && count_down(&mut s.reflect_turns) {
            s.reflect = 0;
        }
        if s.curse != 0 && count_down(&mut s.curse_turns) {
            s.curse = 0;
        }
        if s.leech_seed != 0 && count_down(&mut s.leech_turns) {
            s.leech_seed = 0;
        }
        if s.sure_shot != 0 && count_down(&mut s.sure_shot_turns) {
            s.sure_shot = 0;
        }
        if s.invisible != 0 && count_down(&mut s.invisible_turns) {
            s.invisible = 0;
        }
        if s.blinker != 0 && count_down(&mut s.blinker_turns) {
            s.blinker = 0;
        }
        if s.muzzled != 0 && count_down(&mut s.muzzled_turns) {
            s.muzzled = 0;
        }
        if s.terrified != 0 && count_down(&mut s.terrified_turns) {
            s.terrified = 0;
        }
        for c in self.speed_down.iter_mut().chain(&mut self.speed_up) {
            count_down(c);
        }
    }

    /// Records who seeded this monster (`+0xC0`, `+0xBC`); call after a successful
    /// `Inflict::LeechSeed`, which has no user to read them from.
    #[allow(dead_code)] // shortcut: the caller in `ai.rs` is outside this issue's files
    pub(crate) fn set_seeder(&mut self, slot: u8, id: u16) {
        self.status.seeder_slot = slot;
        self.status.seeder_id = id;
    }

    /// The Leech Seed part of `DoEndOfTurnEffects` (`021861E8:460-513`). `seeder` is the entity
    /// at `+0xC0` with its `info+0x8C` id, or `None` when the slot is empty. A gone seeder or a
    /// changed id clears the status, but only on a drain turn. The countdown goes down when it is
    /// not 0; if it is then 0 it reloads, the seeder is checked, and the victim loses 10 HP while
    /// the seeder gains 10 (ability `:`: the seeder loses 10).
    // shortcut: the heal is a plain add capped at max HP (`0218DF38` not read), and the victim's
    // `+0xA0 != 1` gate (frozen class) is not modelled: the sim has no such state. Faints are not
    // handled, as with the burn.
    #[allow(dead_code)] // shortcut: as `set_seeder`, until `ai.rs` calls it
    pub(crate) fn leech_seed_drain(&mut self, seeder: Option<(u16, &mut EntityInfo)>) {
        if self.status.leech_seed != LEECH_SEED {
            return;
        }
        self.status.leech_countdown = self.status.leech_countdown.saturating_sub(1);
        if self.status.leech_countdown != 0 {
            return;
        }
        self.status.leech_countdown = LEECH_RELOAD;
        let Some((_, seeder)) = seeder.filter(|(id, _)| *id == self.status.seeder_id) else {
            self.status.leech_seed = 0;
            return;
        };
        if self.has_ability(LEECH_REVERSE) {
            seeder.hp = (seeder.hp - LEECH_DAMAGE).max(0);
        } else {
            self.hp = (self.hp - LEECH_DAMAGE).max(0);
            seeder.hp = (seeder.hp + LEECH_DAMAGE).min(seeder.max_hp);
        }
    }

    /// The status part of `DoEndOfTurnEffects` (`021861E8`), after the Shed Skin roll: burn/poison
    /// damage by period, then the enraged count.
    pub(crate) fn end_of_turn_status(&mut self) {
        let burn_tick = match self.status.burn_class {
            BURN => Some((BURN_PERIOD, BURN_DAMAGE)),
            POISON => Some((POISON_PERIOD, POISON_DAMAGE)),
            BADLY_POISONED => Some((BADLY_POISONED_PERIOD, BADLY_POISONED_DAMAGE)),
            _ => None,
        };
        if let Some((period, dmg)) = burn_tick {
            self.status.burn_countdown = self.status.burn_countdown.saturating_sub(1);
            if self.status.burn_countdown == 0 {
                self.status.burn_countdown = period;
                self.hp = (self.hp - dmg).max(0);
            }
        }
        if self.status.enraged == ENRAGED && count_down(&mut self.status.enraged_turns) {
            self.status.enraged = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::DungeonRng;
    use crate::state::MoveSlot;

    /// A level 10 monster with 100 HP and no status.
    fn info() -> EntityInfo {
        EntityInfo {
            species: 1,
            apparent_species: 1,
            not_team_member: true,
            is_team_leader: false,
            level: 10,
            iq: 0,
            hp: 100,
            max_hp: 100,
            attack: [11, 11],
            defence: [5, 5],
            offensive_stages: [10, 10],
            defensive_stages: [10, 10],
            accuracy_stage: 10,
            evasion_stage: 10,
            speed_up: [0; 5],
            speed_down: [0; 5],
            direction: 2,
            belly: 100_000,
            belly_empty: false,
            regen_acc: 0,
            regen_speed: 200,
            exp: 0,
            exp_gained: 0,
            types: [0, 0],
            abilities: [0, 0],
            moves: [MoveSlot::default(); 4],
            status: Status::default(),
            iq_skills: 0,
            bide_move_slot: 0,
            exposed: false,
        }
    }

    /// `(stored turns, draws)` of a setter, from a fresh rng: the draws are told by comparing the
    /// rng with one advanced by `n` values.
    fn run(kind: Inflict, info: &mut EntityInfo) -> (DungeonRng, DungeonRng) {
        let start = DungeonRng::from_state(0x1234_5678);
        let mut rng = start;
        inflict(kind, &mut rng, info, false, 1, Item::default());
        (start, rng)
    }

    fn drew(start: &DungeonRng, end: &DungeonRng, n: u32) -> bool {
        let mut r = *start;
        for _ in 0..n {
            r.int(1);
        }
        &r == end
    }

    #[test]
    fn paralysis_stores_2_turns_after_one_draw_and_ends_by_countdown() {
        let mut t = info();
        let (s, e) = run(Inflict::Paralysis, &mut t);
        assert!(drew(&s, &e, 1));
        assert_eq!((t.status.burn_class, t.status.burn_turns), (PARALYSIS, 2));
        t.tick_status();
        assert_eq!(t.status.burn_class, PARALYSIS);
        t.tick_status();
        assert_eq!(t.status.burn_class, 0);
    }

    #[test]
    fn paralysis_is_refused_by_limber_and_when_already_set_and_draws_nothing() {
        let mut t = info();
        t.abilities = [LIMBER, 0];
        let (s, e) = run(Inflict::Paralysis, &mut t);
        assert!(drew(&s, &e, 0));
        assert_eq!(t.status.burn_class, 0);
        let mut t = info();
        t.status.burn_class = PARALYSIS;
        t.status.burn_turns = 9;
        let (s, e) = run(Inflict::Paralysis, &mut t);
        assert!(drew(&s, &e, 0));
        assert_eq!(t.status.burn_turns, 9);
    }

    #[test]
    fn paralysis_takes_one_from_the_speed_stage() {
        let mut t = info();
        assert_eq!(speed_stage(&t, 2), 2);
        t.status.burn_class = PARALYSIS;
        assert_eq!(speed_stage(&t, 2), 1);
        assert_eq!(speed_stage(&t, 0), 0);
    }

    #[test]
    fn burn_stores_128_with_no_draw_ticks_to_127_and_never_expires() {
        let mut t = info();
        let (s, e) = run(Inflict::Burn, &mut t);
        assert!(drew(&s, &e, 0));
        assert_eq!((t.status.burn_class, t.status.burn_turns), (BURN, 128));
        t.tick_status();
        assert_eq!(t.status.burn_turns, 127);
        for _ in 0..300 {
            t.tick_status();
        }
        assert_eq!((t.status.burn_class, t.status.burn_turns), (BURN, 127));
    }

    #[test]
    fn burn_is_refused_for_fire_types_and_water_veil() {
        for (types, abilities) in [([FIRE, 0], [0, 0]), ([0, 0], [0, WATER_VEIL])] {
            let mut t = info();
            t.types = types;
            t.abilities = abilities;
            run(Inflict::Burn, &mut t);
            assert_eq!(t.status.burn_class, 0);
        }
    }

    #[test]
    fn burn_hurts_5_at_the_first_end_of_turn_then_every_20th() {
        let mut t = info();
        run(Inflict::Burn, &mut t);
        let mut hp = Vec::new();
        for _ in 0..41 {
            t.end_of_turn_status();
            hp.push(t.hp);
        }
        assert_eq!((hp[0], hp[1], hp[19], hp[20]), (95, 95, 95, 90));
        assert_eq!(hp[40], 85);
        assert_eq!(t.status.burn_countdown, BURN_PERIOD);
    }

    #[test]
    fn sleep_stores_3_to_6_after_one_draw_and_wakes_when_the_turns_run_out() {
        let mut t = info();
        let (s, e) = run(Inflict::Sleep, &mut t);
        assert!(drew(&s, &e, 1));
        let turns = t.status.sleep_turns;
        assert!((3..=6).contains(&turns));
        assert!(t.is_asleep());
        for _ in 0..turns - 1 {
            t.tick_status();
            assert!(t.is_asleep());
        }
        t.tick_status();
        assert!(!t.is_asleep());
    }

    #[test]
    fn sleep_draws_before_the_immunity_check_and_keeps_a_sleeper() {
        let mut t = info();
        t.abilities = [0, INSOMNIA];
        let (s, e) = run(Inflict::Sleep, &mut t);
        assert!(drew(&s, &e, 1));
        assert_eq!(t.status.sleep, 0);
        let mut t = info();
        t.status.sleep = SLEEP;
        t.status.sleep_turns = 9;
        run(Inflict::Sleep, &mut t);
        assert_eq!(t.status.sleep_turns, 9);
    }

    #[test]
    fn insomniscope_refuses_sleep_only_while_it_is_not_sticky() {
        use crate::items::{FLAG_EXISTS, FLAG_STICKY, INSOMNISCOPE};
        let held = |flags| Item {
            flags,
            qty: 1,
            id: INSOMNISCOPE,
        };
        let mut t = info();
        let mut rng = DungeonRng::from_state(0x1234_5678);
        inflict(
            Inflict::Sleep,
            &mut rng,
            &mut t,
            false,
            1,
            held(FLAG_EXISTS),
        );
        assert_eq!(t.status.sleep, 0, "a held Insomniscope refuses");
        let mut t = info();
        inflict(
            Inflict::Sleep,
            &mut rng,
            &mut t,
            false,
            1,
            held(FLAG_EXISTS | FLAG_STICKY),
        );
        assert_eq!(t.status.sleep, SLEEP, "a sticky one does not count");
        let mut t = info();
        inflict(Inflict::Sleep, &mut rng, &mut t, false, 1, Item::default());
        assert_eq!(t.status.sleep, SLEEP, "no held item sleeps");
    }

    #[test]
    fn early_bird_halves_the_sleep_turns_to_at_least_1() {
        let mut plain = info();
        run(Inflict::Sleep, &mut plain);
        let mut bird = info();
        bird.abilities = [EARLY_BIRD, 0];
        run(Inflict::Sleep, &mut bird);
        assert_eq!(
            bird.status.sleep_turns,
            (plain.status.sleep_turns / 2).max(1)
        );
    }

    #[test]
    fn flinch_stores_2_with_no_draw_and_clears_on_the_second_tick() {
        let mut t = info();
        let (s, e) = run(Inflict::Flinch, &mut t);
        assert!(drew(&s, &e, 0));
        assert_eq!((t.status.cringe, t.status.cringe_turns), (FLINCH, 2));
        t.tick_status();
        assert_eq!((t.status.cringe, t.status.cringe_turns), (FLINCH, 1));
        t.tick_status();
        assert_eq!(t.status.cringe, 0);
        let mut t = info();
        t.abilities = [FLINCH_BLOCK, 0];
        run(Inflict::Flinch, &mut t);
        assert_eq!(t.status.cringe, 0);
    }

    #[test]
    fn whiffer_stores_2_to_6_after_one_draw_and_ends_by_countdown() {
        let mut t = info();
        let (s, e) = run(Inflict::Whiffer, &mut t);
        assert!(drew(&s, &e, 1));
        assert_eq!(t.status.sure_shot, WHIFFER);
        let turns = t.status.sure_shot_turns;
        assert!((2..=6).contains(&turns));
        for _ in 0..turns {
            t.tick_status();
        }
        assert_eq!(t.status.sure_shot, 0);
    }

    #[test]
    fn whiffer_draws_even_when_already_set_and_keeps_its_turns() {
        let mut t = info();
        t.status.sure_shot = WHIFFER;
        t.status.sure_shot_turns = 9;
        let (s, e) = run(Inflict::Whiffer, &mut t);
        assert!(drew(&s, &e, 1));
        assert_eq!(t.status.sure_shot_turns, 9);
    }

    #[test]
    fn focus_energy_stores_3_or_4_after_one_draw_and_none_when_already_set() {
        let mut t = info();
        let (s, e) = run(Inflict::FocusEnergy, &mut t);
        assert!(drew(&s, &e, 1));
        assert_eq!(t.status.sure_shot, FOCUS_ENERGY);
        assert!((3..=4).contains(&t.status.sure_shot_turns));
        let turns = t.status.sure_shot_turns;
        let (s, e) = run(Inflict::FocusEnergy, &mut t);
        assert!(drew(&s, &e, 0));
        assert_eq!(t.status.sure_shot_turns, turns);
        for _ in 0..turns {
            t.tick_status();
        }
        assert_eq!(t.status.sure_shot, 0);
    }

    #[test]
    fn enraged_stores_5_to_10_after_one_draw_and_ends_at_the_end_of_turn() {
        let mut t = info();
        let (s, e) = run(Inflict::Enraged, &mut t);
        assert!(drew(&s, &e, 1));
        assert_eq!(t.status.enraged, ENRAGED);
        let turns = t.status.enraged_turns;
        assert!((5..=10).contains(&turns));
        // The Tick chain does not count it.
        t.tick_status();
        assert_eq!(t.status.enraged_turns, turns);
        for _ in 0..turns {
            assert_eq!(t.status.enraged, ENRAGED);
            t.end_of_turn_status();
        }
        assert_eq!(t.status.enraged, 0);
        let mut t = info();
        t.status.enraged = ENRAGED;
        let (s, e) = run(Inflict::Enraged, &mut t);
        assert!(drew(&s, &e, 0));
    }

    #[test]
    fn leech_seed_stores_11_or_12_after_one_draw_and_ends_by_countdown() {
        let mut t = info();
        let (s, e) = run(Inflict::LeechSeed, &mut t);
        assert!(drew(&s, &e, 1));
        assert_eq!(t.status.leech_seed, LEECH_SEED);
        assert_eq!((t.status.leech_countdown, t.status.seeder_slot), (0, 0xFF));
        let turns = t.status.leech_turns;
        assert!((11..=12).contains(&turns));
        for _ in 0..turns {
            t.tick_status();
        }
        assert_eq!(t.status.leech_seed, 0);
    }

    #[test]
    fn leech_seed_is_refused_on_self_grass_and_a_seeded_target_with_no_draw() {
        let mut grass = info();
        grass.types = [GRASS, 0];
        let mut seeded = info();
        seeded.status.leech_seed = LEECH_SEED;
        seeded.status.leech_turns = 3;
        for mut t in [grass, seeded] {
            let (s, e) = run(Inflict::LeechSeed, &mut t);
            assert!(drew(&s, &e, 0));
            assert!(t.status.leech_turns != 11 && t.status.leech_turns != 12);
        }
        let mut t = info();
        let mut rng = DungeonRng::from_state(1);
        inflict(
            Inflict::LeechSeed,
            &mut rng,
            &mut t,
            true,
            1,
            Item::default(),
        );
        assert_eq!(t.status.leech_seed, 0);
        assert_eq!(rng, DungeonRng::from_state(1));
    }

    fn seeded() -> (EntityInfo, EntityInfo) {
        let mut v = info();
        v.status.leech_seed = LEECH_SEED;
        v.set_seeder(3, 77);
        let mut s = info();
        s.hp = 50;
        (v, s)
    }

    #[test]
    fn leech_seed_drains_every_second_end_of_turn() {
        let (mut v, mut s) = seeded();
        let mut hp = Vec::new();
        for _ in 0..7 {
            v.leech_seed_drain(Some((77, &mut s)));
            hp.push((v.hp, s.hp));
        }
        assert_eq!(hp[0], (90, 60));
        assert_eq!(hp[1], (90, 60));
        assert_eq!(hp[2], (80, 70));
        assert_eq!(hp[3], (80, 70));
        assert_eq!(hp[4], (70, 80));
        assert_eq!(hp[6], (60, 90));
    }

    #[test]
    fn leech_seed_hurts_the_seeder_for_the_reversing_ability_and_caps_the_heal() {
        let (mut v, mut s) = seeded();
        v.abilities = [LEECH_REVERSE, 0];
        v.leech_seed_drain(Some((77, &mut s)));
        assert_eq!((v.hp, s.hp), (100, 40));
        let (mut v, mut s) = seeded();
        s.hp = 95;
        v.leech_seed_drain(Some((77, &mut s)));
        assert_eq!(s.hp, 100);
    }

    #[test]
    fn leech_seed_keeps_the_status_for_a_missing_seeder_until_a_drain_turn() {
        let (mut v, mut s) = seeded();
        v.leech_seed_drain(Some((77, &mut s)));
        v.leech_seed_drain(None);
        assert_eq!(
            (v.status.leech_seed, v.status.leech_countdown),
            (LEECH_SEED, 1)
        );
        v.leech_seed_drain(None);
        assert_eq!(
            (v.status.leech_seed, v.status.leech_countdown),
            (0, LEECH_RELOAD)
        );
    }

    #[test]
    fn leech_seed_seeder_that_faints_leaves_an_empty_slot_and_the_status_clears() {
        let (mut v, mut s) = seeded();
        v.abilities = [LEECH_REVERSE, 0];
        s.hp = 10;
        v.leech_seed_drain(Some((77, &mut s)));
        assert_eq!((s.hp, v.hp), (0, 100));
        v.leech_seed_drain(None);
        v.leech_seed_drain(None);
        assert_eq!(v.status.leech_seed, 0);
        let (mut v, mut s) = seeded();
        v.hp = 5;
        v.leech_seed_drain(Some((77, &mut s)));
        assert_eq!(v.hp, 0);
    }

    #[test]
    fn leech_seed_clears_when_the_seeder_is_gone_or_its_id_changed() {
        let (mut v, _) = seeded();
        v.leech_seed_drain(None);
        assert_eq!((v.status.leech_seed, v.hp), (0, 100));
        let (mut v, mut s) = seeded();
        v.leech_seed_drain(Some((78, &mut s)));
        assert_eq!((v.status.leech_seed, v.hp, s.hp), (0, 100, 50));
    }

    #[test]
    fn speed_down_stores_7_or_8_in_the_first_free_counter_and_counts_down() {
        let mut t = info();
        let (s, e) = run(Inflict::SpeedDown, &mut t);
        assert!(drew(&s, &e, 1));
        assert!((7..=8).contains(&t.speed_down[0]));
        assert_eq!(&t.speed_down[1..], &[0; 4]);
        assert_eq!(speed_stage(&t, 1), 0);
        let turns = t.speed_down[0];
        for _ in 0..turns {
            t.tick_status();
        }
        assert_eq!(t.speed_down, [0; 5]);
        assert_eq!(speed_stage(&t, 1), 1);
    }

    #[test]
    fn speed_down_at_stage_0_changes_nothing_and_draws_nothing() {
        let mut t = info();
        let mut rng = DungeonRng::from_state(7);
        inflict(
            Inflict::SpeedDown,
            &mut rng,
            &mut t,
            false,
            0,
            Item::default(),
        );
        assert_eq!(t.speed_down, [0; 5]);
        assert_eq!(rng, DungeonRng::from_state(7));
    }

    #[test]
    fn the_cap_ability_limits_rolls_to_5_only_with_the_flag() {
        let mut t = info();
        t.abilities = [TURNS_CAP, 0];
        let mut rng = DungeonRng::from_state(1);
        // The pair (6, 8) rolls above 4; with the flag it is capped, without it is kept.
        assert_eq!(status_turns(&mut rng, &t, (6, 8), true), 5);
        assert!(status_turns(&mut rng, &t, (6, 8), false) >= 6);
        assert_eq!(status_turns(&mut rng, &t, (127, 127), true), NO_END);
    }

    #[test]
    fn safeguard_non_sleeper_and_self_curer_apply() {
        let mut rng = DungeonRng::from_state(1);
        let mut t = info();
        safeguard(&mut rng, &mut t);
        assert_eq!(t.status.reflect, SAFEGUARD);
        paralyse(&mut rng, &mut t);
        burn(&mut rng, &mut t);
        poison(&mut rng, &mut t);
        freeze(&mut rng, &mut t);
        confuse(&mut rng, &mut t);
        muzzle(&mut rng, &mut t);
        terrify(&mut rng, &mut t);
        assert_eq!(
            (
                t.status.burn_class,
                t.status.frozen,
                t.status.cringe,
                t.status.muzzled,
                t.status.terrified,
            ),
            (0, 0, 0, 0, 0)
        );

        let mut ns = info();
        ns.iq_skills = 1 << IQ_NON_SLEEPER;
        sleep(&mut rng, &mut ns, Item::default());
        assert_eq!(ns.status.sleep, 0);

        let mut sc = info();
        sc.iq_skills = 1 << IQ_SELF_CURER;
        let mut r1 = DungeonRng::from_state(5);
        let mut r2 = r1;
        let full = status_turns(&mut r1, &info(), (6, 8), true);
        let halved = status_turns(&mut r2, &sc, (6, 8), true);
        assert_eq!(halved, (full / 2).max(1));
    }

    #[test]
    fn poison_badly_poisoned_tick_and_cure_all() {
        let mut rng = DungeonRng::from_state(3);
        let mut p = info();
        poison(&mut rng, &mut p);
        p.end_of_turn_status();
        assert_eq!(p.hp, 100 - POISON_DAMAGE);
        for _ in 0..9 {
            p.end_of_turn_status();
            assert_eq!(p.hp, 100 - POISON_DAMAGE);
        }
        p.end_of_turn_status();
        assert_eq!(p.hp, 100 - 2 * POISON_DAMAGE);

        let mut bp = info();
        badly_poison(&mut rng, &mut bp);
        bp.end_of_turn_status();
        assert_eq!(bp.hp, 100 - BADLY_POISONED_DAMAGE);
        bp.end_of_turn_status();
        assert_eq!(bp.hp, 100 - BADLY_POISONED_DAMAGE);
        bp.end_of_turn_status();
        assert_eq!(bp.hp, 100 - 2 * BADLY_POISONED_DAMAGE);

        let mut full = info();
        freeze(&mut rng, &mut full);
        set_blinker(&mut rng, &mut full, BLINKER);
        muzzle(&mut rng, &mut full);
        terrify(&mut rng, &mut full);
        full.status.curse = CURSED;
        full.status.curse_turns = 1;
        full.status.blinker = EYEDROPS;
        cure_all(&mut full);
        assert_eq!(
            (
                full.status.frozen,
                full.status.muzzled,
                full.status.terrified,
                full.status.curse,
                full.status.blinker,
            ),
            (0, 0, 0, 0, EYEDROPS)
        );
        full.status.blinker = BLINKER;
        full.status.blinker_turns = 1;
        full.status.invisible = INVISIBLE;
        full.status.invisible_turns = 1;
        full.tick_status();
        assert_eq!((full.status.blinker, full.status.invisible), (0, 0));
    }
}
