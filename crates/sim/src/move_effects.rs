//! The effects of the first dungeon's moves (`docs/re/move-effects.md`, "First dungeon: move list,
//! handlers and draws (#357)"). The dispatch runs the slot-0 hit check before any handler: a miss
//! stops there, and no handler runs. A handler that is not listed here is a refused use
//! (`Outcome::NotModelled`), with a `shortcut:` note at [`effect_of`].
//!
//! Integer math only. Each handler's draws are those the notes record, in their order.

use rescue_data::combat::STAGES;
use rescue_data::moves::Move;

use crate::combat::{ARG8, DAMAGING};
use crate::items::{self, Item};
use crate::state::EntityInfo;
use crate::status::Inflict;
use crate::turn::weather;

/// Growl (`0x0D9`): the target's attack stage on split 0 goes down one.
pub(crate) const GROWL: u16 = 0x0D9;
/// Leer (`0x0E0`) and Tail Whip (`0x07A`): the same handler, the target's defence stage on split 0
/// goes down one (`02161548`).
pub(crate) const LEER: u16 = 0x0E0;
pub(crate) const TAIL_WHIP: u16 = 0x07A;
/// Sand-Attack (`0x08E`): the target's accuracy stage goes down one.
pub(crate) const SAND_ATTACK: u16 = 0x08E;
/// Helping Hand (`0x0B9`): the ally's attack stage on both splits goes up one. A use on the user
/// fails in the game and is not modelled (see [`effect_of`]).
pub(crate) const HELPING_HAND: u16 = 0x0B9;

/// Razor Leaf (`0x0FB`) and Vine Whip (`0x0B6`): the damaging handler with `arg8` 1.0. The
/// dispatcher's cases pass `0x100` to `HandleDamagingMove` (`ov_0001::02156824`, export read on
/// #421), as they do for Tackle and Scratch.
pub(crate) const RAZOR_LEAF: u16 = 0x0FB;
pub(crate) const VINE_WHIP: u16 = 0x0B6;

/// Absorb (`0x087`): the damaging path with `arg8` 1.0, then the user heals half the damage, at
/// least 1, up to its max HP (`ov_0001::0215F314`, heal `0218DF38`; `docs/re/move-effects.md`,
/// P1 of #421).
pub(crate) const ABSORB: u16 = 0x087;

/// Low Kick (`0x05C`): the damaging path with `arg8` the target's species weight (24.8), read at
/// the target's apparent species (`ov_0001::0215C600`, `02002314`; `docs/re/move-effects.md`, P2
/// of #421). The weight is the species table's `+0x2C` field, so `arg8` is that value unchanged.
pub(crate) const LOW_KICK: u16 = 0x05C;

/// Water Sport (`0x133`) and Mud Sport (`0x0D4`): a floor counter that runs out over a few turns
/// (`ov_0001::021617C0`, `021955B0`; `docs/re/move-effects.md`, P-c1 of #421). The move row's
/// executor targeting is the user (`0x73`), and the accuracy forces a hit.
pub(crate) const WATER_SPORT: u16 = 0x133;
pub(crate) const MUD_SPORT: u16 = 0x0D4;
/// The turns a sport's counter is set to: `DungeonRandRange(10, 12)`, the bounds the handler
/// passes (`low` inclusive, `high` exclusive, as `DungeonRng::range`).
pub(crate) const SPORT_TURNS: (i32, i32) = (10, 12);

/// Struggle (`0x160`): the damaging path with `arg8` 1.0 (`ov_0001::02162C70` passes `0x100`, P-arg8
/// of #421), then a recoil on the user of max HP / 4, at least 1, when the hit does damage. The
/// recoil is in `combat`, which owns the user's HP.
pub(crate) const STRUGGLE: u16 = 0x160;

/// Withdraw (`0x046`): the user's defence stage goes up one (`ov_0001::0215CF7C`, P3 of #421). The
/// move's range is the user (`0x73`), so its one target is the user.
pub(crate) const WITHDRAW: u16 = 0x046;

/// The first dungeon's status moves (`docs/re/move-effects.md`, P2 of #357; `docs/re/status.md`,
/// "First dungeon statuses (#359)"). `0x03B` (Disable) has Thunder Wave's body (`0215CF60`).
pub(crate) const THUNDERSHOCK: u16 = 0x0BC;
pub(crate) const THUNDER_WAVE: u16 = 0x0C0;
pub(crate) const DISABLE: u16 = 0x03B;
pub(crate) const EMBER: u16 = 0x106;
pub(crate) const HYPNOSIS: u16 = 0x06F;
pub(crate) const BITE: u16 = 0x03F;
pub(crate) const SMOKESCREEN: u16 = 0x025;
/// Focus Energy (`0x04A`), Rage (`0x013`), Leech Seed (`0x149`), and Bubble (`0x010`).
pub(crate) const FOCUS_ENERGY: u16 = 0x04A;
pub(crate) const RAGE: u16 = 0x013;
pub(crate) const LEECH_SEED: u16 = 0x149;
pub(crate) const BUBBLE: u16 = 0x010;

/// Weather-setting moves (`SUNNY_DAY`, `RAIN_DANCE`, `SANDSTORM`, `HAIL`).
pub(crate) const RAIN_DANCE: u16 = 0x00C;
pub(crate) const HAIL: u16 = 0x00E;
pub(crate) const SANDSTORM: u16 = 0x08D;
pub(crate) const SUNNY_DAY: u16 = 0x0DF;

/// Healing & cure moves.
pub(crate) const MORNING_SUN: u16 = 0x006;
pub(crate) const AROMATHERAPY: u16 = 0x00F;
pub(crate) const HEAL_BELL: u16 = 0x01A;
pub(crate) const SYNTHESIS: u16 = 0x05E;
pub(crate) const RECOVER: u16 = 0x075;
pub(crate) const SOFTBOILED: u16 = 0x0A5;
pub(crate) const MOONLIGHT: u16 = 0x0AD;
pub(crate) const SLACK_OFF: u16 = 0x0DA;
pub(crate) const REST: u16 = 0x0E8;
pub(crate) const MILK_DRINK: u16 = 0x13E;
pub(crate) const REFRESH: u16 = 0x153;

/// Fixed-damage, drain, recoil, warp, and blowback moves.
pub(crate) const SUPER_FANG: u16 = 0x014;
pub(crate) const ENDEAVOR: u16 = 0x042;
pub(crate) const GIGA_DRAIN: u16 = 0x04C;
pub(crate) const LEECH_LIFE: u16 = 0x050;
pub(crate) const SUBMISSION: u16 = 0x074;
pub(crate) const DOUBLE_EDGE: u16 = 0x08C;
pub(crate) const SONICBOOM: u16 = 0x098;
pub(crate) const SEISMIC_TOSS: u16 = 0x0AA;
pub(crate) const TELEPORT: u16 = 0x0BB;
pub(crate) const TAKE_DOWN: u16 = 0x0CB;
pub(crate) const NIGHT_SHADE: u16 = 0x0D8;
pub(crate) const WHIRLWIND: u16 = 0x10C;
pub(crate) const ROAR: u16 = 0x11C;
pub(crate) const MEGA_DRAIN: u16 = 0x140;
pub(crate) const DRAGON_RAGE: u16 = 0x155;
pub(crate) const VOLT_TACKLE: u16 = 0x162;
pub(crate) const BLOWBACK: u16 = 0x170;
pub(crate) const WARP: u16 = 0x171;

/// Campaign status & secondary-status move IDs from `docs/re/move-effects.md`.
pub(crate) const LOVELY_KISS: u16 = 0x004;
pub(crate) const SWEET_SCENT: u16 = 0x00A;
pub(crate) const CHARM: u16 = 0x00B;
pub(crate) const CONFUSE_RAY: u16 = 0x00D;
pub(crate) const STRING_SHOT: u16 = 0x017;
pub(crate) const SCREECH: u16 = 0x01B;
pub(crate) const ROCK_SLIDE: u16 = 0x01E;
pub(crate) const FAKE_TEARS: u16 = 0x021;
pub(crate) const SING: u16 = 0x022;
pub(crate) const DOUBLESLAP: u16 = 0x027;
pub(crate) const OVERHEAT: u16 = 0x029;
pub(crate) const AURORA_BEAM: u16 = 0x02A;
pub(crate) const ASTONISH: u16 = 0x02E;
pub(crate) const WILL_O_WISP: u16 = 0x02F;
pub(crate) const FLAME_WHEEL: u16 = 0x034;
pub(crate) const FLAMETHROWER: u16 = 0x035;
pub(crate) const ODOR_SLEUTH: u16 = 0x036;
pub(crate) const SHARPEN: u16 = 0x037;
pub(crate) const DOUBLE_TEAM: u16 = 0x038;
pub(crate) const HARDEN: u16 = 0x03A;
pub(crate) const CRUNCH: u16 = 0x03E;
pub(crate) const THUNDER: u16 = 0x040;
pub(crate) const THUNDERPUNCH: u16 = 0x041;
pub(crate) const ROCK_TOMB: u16 = 0x049;
pub(crate) const SLEEP_POWDER: u16 = 0x04F;
pub(crate) const SILVER_WIND: u16 = 0x052;
pub(crate) const METAL_SOUND: u16 = 0x053;
pub(crate) const GRASSWHISTLE: u16 = 0x054;
pub(crate) const ANCIENTPOWER: u16 = 0x05D;
pub(crate) const AGILITY: u16 = 0x05F;
pub(crate) const MUD_SHOT: u16 = 0x061;
pub(crate) const POWDER_SNOW: u16 = 0x065;
pub(crate) const SCARY_FACE: u16 = 0x06A;
pub(crate) const PSYCHIC: u16 = 0x06D;
pub(crate) const LICK: u16 = 0x078;
pub(crate) const STUN_SPORE: u16 = 0x07C;
pub(crate) const SHADOW_BALL: u16 = 0x07F;
pub(crate) const THUNDERBOLT: u16 = 0x081;
pub(crate) const EXTRASENSORY: u16 = 0x085;
pub(crate) const SAFEGUARD: u16 = 0x086;
pub(crate) const SPARK: u16 = 0x090;
pub(crate) const KINESIS: u16 = 0x092;
pub(crate) const SOLARBEAM: u16 = 0x097;
pub(crate) const FIRE_BLAST: u16 = 0x09D;
pub(crate) const BULLET_SEED: u16 = 0x0A3;
pub(crate) const TWINEEDLE: u16 = 0x0A4;
pub(crate) const BARRAGE: u16 = 0x0A8;
pub(crate) const MINIMIZE: u16 = 0x0A9;
pub(crate) const SUPERSONIC: u16 = 0x0AB;
pub(crate) const ARM_THRUST: u16 = 0x0AF;
pub(crate) const ICICLE_SPEAR: u16 = 0x0B4;
pub(crate) const SWORDS_DANCE: u16 = 0x0B5;
pub(crate) const IRON_DEFENSE: u16 = 0x0BA;
pub(crate) const SWEET_KISS: u16 = 0x0BF;
pub(crate) const MEDITATE: u16 = 0x0C3;
pub(crate) const POISON_GAS: u16 = 0x0C4;
pub(crate) const TOXIC: u16 = 0x0C5;
pub(crate) const POISONPOWDER: u16 = 0x0C7;
pub(crate) const POISON_STING: u16 = 0x0C8;
pub(crate) const SPIKE_CANNON: u16 = 0x0C9;
pub(crate) const ACID_ARMOR: u16 = 0x0CA;
pub(crate) const AMNESIA: u16 = 0x0D7;
pub(crate) const HEADBUTT: u16 = 0x0DD;
pub(crate) const DOUBLE_KICK: u16 = 0x0DE;
pub(crate) const SACRED_FIRE: u16 = 0x0E6;
pub(crate) const SPORE: u16 = 0x0E7;
pub(crate) const BODY_SLAM: u16 = 0x0EB;
pub(crate) const BARRIER: u16 = 0x102;
pub(crate) const STOMP: u16 = 0x105;
pub(crate) const BULK_UP: u16 = 0x109;
pub(crate) const FEATHERDANCE: u16 = 0x10B;
pub(crate) const BLIZZARD: u16 = 0x10E;
pub(crate) const BONE_SLAP: u16 = 0x10F;
pub(crate) const FLASH: u16 = 0x111;
pub(crate) const TEETER_DANCE: u16 = 0x112;
pub(crate) const SLUDGE: u16 = 0x117;
pub(crate) const SLUDGE_BOMB: u16 = 0x118;
pub(crate) const GLARE: u16 = 0x119;
pub(crate) const BONE_RUSH: u16 = 0x11D;
pub(crate) const TAIL_GLOW: u16 = 0x120;
pub(crate) const NEEDLE_ARM: u16 = 0x121;
pub(crate) const BONEMERANG: u16 = 0x122;
pub(crate) const FIRE_PUNCH: u16 = 0x124;
pub(crate) const ICY_WIND: u16 = 0x12B;
pub(crate) const DEFENSE_CURL: u16 = 0x12E;
pub(crate) const BONE_CLUB: u16 = 0x12F;
pub(crate) const PIN_MISSILE: u16 = 0x132;
pub(crate) const FURY_ATTACK: u16 = 0x137;
pub(crate) const FURY_SWIPES: u16 = 0x138;
pub(crate) const FORESIGHT: u16 = 0x13B;
pub(crate) const CALM_MIND: u16 = 0x13F;
pub(crate) const ACID: u16 = 0x14C;
pub(crate) const HOWL: u16 = 0x14D;
pub(crate) const DRAGONBREATH: u16 = 0x156;
pub(crate) const ICE_PUNCH: u16 = 0x158;
pub(crate) const ICE_BEAM: u16 = 0x159;
pub(crate) const COMET_PUNCH: u16 = 0x15B;
pub(crate) const ROCK_BLAST: u16 = 0x15E;
pub(crate) const COTTON_SPORE: u16 = 0x15F;
pub(crate) const TAILWIND: u16 = 0x174;
pub(crate) const PETRIFY: u16 = 0x176;
pub(crate) const TOTTER: u16 = 0x17E;
pub(crate) const NO_MOVE_ORB: u16 = 0x180;
pub(crate) const INVISIFY: u16 = 0x187;
pub(crate) const VACUUM_CUT: u16 = 0x18A;
pub(crate) const SHOCKER: u16 = 0x18C;
pub(crate) const MOBILE_ORB: u16 = 0x197;

/// The highest stage index: the stage table has 21 entries and 10 is neutral.
const LAST_STAGE: i16 = (STAGES - 1) as i16;

/// The floor counter a sport sets (`gDungeon+0xC117` for Mud, `+0xC118` for Water).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sport {
    /// Mud Sport: the mud counter, which the game reads to weaken Electric moves.
    Mud,
    /// Water Sport: the water counter, which the game reads to weaken Fire moves.
    Water,
}

/// A stat stage a handler changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stat {
    /// The offensive stage of split `0` (physical) or `1`: `info + 0x1C`, `+0x1E`.
    Attack(usize),
    /// The defensive stage of split `0` or `1`: `info + 0x20`, `+0x22`.
    Defence(usize),
    /// The accuracy stage: `info + 0x24`.
    Accuracy,
    /// The evasion stage: `info + 0x26`.
    Evasion,
}

/// How a fixed-damage move computes its hit damage after the slot-0 accuracy check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FixedDamage {
    /// Fixed HP amount (Dragon Rage = 40, SonicBoom = 20).
    Flat(i32),
    /// User's level (Seismic Toss, Night Shade).
    UserLevel,
    /// Half of target's current HP, minimum 1 (Super Fang).
    HalfTargetHp,
    /// Difference between target HP and user HP, minimum 0 (Endeavor).
    Endeavor,
}

/// How a healing move restores HP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HealKind {
    /// Restores half of target max HP, minimum 1 (Recover, Softboiled, Milk Drink, Slack Off).
    HalfMaxHp,
    /// Weather-scaled heal (Synthesis, Morning Sun, Moonlight).
    WeatherScaled,
    /// Restores full max HP and inflicts Sleep on the user (Rest).
    Rest,
}

/// One stage change of a handler: the stat, the number of stages it moves by, and the abilities
/// of the target that stop it. A blocked change moves nothing and draws nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StageChange {
    pub(crate) stat: Stat,
    pub(crate) stages: i16,
    pub(crate) blocked_by: &'static [u8],
    /// Held items of the target that block the change (`HasHeldItem`, see [`crate::items::Item::holds`]).
    pub(crate) blocked_by_held: &'static [u8],
}

/// What a move does after its slot-0 hit check (see the module comment).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    /// The damaging path, `HandleDamagingMove`, with the move's `arg8` (24.8). Its second hit
    /// check comes after the damage (`combat`).
    Damage { arg8: i64 },
    /// Stage changes, applied in order on the target.
    Stages(&'static [StageChange]),
    /// Absorb / Mega Drain / Giga Drain / Leech Life: the damaging path with `arg8` 1.0
    /// (`combat`), then the user heals (or takes damage against Liquid Ooze).
    Absorb,
    /// Low Kick: the damaging path with `arg8` the target species' weight (see [`LOW_KICK`]),
    /// read by `combat`, which owns the species table.
    LowKick,
    /// Water Sport and Mud Sport: one draw for the turns of `sport`'s floor counter, no damage
    /// and no target change (see [`WATER_SPORT`]).
    Sport(Sport),
    /// Struggle: the damaging path with `arg8` 1.0, then the user's recoil (see [`STRUGGLE`]).
    /// `combat` reads the variant for the damage scale and the recoil.
    Struggle,
    /// Stage changes on the user, whose range is the user (see [`WITHDRAW`]). The one target is
    /// the user, and its slot-0 check always hits.
    SelfStages(&'static [StageChange]),
    /// A status move: after the slot-0 check, the setter of the status (`status::inflict`).
    Inflict(Inflict),
    /// A damaging hit with a secondary status: the damaging path with `arg8` 1.0, then, if the
    /// hit leaves the target above 0 HP, the chance gate (`02159F6C`, one `DungeonRandInt(100)`
    /// against `chance`) and the setter.
    DamageInflict { chance: i32, inflict: Inflict },
    /// Sets floor weather without an RNG draw (`Sunny Day`, `Rain Dance`, `Sandstorm`, `Hail`).
    SetWeather(u8),
    /// Runs `min..=max` damaging strikes (random count in `min..=max` if `min < max`), stopping
    /// early if the target reaches 0 HP.
    MultiHit { min: u8, max: u8 },
    /// Deals fixed HP damage after the slot-0 check.
    FixedDamage(FixedDamage),
    /// Normal damaging strike followed by recoil damage (`(dealt / denom).max(1)`) on the user.
    Recoil { denom: i32 },
    /// Restores HP on the target (or user for self-targeted heals).
    Heal(HealKind),
    /// Clears all major statuses (`status::cure_all`) on each target.
    CureAll,
    /// Teleports the target to a random open floor tile.
    Warp,
    /// Pushes the target up to 10 tiles away in the user's facing direction.
    Blowback,
    /// Damaging strike with a secondary stat-stage change on either target or user.
    DamageStage {
        chance: i32,
        changes: &'static [StageChange],
        on_user: bool,
    },
}

// The block lists are the abilities the handler's own routine tests (`docs/re/move-effects.md`,
// "Stage-change blocks"). The lowering routine `02180798` stops a change on abilities 0x0F and 0x18,
// and each handler adds its own: 0x09 for the attack change (`02189534`), 0x1E for the accuracy
// change (`02188910`). The status check is not modelled (see `change_stages`); the held-item block
// of Growl is `blocked_by_held`.
const GROWL_CHANGE: &[StageChange] = &[StageChange {
    stat: Stat::Attack(0),
    stages: -1,
    blocked_by: &[0x0F, 0x18, 0x09],
    blocked_by_held: &[items::TWIST_BAND],
}];
const DEFENCE_DOWN: &[StageChange] = &[StageChange {
    stat: Stat::Defence(0),
    stages: -1,
    blocked_by: &[0x0F, 0x18],
    blocked_by_held: &[],
}];
const ACCURACY_DOWN: &[StageChange] = &[StageChange {
    stat: Stat::Accuracy,
    stages: -1,
    blocked_by: &[0x0F, 0x18, 0x1E],
    blocked_by_held: &[],
}];
// Withdraw's raise has no block check (`021890C4`, P3 of #421).
const WITHDRAW_CHANGE: &[StageChange] = &[StageChange {
    stat: Stat::Defence(0),
    stages: 1,
    blocked_by: &[],
    blocked_by_held: &[],
}];
const HELPING_HAND_CHANGE: &[StageChange] = &[
    StageChange {
        stat: Stat::Attack(0),
        stages: 1,
        blocked_by: &[],
        blocked_by_held: &[],
    },
    StageChange {
        stat: Stat::Attack(1),
        stages: 1,
        blocked_by: &[],
        blocked_by_held: &[],
    },
];

const fn sc(stat: Stat, stages: i16, blocked_by: &'static [u8]) -> StageChange {
    StageChange {
        stat,
        stages,
        blocked_by,
        blocked_by_held: &[],
    }
}

const ATK_UP_1: &[StageChange] = &[sc(Stat::Attack(0), 1, &[])];
const ATK_UP_2: &[StageChange] = &[sc(Stat::Attack(0), 2, &[])];
const ATK_DOWN_1: &[StageChange] = &[sc(Stat::Attack(0), -1, &[0x0F, 0x18, 0x09])];
const ATK_DOWN_2: &[StageChange] = &[sc(Stat::Attack(0), -2, &[0x0F, 0x18, 0x09])];
const SPA_UP_2: &[StageChange] = &[sc(Stat::Attack(1), 2, &[])];
const SPA_DOWN_2: &[StageChange] = &[sc(Stat::Attack(1), -2, &[])];
const DEF_UP_2: &[StageChange] = &[sc(Stat::Defence(0), 2, &[])];
const DEF_DOWN_2: &[StageChange] = &[sc(Stat::Defence(0), -2, &[0x0F, 0x18])];
const SPD_UP_2: &[StageChange] = &[sc(Stat::Defence(1), 2, &[])];
const SPD_DOWN_1: &[StageChange] = &[sc(Stat::Defence(1), -1, &[0x0F, 0x18])];
const SPD_DOWN_2: &[StageChange] = &[sc(Stat::Defence(1), -2, &[0x0F, 0x18])];
const EVASION_UP_1: &[StageChange] = &[sc(Stat::Evasion, 1, &[])];
const EVASION_DOWN_1: &[StageChange] = &[sc(Stat::Evasion, -1, &[0x0F, 0x18])];
const CALM_MIND_CHANGE: &[StageChange] =
    &[sc(Stat::Attack(1), 1, &[]), sc(Stat::Defence(1), 1, &[])];
const BULK_UP_CHANGE: &[StageChange] = &[sc(Stat::Attack(0), 1, &[]), sc(Stat::Defence(0), 1, &[])];
const OMNI_UP_1: &[StageChange] = &[
    sc(Stat::Attack(0), 1, &[]),
    sc(Stat::Attack(1), 1, &[]),
    sc(Stat::Defence(0), 1, &[]),
    sc(Stat::Defence(1), 1, &[]),
];

/// The effect of move `id`, or `None` for a move whose handler is not ported by ID.
#[must_use]
pub(crate) fn effect_of(id: u16) -> Option<Effect> {
    match id {
        id if DAMAGING.contains(&id) || matches!(id, RAZOR_LEAF | VINE_WHIP | SOLARBEAM) => {
            Some(Effect::Damage { arg8: ARG8 })
        }
        STRUGGLE => Some(Effect::Struggle),
        WITHDRAW | HARDEN | DEFENSE_CURL => Some(Effect::SelfStages(WITHDRAW_CHANGE)),
        SHARPEN | MEDITATE | HOWL => Some(Effect::SelfStages(ATK_UP_1)),
        SWORDS_DANCE => Some(Effect::SelfStages(ATK_UP_2)),
        IRON_DEFENSE | BARRIER | ACID_ARMOR => Some(Effect::SelfStages(DEF_UP_2)),
        TAIL_GLOW => Some(Effect::SelfStages(SPA_UP_2)),
        AMNESIA => Some(Effect::SelfStages(SPD_UP_2)),
        CALM_MIND => Some(Effect::SelfStages(CALM_MIND_CHANGE)),
        BULK_UP => Some(Effect::SelfStages(BULK_UP_CHANGE)),
        DOUBLE_TEAM | MINIMIZE => Some(Effect::SelfStages(EVASION_UP_1)),
        GROWL => Some(Effect::Stages(GROWL_CHANGE)),
        CHARM | FEATHERDANCE => Some(Effect::Stages(ATK_DOWN_2)),
        LEER | TAIL_WHIP => Some(Effect::Stages(DEFENCE_DOWN)),
        SCREECH => Some(Effect::Stages(DEF_DOWN_2)),
        FAKE_TEARS | METAL_SOUND => Some(Effect::Stages(SPD_DOWN_2)),
        SAND_ATTACK | FLASH | KINESIS => Some(Effect::Stages(ACCURACY_DOWN)),
        SWEET_SCENT => Some(Effect::Stages(EVASION_DOWN_1)),
        HELPING_HAND => Some(Effect::Stages(HELPING_HAND_CHANGE)),
        ABSORB | MEGA_DRAIN | GIGA_DRAIN | LEECH_LIFE => Some(Effect::Absorb),
        LOW_KICK => Some(Effect::LowKick),
        WATER_SPORT => Some(Effect::Sport(Sport::Water)),
        MUD_SPORT => Some(Effect::Sport(Sport::Mud)),
        SUNNY_DAY => Some(Effect::SetWeather(weather::SUNNY)),
        RAIN_DANCE => Some(Effect::SetWeather(weather::RAIN)),
        SANDSTORM => Some(Effect::SetWeather(weather::SANDSTORM)),
        HAIL => Some(Effect::SetWeather(weather::HAIL)),
        DOUBLE_KICK | BONEMERANG | TWINEEDLE => Some(Effect::MultiHit { min: 2, max: 2 }),
        DOUBLESLAP | BULLET_SEED | BARRAGE | ARM_THRUST | ICICLE_SPEAR | SPIKE_CANNON
        | BONE_RUSH | PIN_MISSILE | FURY_ATTACK | FURY_SWIPES | COMET_PUNCH | ROCK_BLAST => {
            Some(Effect::MultiHit { min: 2, max: 5 })
        }
        DRAGON_RAGE => Some(Effect::FixedDamage(FixedDamage::Flat(40))),
        SONICBOOM => Some(Effect::FixedDamage(FixedDamage::Flat(20))),
        VACUUM_CUT => Some(Effect::FixedDamage(FixedDamage::Flat(18))),
        SEISMIC_TOSS | NIGHT_SHADE => Some(Effect::FixedDamage(FixedDamage::UserLevel)),
        SUPER_FANG => Some(Effect::FixedDamage(FixedDamage::HalfTargetHp)),
        ENDEAVOR => Some(Effect::FixedDamage(FixedDamage::Endeavor)),
        TAKE_DOWN | SUBMISSION => Some(Effect::Recoil { denom: 4 }),
        DOUBLE_EDGE | VOLT_TACKLE => Some(Effect::Recoil { denom: 3 }),
        RECOVER | SLACK_OFF | SOFTBOILED | MILK_DRINK => Some(Effect::Heal(HealKind::HalfMaxHp)),
        SYNTHESIS | MORNING_SUN | MOONLIGHT => Some(Effect::Heal(HealKind::WeatherScaled)),
        REST => Some(Effect::Heal(HealKind::Rest)),
        REFRESH | AROMATHERAPY | HEAL_BELL => Some(Effect::CureAll),
        TELEPORT | WARP => Some(Effect::Warp),
        WHIRLWIND | ROAR | BLOWBACK => Some(Effect::Blowback),
        THUNDERSHOCK | THUNDERBOLT | THUNDER | THUNDERPUNCH => Some(Effect::DamageInflict {
            chance: 10,
            inflict: Inflict::Paralysis,
        }),
        LICK | SPARK | BODY_SLAM | DRAGONBREATH => Some(Effect::DamageInflict {
            chance: 30,
            inflict: Inflict::Paralysis,
        }),
        EMBER | FLAMETHROWER | FIRE_BLAST | FLAME_WHEEL | FIRE_PUNCH | SACRED_FIRE => {
            Some(Effect::DamageInflict {
                chance: 10,
                inflict: Inflict::Burn,
            })
        }
        POWDER_SNOW | BLIZZARD | ICE_PUNCH | ICE_BEAM => Some(Effect::DamageInflict {
            chance: 10,
            inflict: Inflict::Freeze,
        }),
        POISON_STING | SLUDGE | SLUDGE_BOMB => Some(Effect::DamageInflict {
            chance: 30,
            inflict: Inflict::Poison,
        }),
        BUBBLE => Some(Effect::DamageInflict {
            chance: 10,
            inflict: Inflict::SpeedDown,
        }),
        ROCK_TOMB | MUD_SHOT | ICY_WIND => Some(Effect::DamageInflict {
            chance: 100,
            inflict: Inflict::SpeedDown,
        }),
        BITE => Some(Effect::DamageInflict {
            chance: 20,
            inflict: Inflict::Flinch,
        }),
        ROCK_SLIDE | ASTONISH | EXTRASENSORY | HEADBUTT | STOMP | BONE_SLAP | NEEDLE_ARM
        | BONE_CLUB => Some(Effect::DamageInflict {
            chance: 30,
            inflict: Inflict::Flinch,
        }),
        OVERHEAT => Some(Effect::DamageStage {
            chance: 100,
            changes: SPA_DOWN_2,
            on_user: true,
        }),
        AURORA_BEAM => Some(Effect::DamageStage {
            chance: 10,
            changes: ATK_DOWN_1,
            on_user: false,
        }),
        CRUNCH | SHADOW_BALL => Some(Effect::DamageStage {
            chance: 20,
            changes: SPD_DOWN_1,
            on_user: false,
        }),
        PSYCHIC | ACID => Some(Effect::DamageStage {
            chance: 10,
            changes: SPD_DOWN_1,
            on_user: false,
        }),
        SILVER_WIND | ANCIENTPOWER => Some(Effect::DamageStage {
            chance: 10,
            changes: OMNI_UP_1,
            on_user: true,
        }),
        THUNDER_WAVE | DISABLE | STUN_SPORE | GLARE => Some(Effect::Inflict(Inflict::Paralysis)),
        HYPNOSIS | LOVELY_KISS | SING | SLEEP_POWDER | GRASSWHISTLE | SPORE => {
            Some(Effect::Inflict(Inflict::Sleep))
        }
        CONFUSE_RAY | SUPERSONIC | SWEET_KISS | TEETER_DANCE | TOTTER => {
            Some(Effect::Inflict(Inflict::Confuse))
        }
        WILL_O_WISP => Some(Effect::Inflict(Inflict::Burn)),
        POISON_GAS | POISONPOWDER => Some(Effect::Inflict(Inflict::Poison)),
        TOXIC => Some(Effect::Inflict(Inflict::BadlyPoison)),
        SAFEGUARD => Some(Effect::Inflict(Inflict::Safeguard)),
        PETRIFY => Some(Effect::Inflict(Inflict::Petrify)),
        NO_MOVE_ORB => Some(Effect::Inflict(Inflict::Muzzle)),
        INVISIFY => Some(Effect::Inflict(Inflict::Invisible)),
        SHOCKER => Some(Effect::Inflict(Inflict::Terrify)),
        MOBILE_ORB => Some(Effect::Inflict(Inflict::Mobile)),
        ODOR_SLEUTH | FORESIGHT => Some(Effect::Inflict(Inflict::Expose)),
        STRING_SHOT | SCARY_FACE | COTTON_SPORE => Some(Effect::Inflict(Inflict::SpeedDown)),
        AGILITY | TAILWIND => Some(Effect::Inflict(Inflict::SpeedUp)),
        SMOKESCREEN => Some(Effect::Inflict(Inflict::Whiffer)),
        FOCUS_ENERGY => Some(Effect::Inflict(Inflict::FocusEnergy)),
        RAGE => Some(Effect::Inflict(Inflict::Enraged)),
        LEECH_SEED => Some(Effect::Inflict(Inflict::LeechSeed)),
        _ => None,
    }
}

/// Resolves the effect of `mv`: explicit handler in [`effect_of`], or a standard damaging
/// / multi-hit effect for any non-zero ROM move with positive `base_power`.
#[must_use]
pub(crate) fn effect_for_move(mv: &Move) -> Option<Effect> {
    if let Some(effect) = effect_of(mv.id) {
        return Some(effect);
    }
    if mv.id != 0 && mv.base_power > 0 {
        if mv.chained_hits > 1 {
            return Some(Effect::MultiHit {
                min: 2,
                max: mv.chained_hits,
            });
        }
        return Some(Effect::Damage { arg8: ARG8 });
    }
    None
}

/// Applies `changes` to `info` in order. Each stage moves by its change and is kept in 0 to 20.
/// A change is skipped when `info` has one of its `blocked_by` abilities.
pub(crate) fn change_stages(info: &mut EntityInfo, changes: &[StageChange], held: Item) {
    for change in changes {
        if change.blocked_by.iter().any(|&id| info.has_ability(id))
            || change.blocked_by_held.iter().any(|&id| held.holds(id))
        {
            continue;
        }
        let stage = match change.stat {
            Stat::Attack(split) => info.offensive_stages.get_mut(split),
            Stat::Defence(split) => info.defensive_stages.get_mut(split),
            Stat::Accuracy => Some(&mut info.accuracy_stage),
            Stat::Evasion => Some(&mut info.evasion_stage),
        };
        if let Some(stage) = stage {
            *stage = stage.saturating_add(change.stages).clamp(0, LAST_STAGE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::CombatData;
    use crate::combat::tests::{battle_with, leader_pp, table, tables, wild_hp};
    use crate::command::{Command, Direction, Outcome};
    use crate::rng::DungeonRng;
    use crate::state::{GameState, Monster};
    use crate::targeting::Slot;
    use rescue_data::moves::Move;

    /// A move row for the tests: no critical odds, 10 PP, targeting 0 (the monster on the facing
    /// tile). Its accuracy is the one the test passes.
    fn stat_move(id: u16, accuracy: [u8; 3]) -> Move {
        crate::combat::tests::move_of(id, 0, 0, accuracy, 0)
    }

    /// The rng after one `DungeonRandInt(100)` from `rng`: the one draw of a slot-0 hit check.
    fn after_one_draw(rng: &DungeonRng) -> DungeonRng {
        let mut r = *rng;
        r.int(100);
        r
    }

    /// The handler of `mv` on `target`, without the leader's turn, so the draws are the
    /// handler's alone. Returns whether the use defeated the leader.
    fn use_on(g: &mut GameState, mv: &Move, effect: &Effect, target: Slot) -> bool {
        use_on_weighed(g, mv, effect, target, &[])
    }

    /// [`use_on`] with the species weights `weights` in the data (Low Kick's `arg8`).
    fn use_on_weighed(
        g: &mut GameState,
        mv: &Move,
        effect: &Effect,
        target: Slot,
        weights: &[u16],
    ) -> bool {
        let t = tables();
        let moves = table(std::slice::from_ref(mv));
        let data = CombatData {
            tables: &t,
            moves: &moves,
            exp_yields: &[],
            weights,
            levels: &[],
        };
        g.dungeon_mut().unwrap().strike(
            crate::targeting::Slot::Team(0),
            0,
            &[target],
            mv,
            effect,
            &data,
        )
    }

    /// The wild monster's stages: (offensive, defensive, accuracy).
    fn wild_stages(g: &GameState) -> ([i16; 2], [i16; 2], i16) {
        let w = &g.dungeon().unwrap().wild()[0].info;
        (w.offensive_stages, w.defensive_stages, w.accuracy_stage)
    }

    /// Runs the handler of `id` on the wild monster with hit check `accuracy`, and checks the
    /// draws: one value, always (the dispatch's slot-0 check, which no handler here repeats).
    fn run_on_wild(id: u16, accuracy: [u8; 3]) -> (GameState, DungeonRng) {
        let mv = stat_move(id, accuracy);
        let effect = effect_of(id).unwrap();
        let mut g = battle_with(&mv);
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &effect, Slot::Wild(0));
        (g, before)
    }

    /// Runs the handler of `id` on the wild monster, with its abilities set to `abilities` and a
    /// hit check of 100. Returns the state and the rng before the use.
    fn run_on_wild_with_abilities(id: u16, abilities: [u8; 2]) -> (GameState, DungeonRng) {
        let mv = stat_move(id, [100; 3]);
        let effect = effect_of(id).unwrap();
        let mut g = battle_with(&mv);
        g.dungeon_mut().unwrap().wild[0].info.abilities = abilities;
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &effect, Slot::Wild(0));
        (g, before)
    }

    #[test]
    fn growl_hit_lowers_the_target_attack_stage_on_split_0_and_draws_one_value() {
        let (g, before) = run_on_wild(GROWL, [100; 3]);
        assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
        assert_eq!(wild_stages(&g), ([9, 10], [10, 10], 10));
        assert_eq!(wild_hp(&g), 100);
    }

    #[test]
    fn growl_miss_at_the_dispatch_changes_nothing_and_draws_one_value() {
        let (g, before) = run_on_wild(GROWL, [0; 3]);
        assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
        assert_eq!(wild_stages(&g), ([10, 10], [10, 10], 10));
    }

    #[test]
    fn growl_is_blocked_by_abilities_0x0f_0x18_and_0x09_and_still_draws_one_value() {
        for ability in [0x0F, 0x18, 0x09] {
            let (g, before) = run_on_wild_with_abilities(GROWL, [0, ability]);
            assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
            assert_eq!(
                wild_stages(&g),
                ([10, 10], [10, 10], 10),
                "ability {ability:#04X}"
            );
        }
    }

    #[test]
    fn leer_is_blocked_by_abilities_0x0f_and_0x18_and_still_draws_one_value() {
        for ability in [0x0F, 0x18] {
            let (g, before) = run_on_wild_with_abilities(LEER, [ability, 0]);
            assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
            assert_eq!(
                wild_stages(&g),
                ([10, 10], [10, 10], 10),
                "ability {ability:#04X}"
            );
        }
    }

    #[test]
    fn sand_attack_is_blocked_by_abilities_0x0f_0x18_and_0x1e_and_still_draws_one_value() {
        for ability in [0x0F, 0x18, 0x1E] {
            let (g, before) = run_on_wild_with_abilities(SAND_ATTACK, [0, ability]);
            assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
            assert_eq!(
                wild_stages(&g),
                ([10, 10], [10, 10], 10),
                "ability {ability:#04X}"
            );
        }
    }

    #[test]
    fn each_block_applies_only_to_the_stage_change_it_is_listed_for() {
        // 0x1E stops the accuracy change only, so Growl still lowers the attack stage.
        let (g, _) = run_on_wild_with_abilities(GROWL, [0x1E, 0]);
        assert_eq!(wild_stages(&g), ([9, 10], [10, 10], 10));
        // 0x09 stops the attack change only, so Leer and Sand-Attack still take effect.
        let (g, _) = run_on_wild_with_abilities(LEER, [0x09, 0]);
        assert_eq!(wild_stages(&g), ([10, 10], [9, 10], 10));
        let (g, _) = run_on_wild_with_abilities(SAND_ATTACK, [0x09, 0]);
        assert_eq!(wild_stages(&g), ([10, 10], [10, 10], 9));
    }

    #[test]
    fn helping_hand_is_not_blocked_by_the_lowering_abilities() {
        let mv = stat_move(HELPING_HAND, [100; 3]);
        let effect = effect_of(HELPING_HAND).unwrap();
        let mut g = battle_with(&mv);
        let mut partner = Monster {
            pos: (6, 5),
            visible: true,
            info: g.dungeon().unwrap().team()[0].info.clone(),
        };
        partner.info.abilities = [0x0F, 0x18];
        g.dungeon_mut().unwrap().team.push(partner);
        use_on(&mut g, &mv, &effect, Slot::Team(1));
        assert_eq!(
            g.dungeon().unwrap().team()[1].info.offensive_stages,
            [11, 11]
        );
    }

    #[test]
    fn a_stage_at_the_bottom_stays_at_0() {
        let g = battle_with(&stat_move(GROWL, [100; 3]));
        let mut info = g.dungeon().unwrap().wild()[0].info.clone();
        info.offensive_stages = [0, 10];
        change_stages(&mut info, GROWL_CHANGE, Item::default());
        assert_eq!(info.offensive_stages, [0, 10]);
    }

    #[test]
    fn leer_and_tail_whip_share_one_handler_that_lowers_the_defence_stage() {
        assert_eq!(effect_of(LEER), effect_of(TAIL_WHIP));
        for id in [LEER, TAIL_WHIP] {
            let (g, before) = run_on_wild(id, [100; 3]);
            assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
            assert_eq!(wild_stages(&g), ([10, 10], [9, 10], 10), "move {id:#05X}");
        }
    }

    #[test]
    fn leer_miss_at_the_dispatch_changes_nothing() {
        let (g, _) = run_on_wild(LEER, [0; 3]);
        assert_eq!(wild_stages(&g), ([10, 10], [10, 10], 10));
    }

    #[test]
    fn sand_attack_hit_lowers_the_target_accuracy_stage_and_draws_one_value() {
        let (g, before) = run_on_wild(SAND_ATTACK, [100; 3]);
        assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
        assert_eq!(wild_stages(&g), ([10, 10], [10, 10], 9));
    }

    #[test]
    fn helping_hand_raises_both_attack_splits_of_the_ally_and_not_the_user() {
        let mv = stat_move(HELPING_HAND, [100; 3]);
        let effect = effect_of(HELPING_HAND).unwrap();
        let mut g = battle_with(&mv);
        // A partner on the tile in front of the leader's team member.
        let partner = Monster {
            pos: (6, 5),
            visible: true,
            info: g.dungeon().unwrap().team()[0].info.clone(),
        };
        g.dungeon_mut().unwrap().team.push(partner);
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &effect, Slot::Team(1));
        assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
        let d = g.dungeon().unwrap();
        assert_eq!(d.team()[1].info.offensive_stages, [11, 11]);
        assert_eq!(d.team()[1].info.defensive_stages, [10, 10]);
        assert_eq!(d.team()[0].info.offensive_stages, [10, 10]);
    }

    #[test]
    fn a_stage_change_is_kept_within_the_table() {
        let mut info = battle_with(&stat_move(SAND_ATTACK, [100; 3]))
            .dungeon()
            .unwrap()
            .wild()[0]
            .info
            .clone();
        info.accuracy_stage = 20;
        change_stages(
            &mut info,
            &[StageChange {
                stat: Stat::Accuracy,
                stages: 3,
                blocked_by: &[],
                blocked_by_held: &[],
            }],
            Item::default(),
        );
        assert_eq!(info.accuracy_stage, 20);
    }

    #[test]
    fn a_twist_band_on_the_target_blocks_growl_only_while_it_is_not_sticky() {
        let g = battle_with(&stat_move(GROWL, [100; 3]));
        let base = g.dungeon().unwrap().wild()[0].info.clone();
        let band = |flags| Item {
            flags,
            qty: 1,
            id: items::TWIST_BAND,
        };
        let mut info = base.clone();
        change_stages(&mut info, GROWL_CHANGE, band(items::FLAG_EXISTS));
        assert_eq!(info.offensive_stages, base.offensive_stages, "blocked");
        let mut info = base.clone();
        change_stages(
            &mut info,
            GROWL_CHANGE,
            band(items::FLAG_EXISTS | items::FLAG_STICKY),
        );
        assert_ne!(
            info.offensive_stages, base.offensive_stages,
            "a sticky band does not block"
        );
        // Leer's change has no held-item block.
        let mut info = base.clone();
        change_stages(&mut info, DEFENCE_DOWN, band(items::FLAG_EXISTS));
        assert_ne!(info.defensive_stages, base.defensive_stages);
    }

    #[test]
    fn a_use_of_growl_takes_its_pp_on_a_hit_and_on_a_miss() {
        for (accuracy, expect_stage) in [([100u8; 3], 9i16), ([0u8; 3], 10i16)] {
            let mv = stat_move(GROWL, accuracy);
            let t = tables();
            let moves = table(std::slice::from_ref(&mv));
            let data = CombatData {
                tables: &t,
                moves: &moves,
                exp_yields: &[],
                weights: &[],
                levels: &[],
            };
            let mut g = battle_with(&mv);
            let before_pp = leader_pp(&g);
            let outcome = g.step_with(
                Command::UseMove {
                    slot: 0,
                    direction: Some(Direction::Right),
                },
                &data,
            );
            assert_eq!(outcome, Outcome::Applied);
            assert_eq!(leader_pp(&g), before_pp - 1);
            assert_eq!(wild_stages(&g).0[0], expect_stage);
        }
    }

    #[test]
    fn the_status_moves_of_the_first_dungeon_have_a_handler() {
        for id in [
            THUNDERSHOCK,
            THUNDER_WAVE,
            DISABLE,
            EMBER,
            HYPNOSIS,
            BITE,
            SMOKESCREEN,
            FOCUS_ENERGY,
            RAGE,
            LEECH_SEED,
            BUBBLE,
        ] {
            assert!(effect_of(id).is_some(), "move {id:#05X}");
        }
        // The damaging moves of the leader are ported.
        assert_eq!(effect_of(0x09A), Some(Effect::Damage { arg8: ARG8 }));
        assert_eq!(effect_of(0x104), Some(Effect::Damage { arg8: ARG8 }));
    }

    /// The wild monster's HP and the rng after one use of `id` on it, with power 40, physical
    /// type 1 and hit check `accuracy`. Tackle's use is the reference for the damaging path.
    fn damage_use(id: u16, accuracy: u8) -> (i16, DungeonRng) {
        let mv = move_of_power(id, [accuracy; 3]);
        let effect = effect_of(id).unwrap();
        let mut g = battle_with(&mv);
        use_on(&mut g, &mv, &effect, Slot::Wild(0));
        (wild_hp(&g), *g.dungeon().unwrap().rng())
    }

    fn move_of_power(id: u16, accuracy: [u8; 3]) -> Move {
        crate::combat::tests::move_of(id, 40, 1, accuracy, 0)
    }

    #[test]
    fn razor_leaf_is_the_damaging_path_with_arg8_one_and_one_draw_on_a_miss() {
        assert_eq!(effect_of(RAZOR_LEAF), Some(Effect::Damage { arg8: ARG8 }));
        // A hit does what Tackle does with the same power, type and accuracy: same HP, same rng.
        let (hp, rng) = damage_use(RAZOR_LEAF, 100);
        assert_eq!((hp, rng), damage_use(0x09A, 100));
        assert!(hp < 100);
        // A slot-0 miss stops after its one draw: no damage, one value drawn.
        let (hp, rng) = damage_use(RAZOR_LEAF, 0);
        assert_eq!(hp, 100);
        let before = {
            let mv = move_of_power(RAZOR_LEAF, [0; 3]);
            *battle_with(&mv).dungeon().unwrap().rng()
        };
        assert_eq!(rng, after_one_draw(&before));
    }

    #[test]
    fn struggle_is_the_damaging_path_at_arg8_one_then_a_recoil_of_a_quarter_of_max_hp() {
        assert_eq!(effect_of(STRUGGLE), Some(Effect::Struggle));
        // The target loses what Tackle takes at arg8 1.0 (same power, type and checks), and the
        // same draws are taken; the leader takes max HP / 4 (100 / 4 = 25) after the hit.
        let mv = move_of_power(STRUGGLE, [100; 3]);
        let effect = effect_of(STRUGGLE).unwrap();
        let mut g = battle_with(&mv);
        use_on(&mut g, &mv, &effect, Slot::Wild(0));
        assert_eq!(
            (wild_hp(&g), *g.dungeon().unwrap().rng()),
            damage_use(0x09A, 100)
        );
        assert!(wild_hp(&g) < 100);
        assert_eq!(g.dungeon().unwrap().team()[0].info.hp, 75);
    }

    #[test]
    fn struggle_second_check_miss_deals_nothing_and_takes_no_recoil() {
        // Accuracy 100 on the first check, 0 on the second: the first hits and the second misses.
        let mut mv = move_of_power(STRUGGLE, [100; 3]);
        mv.accuracy = [100, 0, 100];
        let effect = effect_of(STRUGGLE).unwrap();
        let mut g = battle_with(&mv);
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &effect, Slot::Wild(0));
        let d = g.dungeon().unwrap();
        assert_eq!(wild_hp(&g), 100);
        assert_eq!(d.team()[0].info.hp, 100);
        // Five draws: the slot-0 check, the three CalcDamage draws, then the slot-1 check.
        let mut expect = before;
        expect.int(100);
        expect.int(100);
        expect.int(100);
        expect.int(0x4000);
        expect.int(100);
        assert_eq!(d.rng(), &expect);
    }

    #[test]
    fn struggle_recoil_is_at_least_one_and_a_recoil_that_takes_the_leader_to_0_is_a_defeat() {
        // Max HP 3: a quarter is 0, so the recoil is the minimum of 1.
        let mv = move_of_power(STRUGGLE, [100; 3]);
        let effect = effect_of(STRUGGLE).unwrap();
        let mut g = battle_with(&mv);
        g.dungeon_mut().unwrap().team[0].info.max_hp = 3;
        g.dungeon_mut().unwrap().team[0].info.hp = 2;
        assert!(!use_on(&mut g, &mv, &effect, Slot::Wild(0)));
        assert_eq!(g.dungeon().unwrap().team()[0].info.hp, 1);
        // At 1 HP the recoil takes the leader to 0: the use reports the leader's defeat.
        let mut g = battle_with(&mv);
        g.dungeon_mut().unwrap().team[0].info.max_hp = 3;
        g.dungeon_mut().unwrap().team[0].info.hp = 1;
        assert!(use_on(&mut g, &mv, &effect, Slot::Wild(0)));
        assert_eq!(g.dungeon().unwrap().team()[0].info.hp, 0);
    }

    #[test]
    fn absorb_is_the_damaging_path_then_the_user_heals_half_the_damage_at_least_one() {
        assert_eq!(effect_of(ABSORB), Some(Effect::Absorb));
        // The target loses what Tackle would take (same power, type and checks), and the same
        // draws are taken: the heal draws nothing.
        let mv = move_of_power(ABSORB, [100; 3]);
        let effect = effect_of(ABSORB).unwrap();
        let mut g = battle_with(&mv);
        g.dungeon_mut().unwrap().team[0].info.hp = 50;
        use_on(&mut g, &mv, &effect, Slot::Wild(0));
        let dealt = 100 - wild_hp(&g);
        assert!(dealt > 0);
        let d = g.dungeon().unwrap();
        assert_eq!(d.team()[0].info.hp, 50 + (dealt / 2).max(1));
        assert_eq!(d.rng(), &damage_use(0x09A, 100).1);
        // A heal stops at the leader's max HP.
        let mut g = battle_with(&mv);
        g.dungeon_mut().unwrap().team[0].info.hp = 99;
        use_on(&mut g, &mv, &effect, Slot::Wild(0));
        assert_eq!(g.dungeon().unwrap().team()[0].info.hp, 100);
        // A slot-0 miss takes one draw and heals nothing.
        let mv = move_of_power(ABSORB, [0; 3]);
        let mut g = battle_with(&mv);
        g.dungeon_mut().unwrap().team[0].info.hp = 50;
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &effect, Slot::Wild(0));
        assert_eq!(g.dungeon().unwrap().team()[0].info.hp, 50);
        assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
    }

    #[test]
    fn absorb_on_a_liquid_ooze_target_damages_user() {
        let mv = move_of_power(ABSORB, [100; 3]);
        let t = tables();
        let moves = table(std::slice::from_ref(&mv));
        let data = CombatData {
            tables: &t,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let mut g = battle_with(&mv);
        g.dungeon_mut().unwrap().wild[0].info.abilities = [0x3A, 0];
        let outcome = g.step_with(
            Command::UseMove {
                slot: 0,
                direction: Some(Direction::Right),
            },
            &data,
        );
        assert_eq!(outcome, Outcome::Applied);
        let dealt = 100 - wild_hp(&g);
        assert!(dealt > 0);
        let expected_user_hp = 100 - (i32::from(dealt) / 2).max(1);
        assert_eq!(
            i32::from(g.dungeon().unwrap().team()[0].info.hp),
            expected_user_hp
        );
    }

    #[test]
    fn vine_whip_is_the_damaging_path_with_arg8_one_and_one_draw_on_a_miss() {
        assert_eq!(effect_of(VINE_WHIP), Some(Effect::Damage { arg8: ARG8 }));
        let (hp, rng) = damage_use(VINE_WHIP, 100);
        assert_eq!((hp, rng), damage_use(0x09A, 100));
        assert!(hp < 100);
        let (hp, rng) = damage_use(VINE_WHIP, 0);
        assert_eq!(hp, 100);
        let before = {
            let mv = move_of_power(VINE_WHIP, [0; 3]);
            *battle_with(&mv).dungeon().unwrap().rng()
        };
        assert_eq!(rng, after_one_draw(&before));
    }

    /// The weights table with `weight` at species `species` and 0 elsewhere.
    fn weights_with(species: usize, weight: u16) -> Vec<u16> {
        let mut w = vec![0u16; species + 1];
        w[species] = weight;
        w
    }

    #[test]
    fn low_kick_hit_is_the_damaging_path_with_the_target_species_weight_as_arg8() {
        assert_eq!(effect_of(LOW_KICK), Some(Effect::LowKick));
        let mv = move_of_power(LOW_KICK, [100; 3]);
        let weights = weights_with(5, 0x180);
        // The reference: the damaging path with `arg8` equal to the weight.
        let mut reference = battle_with(&mv);
        reference.dungeon_mut().unwrap().wild[0].info.species = 5;
        reference.dungeon_mut().unwrap().wild[0]
            .info
            .apparent_species = 5;
        use_on(
            &mut reference,
            &mv,
            &Effect::Damage { arg8: 0x180 },
            Slot::Wild(0),
        );
        let mut g = battle_with(&mv);
        g.dungeon_mut().unwrap().wild[0].info.species = 5;
        g.dungeon_mut().unwrap().wild[0].info.apparent_species = 5;
        use_on_weighed(&mut g, &mv, &Effect::LowKick, Slot::Wild(0), &weights);
        assert!(wild_hp(&g) < 100);
        assert_eq!(wild_hp(&g), wild_hp(&reference));
        assert_eq!(
            g.dungeon().unwrap().rng(),
            reference.dungeon().unwrap().rng()
        );
    }

    #[test]
    fn low_kick_miss_at_the_dispatch_draws_one_value_and_deals_nothing() {
        let mv = move_of_power(LOW_KICK, [0; 3]);
        let mut g = battle_with(&mv);
        g.dungeon_mut().unwrap().wild[0].info.species = 5;
        g.dungeon_mut().unwrap().wild[0].info.apparent_species = 5;
        let before = *g.dungeon().unwrap().rng();
        use_on_weighed(
            &mut g,
            &mv,
            &Effect::LowKick,
            Slot::Wild(0),
            &weights_with(5, 0x180),
        );
        assert_eq!(wild_hp(&g), 100);
        assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
    }

    #[test]
    fn low_kick_is_refused_before_any_draw_when_the_species_has_no_weight() {
        let mv = move_of_power(LOW_KICK, [100; 3]);
        let t = tables();
        let moves = table(std::slice::from_ref(&mv));
        let data = CombatData {
            tables: &t,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let mut g = battle_with(&mv);
        g.dungeon_mut().unwrap().wild[0].info.species = 5;
        g.dungeon_mut().unwrap().wild[0].info.apparent_species = 5;
        let before = *g.dungeon().unwrap().rng();
        let outcome = g.step_with(
            Command::UseMove {
                slot: 0,
                direction: Some(Direction::Right),
            },
            &data,
        );
        assert_eq!(outcome, Outcome::NotModelled);
        assert_eq!(g.dungeon().unwrap().rng(), &before);
        assert_eq!(wild_hp(&g), 100);
    }

    #[test]
    fn withdraw_raises_the_users_defence_stage_and_always_hits_the_user_after_one_draw() {
        assert_eq!(
            effect_of(WITHDRAW),
            Some(Effect::SelfStages(WITHDRAW_CHANGE))
        );
        // Accuracy 0 would miss a foe; on the user the check hits after its one draw, and the
        // stage goes up one with no block check.
        let mv = stat_move(WITHDRAW, [0; 3]);
        let effect = effect_of(WITHDRAW).unwrap();
        let mut g = battle_with(&mv);
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &effect, Slot::Team(0));
        let d = g.dungeon().unwrap();
        assert_eq!(d.rng(), &after_one_draw(&before));
        assert_eq!(d.team()[0].info.defensive_stages, [11, 10]);
        assert_eq!(d.team()[0].info.offensive_stages, [10, 10]);
        assert_eq!(wild_hp(&g), 100);
    }

    #[test]
    fn withdraw_use_targets_the_user_and_takes_its_pp() {
        // The move row's targeting is the self class (`0x73`), as read from the dump (#421).
        let mut mv = stat_move(WITHDRAW, [125; 3]);
        mv.targeting = [0x73, 0x0];
        let t = tables();
        let moves = table(std::slice::from_ref(&mv));
        let data = CombatData {
            tables: &t,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let mut g = battle_with(&mv);
        let before_pp = leader_pp(&g);
        let outcome = g.step_with(
            Command::UseMove {
                slot: 0,
                direction: Some(Direction::Right),
            },
            &data,
        );
        assert_eq!(outcome, Outcome::Applied);
        assert_eq!(leader_pp(&g), before_pp - 1);
        assert_eq!(
            g.dungeon().unwrap().team()[0].info.defensive_stages,
            [11, 10]
        );
    }

    #[test]
    fn water_sport_sets_the_water_counter_from_one_range_draw_and_changes_nothing_else() {
        assert_eq!(effect_of(WATER_SPORT), Some(Effect::Sport(Sport::Water)));
        // Accuracy 125 forces the slot-0 check; the handler then draws the turns once.
        let mv = move_of_power(WATER_SPORT, [125; 3]);
        let effect = effect_of(WATER_SPORT).unwrap();
        let mut g = battle_with(&mv);
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &effect, Slot::Team(0));
        let mut expect = before;
        expect.int(100);
        let turns = expect.range(SPORT_TURNS.0, SPORT_TURNS.1);
        let d = g.dungeon().unwrap();
        assert_eq!(d.rng(), &expect);
        assert_eq!(i32::from(d.water_sport), turns);
        assert!((10..=11).contains(&turns));
        assert_eq!(d.mud_sport, 0);
        assert_eq!(wild_hp(&g), 100);
        assert_eq!(d.team()[0].info.offensive_stages, [10, 10]);
    }

    #[test]
    fn mud_sport_sets_the_mud_counter_and_a_slot_0_miss_sets_nothing() {
        assert_eq!(effect_of(MUD_SPORT), Some(Effect::Sport(Sport::Mud)));
        let mv = move_of_power(MUD_SPORT, [125; 3]);
        let mut g = battle_with(&mv);
        use_on(&mut g, &mv, &Effect::Sport(Sport::Mud), Slot::Team(0));
        let d = g.dungeon().unwrap();
        assert!((10..=11).contains(&d.mud_sport));
        assert_eq!(d.water_sport, 0);
        // A miss stops after the slot-0 draw: no counter, one value drawn.
        let mv = move_of_power(MUD_SPORT, [0; 3]);
        let mut g = battle_with(&mv);
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &Effect::Sport(Sport::Mud), Slot::Team(0));
        assert_eq!(g.dungeon().unwrap().mud_sport, 0);
        assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
    }

    #[test]
    fn a_sport_use_takes_its_pp_and_its_user_is_its_only_target() {
        // The move row's targeting: the executor's self class (`0x73`), then the room area.
        let mut mv = move_of_power(WATER_SPORT, [125; 3]);
        mv.targeting = [0x73, 0x30];
        let t = tables();
        let moves = table(std::slice::from_ref(&mv));
        let data = CombatData {
            tables: &t,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let mut g = battle_with(&mv);
        let before_pp = leader_pp(&g);
        let outcome = g.step_with(
            Command::UseMove {
                slot: 0,
                direction: Some(Direction::Right),
            },
            &data,
        );
        assert_eq!(outcome, Outcome::Applied);
        assert_eq!(leader_pp(&g), before_pp - 1);
        // 10 or 11 turns by the draw; the turn's own tick may already have taken one.
        assert!((9..=11).contains(&g.dungeon().unwrap().water_sport));
    }

    /// The rng after `n` draws (of any cap: each takes one step) from `rng`.
    fn after_draws(rng: &DungeonRng, n: usize) -> DungeonRng {
        let mut r = *rng;
        for _ in 0..n {
            r.int(1);
        }
        r
    }

    /// A battle for `mv` whose rng is the first seed whose draw number `index` (from 0) is below
    /// `chance` (`pass`) or not. The gate of a damaging hit is draw 5, after the hit's five.
    fn gated_battle(mv: &Move, chance: i32, pass: bool, index: usize) -> GameState {
        let mut g = battle_with(mv);
        for seed in 1..10_000u32 {
            let rng = DungeonRng::from_state(seed);
            let roll = after_draws(&rng, index).int(100);
            if (roll < chance) == pass {
                g.dungeon_mut().unwrap().rng = rng;
                return g;
            }
        }
        panic!("no seed");
    }

    fn wild_status(g: &GameState) -> crate::status::Status {
        g.dungeon().unwrap().wild()[0].info.status
    }

    fn damage_move(id: u16) -> Move {
        crate::combat::tests::move_of(id, 40, 1, [100; 3], 0)
    }

    #[test]
    fn thunder_wave_and_disable_paralyse_after_the_hit_check_and_one_draw() {
        for id in [THUNDER_WAVE, DISABLE] {
            let (g, before) = run_on_wild(id, [100; 3]);
            assert_eq!(g.dungeon().unwrap().rng(), &after_draws(&before, 2));
            let s = wild_status(&g);
            assert_eq!((s.burn_class, s.burn_turns), (crate::status::PARALYSIS, 2));
        }
        // A miss at the dispatch sets nothing and draws the check only.
        let (g, before) = run_on_wild(THUNDER_WAVE, [0; 3]);
        assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
        assert_eq!(wild_status(&g), Default::default());
    }

    #[test]
    fn the_four_gated_moves_draw_the_gate_after_the_hit_and_set_their_status_when_it_passes() {
        // (move, gate chance, draws of the setter, check on the wild monster)
        type Check = fn(&EntityInfo) -> bool;
        let cases: [(u16, i32, usize, Check); 4] = [
            (THUNDERSHOCK, 10, 1, |i| {
                (i.status.burn_class, i.status.burn_turns) == (4, 2)
            }),
            (EMBER, 10, 0, |i| {
                (i.status.burn_class, i.status.burn_turns) == (1, 128)
            }),
            (BITE, 20, 0, |i| {
                (i.status.cringe, i.status.cringe_turns) == (1, 2)
            }),
            (BUBBLE, 10, 1, |i| (7..=8).contains(&i.speed_down[0])),
        ];
        for (id, chance, setter_draws, check) in cases {
            let mv = damage_move(id);
            let effect = effect_of(id).unwrap();
            // Five draws of the hit, then the gate, then the setter's own.
            let mut g = gated_battle(&mv, chance, true, 5);
            let before = *g.dungeon().unwrap().rng();
            use_on(&mut g, &mv, &effect, Slot::Wild(0));
            assert_eq!(
                g.dungeon().unwrap().rng(),
                &after_draws(&before, 6 + setter_draws),
                "move {id:#05X}"
            );
            let w = &g.dungeon().unwrap().wild()[0].info;
            assert!(check(w), "move {id:#05X} passes its gate");
            assert!(wild_hp(&g) < 100);

            // A failed gate draws the gate and nothing more.
            let mut g = gated_battle(&mv, chance, false, 5);
            let before = *g.dungeon().unwrap().rng();
            use_on(&mut g, &mv, &effect, Slot::Wild(0));
            assert_eq!(g.dungeon().unwrap().rng(), &after_draws(&before, 6));
            assert_eq!(wild_status(&g), Default::default());
            assert_eq!(g.dungeon().unwrap().wild()[0].info.speed_down, [0; 5]);
        }
    }

    #[test]
    fn a_gated_move_that_misses_has_no_gate() {
        let mv = crate::combat::tests::move_of(THUNDERSHOCK, 40, 1, [0; 3], 0);
        let effect = effect_of(THUNDERSHOCK).unwrap();
        let mut g = battle_with(&mv);
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &effect, Slot::Wild(0));
        assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
    }

    #[test]
    fn a_hit_that_defeats_the_target_has_no_gate() {
        let mv = damage_move(THUNDERSHOCK);
        let effect = effect_of(THUNDERSHOCK).unwrap();
        let mut g = gated_battle(&mv, 10, true, 5);
        g.dungeon_mut().unwrap().wild[0].info.hp = 1;
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &effect, Slot::Wild(0));
        assert_eq!(g.dungeon().unwrap().rng(), &after_draws(&before, 5));
        assert!(g.dungeon().unwrap().wild().is_empty(), "the target fainted");
    }

    #[test]
    fn hypnosis_draws_the_roll_even_for_an_immune_target() {
        let (g, before) = run_on_wild(HYPNOSIS, [100; 3]);
        assert_eq!(g.dungeon().unwrap().rng(), &after_draws(&before, 2));
        let s = wild_status(&g);
        assert_eq!(s.sleep, 1);
        assert!((3..=6).contains(&s.sleep_turns));
        let (g, before) = run_on_wild_with_abilities(HYPNOSIS, [0x36, 0]);
        assert_eq!(g.dungeon().unwrap().rng(), &after_draws(&before, 2));
        assert_eq!(wild_status(&g).sleep, 0);
    }

    #[test]
    fn smokescreen_and_leech_seed_draw_one_value_after_the_check() {
        let (g, before) = run_on_wild(SMOKESCREEN, [100; 3]);
        assert_eq!(g.dungeon().unwrap().rng(), &after_draws(&before, 2));
        let s = wild_status(&g);
        assert_eq!(s.sure_shot, 2);
        assert!((2..=6).contains(&s.sure_shot_turns));
        let (g, before) = run_on_wild(LEECH_SEED, [100; 3]);
        assert_eq!(g.dungeon().unwrap().rng(), &after_draws(&before, 2));
        let s = wild_status(&g);
        assert_eq!(s.leech_seed, 1);
        assert!((11..=12).contains(&s.leech_turns));
        // A Grass target refuses the seed and the roll is never drawn.
        let mv = stat_move(LEECH_SEED, [100; 3]);
        let mut g = battle_with(&mv);
        g.dungeon_mut().unwrap().wild[0].info.types = [4, 0];
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &effect_of(LEECH_SEED).unwrap(), Slot::Wild(0));
        assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
        assert_eq!(wild_status(&g).leech_seed, 0);
    }

    #[test]
    fn focus_energy_and_rage_land_on_the_user() {
        for id in [FOCUS_ENERGY, RAGE] {
            let mv = stat_move(id, [125; 3]);
            let mut g = battle_with(&mv);
            let before = *g.dungeon().unwrap().rng();
            use_on(&mut g, &mv, &effect_of(id).unwrap(), Slot::Team(0));
            assert_eq!(g.dungeon().unwrap().rng(), &after_draws(&before, 2));
            let s = g.dungeon().unwrap().team()[0].info.status;
            if id == FOCUS_ENERGY {
                assert_eq!(s.sure_shot, 4);
                assert!((3..=4).contains(&s.sure_shot_turns));
            } else {
                assert_eq!(s.enraged, 0xC);
                assert!((5..=10).contains(&s.enraged_turns));
            }
            assert_eq!(wild_status(&g), Default::default());
        }
    }

    #[test]
    fn focus_energy_use_takes_the_turn_and_sets_the_users_status() {
        let mut mv = stat_move(FOCUS_ENERGY, [125; 3]);
        mv.targeting = [0x73, 0x0];
        let t = tables();
        let moves = table(std::slice::from_ref(&mv));
        let data = CombatData {
            tables: &t,
            moves: &moves,
            exp_yields: &[],
            weights: &[],
            levels: &[],
        };
        let mut g = battle_with(&mv);
        let outcome = g.step_with(
            Command::UseMove {
                slot: 0,
                direction: Some(Direction::Right),
            },
            &data,
        );
        assert_eq!(outcome, Outcome::Applied);
        assert_eq!(g.dungeon().unwrap().team()[0].info.status.sure_shot, 4);
        assert_eq!(leader_pp(&g), 9);
    }

    #[test]
    fn bubble_does_nothing_to_a_target_at_speed_stage_0() {
        // The wild base stage is 1, so one counter already takes it to 0.
        let mv = damage_move(BUBBLE);
        let effect = effect_of(BUBBLE).unwrap();
        let mut g = gated_battle(&mv, 10, true, 5);
        g.dungeon_mut().unwrap().wild[0].info.speed_down[0] = 5;
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &effect, Slot::Wild(0));
        assert_eq!(g.dungeon().unwrap().rng(), &after_draws(&before, 6));
        assert_eq!(
            g.dungeon().unwrap().wild()[0].info.speed_down,
            [5, 0, 0, 0, 0]
        );
    }

    #[test]
    fn a_whiffer_user_misses_after_the_slot_0_draw_and_a_focus_energy_user_always_crits() {
        let mv = damage_move(0x09A);
        let effect = effect_of(0x09A).unwrap();
        // Whiffer: the check draws, then misses whatever the accuracy.
        let mut g = battle_with(&mv);
        g.dungeon_mut().unwrap().team[0].info.status.sure_shot = 2;
        let before = *g.dungeon().unwrap().rng();
        use_on(&mut g, &mv, &effect, Slot::Wild(0));
        assert_eq!(g.dungeon().unwrap().rng(), &after_one_draw(&before));
        assert_eq!(wild_hp(&g), 100);
        // Focus Energy: the same five draws, a critical hit (odds 999) against none (odds 0).
        let mut plain = battle_with(&mv);
        use_on(&mut plain, &mv, &effect, Slot::Wild(0));
        let mut focused = battle_with(&mv);
        focused.dungeon_mut().unwrap().team[0].info.status.sure_shot = 4;
        use_on(&mut focused, &mv, &effect, Slot::Wild(0));
        assert_eq!(
            plain.dungeon().unwrap().rng(),
            focused.dungeon().unwrap().rng()
        );
        assert!(wild_hp(&focused) < wild_hp(&plain));
    }

    #[test]
    fn campaign_weather_heal_cure_and_fixed_damage_moves_execute() {
        for (id, expected_w) in [
            (SUNNY_DAY, weather::SUNNY),
            (RAIN_DANCE, weather::RAIN),
            (SANDSTORM, weather::SANDSTORM),
            (HAIL, weather::HAIL),
        ] {
            let mut g = battle_with(&stat_move(id, [101; 3]));
            let eff = effect_of(id).unwrap();
            use_on(&mut g, &stat_move(id, [101; 3]), &eff, Slot::Team(0));
            assert_eq!(g.dungeon().unwrap().weather(), expected_w);
        }

        // Recover & weather-scaled Synthesis.
        let mut g = battle_with(&stat_move(RECOVER, [101; 3]));
        g.dungeon_mut().unwrap().team[0].info.hp = 10;
        use_on(
            &mut g,
            &stat_move(RECOVER, [101; 3]),
            &effect_of(RECOVER).unwrap(),
            Slot::Team(0),
        );
        assert_eq!(g.dungeon().unwrap().team()[0].info.hp, 60);

        g.dungeon_mut().unwrap().set_weather(weather::SUNNY, 20);
        g.dungeon_mut().unwrap().team[0].info.hp = 10;
        use_on(
            &mut g,
            &stat_move(SYNTHESIS, [101; 3]),
            &effect_of(SYNTHESIS).unwrap(),
            Slot::Team(0),
        );
        assert_eq!(g.dungeon().unwrap().team()[0].info.hp, 85);

        // Rest heals full and sleeps, Aromatherapy cures all.
        g.dungeon_mut().unwrap().team[0].info.hp = 5;
        use_on(
            &mut g,
            &stat_move(REST, [101; 3]),
            &effect_of(REST).unwrap(),
            Slot::Team(0),
        );
        assert_eq!(g.dungeon().unwrap().team()[0].info.hp, 100);
        assert!(g.dungeon().unwrap().team()[0].info.is_asleep());
        use_on(
            &mut g,
            &stat_move(AROMATHERAPY, [101; 3]),
            &effect_of(AROMATHERAPY).unwrap(),
            Slot::Team(0),
        );
        assert!(!g.dungeon().unwrap().team()[0].info.is_asleep());

        // Fixed damage: Dragon Rage (40), Seismic Toss (level 10), Super Fang (half HP).
        let mut g = battle_with(&stat_move(DRAGON_RAGE, [101; 3]));
        use_on(
            &mut g,
            &stat_move(DRAGON_RAGE, [101; 3]),
            &effect_of(DRAGON_RAGE).unwrap(),
            Slot::Wild(0),
        );
        assert_eq!(wild_hp(&g), 60);
        use_on(
            &mut g,
            &stat_move(SEISMIC_TOSS, [101; 3]),
            &effect_of(SEISMIC_TOSS).unwrap(),
            Slot::Wild(0),
        );
        assert_eq!(wild_hp(&g), 50);
        use_on(
            &mut g,
            &stat_move(SUPER_FANG, [101; 3]),
            &effect_of(SUPER_FANG).unwrap(),
            Slot::Wild(0),
        );
        assert_eq!(wild_hp(&g), 25);
    }

    #[test]
    fn recoil_multihit_stages_expose_warp_blowback_and_fallback_moves_work() {
        // Recoil (Double-Edge): wild takes damage and leader takes damage / 3 recoil.
        let mut g = battle_with(&move_of_power(DOUBLE_EDGE, [100; 3]));
        use_on(
            &mut g,
            &move_of_power(DOUBLE_EDGE, [100; 3]),
            &effect_of(DOUBLE_EDGE).unwrap(),
            Slot::Wild(0),
        );
        assert!(wild_hp(&g) < 100);
        assert!(g.dungeon().unwrap().team()[0].info.hp < 100);

        // Multi-hit (Double Kick): strikes twice vs single Strike.
        let mut multi = battle_with(&move_of_power(DOUBLE_KICK, [100; 3]));
        let mut single = battle_with(&move_of_power(0x09A, [100; 3]));
        use_on(
            &mut multi,
            &move_of_power(DOUBLE_KICK, [100; 3]),
            &effect_of(DOUBLE_KICK).unwrap(),
            Slot::Wild(0),
        );
        use_on(
            &mut single,
            &move_of_power(0x09A, [100; 3]),
            &effect_of(0x09A).unwrap(),
            Slot::Wild(0),
        );
        assert!(wild_hp(&multi) < wild_hp(&single));

        // Evasion & Expose & Overheat self SpA drop.
        let mut g = battle_with(&stat_move(DOUBLE_TEAM, [101; 3]));
        use_on(
            &mut g,
            &stat_move(DOUBLE_TEAM, [101; 3]),
            &effect_of(DOUBLE_TEAM).unwrap(),
            Slot::Team(0),
        );
        assert_eq!(g.dungeon().unwrap().team()[0].info.evasion_stage, 11);

        g.dungeon_mut().unwrap().wild[0].info.evasion_stage = 15;
        use_on(
            &mut g,
            &stat_move(ODOR_SLEUTH, [100; 3]),
            &effect_of(ODOR_SLEUTH).unwrap(),
            Slot::Wild(0),
        );
        assert!(g.dungeon().unwrap().wild()[0].info.exposed);
        assert_eq!(g.dungeon().unwrap().wild()[0].info.evasion_stage, 10);

        use_on(
            &mut g,
            &move_of_power(OVERHEAT, [100; 3]),
            &effect_of(OVERHEAT).unwrap(),
            Slot::Wild(0),
        );
        assert_eq!(g.dungeon().unwrap().team()[0].info.offensive_stages[1], 8);

        // Blowback & Warp move targets across open floor tiles.
        let mut g = battle_with(&stat_move(ROAR, [100; 3]));
        for x in 6..=15 {
            g.dungeon_mut()
                .unwrap()
                .floor
                .tile_mut(x, 5)
                .unwrap()
                .terrain = crate::floor::TERRAIN_FLOOR;
        }
        use_on(
            &mut g,
            &stat_move(ROAR, [100; 3]),
            &effect_of(ROAR).unwrap(),
            Slot::Wild(0),
        );
        assert_eq!(g.dungeon().unwrap().wild()[0].pos, (15, 5));

        use_on(
            &mut g,
            &stat_move(TELEPORT, [101; 3]),
            &effect_of(TELEPORT).unwrap(),
            Slot::Team(0),
        );
        let lpos = g.dungeon().unwrap().team()[0].pos;
        assert_ne!(lpos, (15, 5));

        // effect_for_move resolves unported damaging move IDs with positive base_power.
        let generic = crate::combat::tests::move_of(0x110, 15, 1, [100; 3], 0);
        assert_eq!(
            effect_for_move(&generic),
            Some(Effect::Damage { arg8: ARG8 })
        );
    }
}
