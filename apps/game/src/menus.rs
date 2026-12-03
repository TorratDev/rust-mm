//! Additional dungeon overlays (#696): Team/Tactics/IQ menu, Give item target selector,
//! Kecleon Shop Buy/Sell confirmation, and Stairs Yes/No prompt.

use rescue_platform::{ButtonState, DsButton};
use rescue_sim::progression::derive_iq_skills;
use rescue_sim::state::GameState;

/// IQ skill bit positions and labels (`021804CC`, `crates/sim/src/progression.rs`).
const IQ_SKILL_NAMES: &[(u8, &str)] = &[
    (23, "Exclusive Move-User"),
    (8, "Status Checker"),
    (3, "Course Checker"),
    (6, "PP Checker"),
    (10, "Weak-Target Picker"),
    (9, "Efficiency Expert"),
    (11, "Weak-Type Picker"),
    (5, "Quick Dodger"),
    (1, "Type-Advantage Master"),
    (18, "Self-Curer"),
    (4, "Sure-Hit Attacker"),
    (17, "Non-Sleeper"),
    (12, "All-Terrain Hiker"),
    (13, "Super Mobile"),
];

/// Partner AI tactic options in the Team menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tactic {
    LetsGoTogether,
    GoAfterFoes,
    GoTheOtherWay,
    AvoidTrouble,
    KeepYourDistance,
    WaitThere,
}

impl Tactic {
    pub const ALL: [Tactic; 6] = [
        Tactic::LetsGoTogether,
        Tactic::GoAfterFoes,
        Tactic::GoTheOtherWay,
        Tactic::AvoidTrouble,
        Tactic::KeepYourDistance,
        Tactic::WaitThere,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Tactic::LetsGoTogether => "Let's go together",
            Tactic::GoAfterFoes => "Go after foes",
            Tactic::GoTheOtherWay => "Go the other way",
            Tactic::AvoidTrouble => "Avoid trouble",
            Tactic::KeepYourDistance => "Keep your distance",
            Tactic::WaitThere => "Wait there",
        }
    }
}

/// Active sub-view inside [`TeamMenu`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeamMode {
    Roster,
    Tactics { member: usize, cursor: usize },
    Iq { member: usize, cursor: usize },
}

/// Dungeon Team / Tactics / IQ overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamMenu {
    pub cursor: usize,
    pub mode: TeamMode,
    pub tactics: [Tactic; 4],
}

impl Default for TeamMenu {
    fn default() -> Self {
        Self::new()
    }
}

/// Outcome returned by [`TeamMenu::step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamStep {
    Keep(Option<&'static str>),
    Close,
}

impl TeamMenu {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            cursor: 0,
            mode: TeamMode::Roster,
            tactics: [Tactic::LetsGoTogether; 4],
        }
    }

    /// Advances the team menu with `pressed` buttons; `team_len` is `dungeon.team().len()`.
    pub fn step(&mut self, pressed: ButtonState, team_len: usize) -> TeamStep {
        let len = team_len.clamp(1, 4);
        match &mut self.mode {
            TeamMode::Roster => {
                if pressed.is_held(DsButton::B) {
                    return TeamStep::Close;
                }
                if pressed.is_held(DsButton::Down) {
                    self.cursor = (self.cursor + 1) % len;
                } else if pressed.is_held(DsButton::Up) {
                    self.cursor = (self.cursor + len - 1) % len;
                } else if pressed.is_held(DsButton::A) {
                    let member = self.cursor.min(len - 1);
                    let cur_tactic = self.tactics[member];
                    let t_idx = Tactic::ALL
                        .iter()
                        .position(|&t| t == cur_tactic)
                        .unwrap_or(0);
                    self.mode = TeamMode::Tactics {
                        member,
                        cursor: t_idx,
                    };
                } else if pressed.is_held(DsButton::Y) {
                    let member = self.cursor.min(len - 1);
                    self.mode = TeamMode::Iq { member, cursor: 0 };
                }
                TeamStep::Keep(None)
            }
            TeamMode::Tactics { member, cursor } => {
                if pressed.is_held(DsButton::B) {
                    self.mode = TeamMode::Roster;
                    return TeamStep::Keep(None);
                }
                let n = Tactic::ALL.len();
                if pressed.is_held(DsButton::Down) {
                    *cursor = (*cursor + 1) % n;
                } else if pressed.is_held(DsButton::Up) {
                    *cursor = (*cursor + n - 1) % n;
                } else if pressed.is_held(DsButton::A) {
                    let chosen = Tactic::ALL[*cursor % n];
                    if *member < 4 {
                        self.tactics[*member] = chosen;
                    }
                    self.mode = TeamMode::Roster;
                    return TeamStep::Keep(Some(chosen.label()));
                }
                TeamStep::Keep(None)
            }
            TeamMode::Iq { member, cursor } => {
                if pressed.is_held(DsButton::B) {
                    self.mode = TeamMode::Roster;
                    return TeamStep::Keep(None);
                }
                let _ = member;
                let n = IQ_SKILL_NAMES.len();
                if pressed.is_held(DsButton::Down) {
                    *cursor = (*cursor + 1) % n;
                } else if pressed.is_held(DsButton::Up) {
                    *cursor = (*cursor + n - 1) % n;
                }
                TeamStep::Keep(None)
            }
        }
    }

    /// Display rows and highlighted row index for [`GameText::render_box`](crate::text::GameText::render_box).
    #[must_use]
    pub fn lines(&self, state: &GameState) -> (Vec<String>, usize) {
        let Some(d) = state.dungeon() else {
            return (vec![String::from("No team in dungeon.")], 0);
        };
        match self.mode {
            TeamMode::Roster => {
                let rows = d
                    .team()
                    .iter()
                    .enumerate()
                    .map(|(i, m)| {
                        let role = if i == 0 {
                            "Leader"
                        } else {
                            self.tactics[i].label()
                        };
                        format!(
                            "Sp#{:03} Lv{} HP{}/{} [{role}]",
                            m.info.species, m.info.level, m.info.hp, m.info.max_hp
                        )
                    })
                    .collect::<Vec<_>>();
                (rows, self.cursor.min(d.team().len().saturating_sub(1)))
            }
            TeamMode::Tactics { cursor, .. } => {
                let rows = Tactic::ALL
                    .iter()
                    .map(|t| String::from(t.label()))
                    .collect();
                (rows, cursor.min(Tactic::ALL.len() - 1))
            }
            TeamMode::Iq { member, cursor } => {
                let mask = d
                    .team()
                    .get(member)
                    .map_or(0, |m| m.info.iq_skills | derive_iq_skills(m.info.iq));
                let rows = IQ_SKILL_NAMES
                    .iter()
                    .map(|&(bit, name)| {
                        let mark = if (mask & (1u32 << bit)) != 0 {
                            "*"
                        } else {
                            "-"
                        };
                        format!("{mark} {name}")
                    })
                    .collect();
                (rows, cursor.min(IQ_SKILL_NAMES.len() - 1))
            }
        }
    }
}

/// Chooses which team member receives bag slot `bag_slot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GiveMenu {
    pub bag_slot: u8,
    pub cursor: usize,
}

impl GiveMenu {
    pub fn step(&mut self, pressed: ButtonState, team_len: usize) -> Option<Option<usize>> {
        if pressed.is_held(DsButton::B) {
            return Some(None);
        }
        let len = team_len.max(1);
        if pressed.is_held(DsButton::Down) {
            self.cursor = (self.cursor + 1) % len;
        } else if pressed.is_held(DsButton::Up) {
            self.cursor = (self.cursor + len - 1) % len;
        } else if pressed.is_held(DsButton::A) {
            return Some(Some(self.cursor.min(len - 1)));
        }
        None
    }

    #[must_use]
    pub fn lines(&self, state: &GameState, item_name: &str) -> (Vec<String>, usize) {
        let Some(d) = state.dungeon() else {
            return (vec![format!("Give {item_name}")], 0);
        };
        let rows: Vec<String> = d
            .team()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let held = d.held_item(i).unwrap_or_default();
                if held.exists() {
                    format!("Give {item_name} -> Sp#{:03} (swap)", m.info.species)
                } else {
                    format!("Give {item_name} -> Sp#{:03}", m.info.species)
                }
            })
            .collect();
        (rows, self.cursor.min(d.team().len().saturating_sub(1)))
    }
}

/// Kecleon Shop Buy/Sell Yes-No prompt (`yes` defaults to `false`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShopConfirm {
    pub buy: bool,
    pub price: i32,
    pub yes: bool,
}

impl ShopConfirm {
    #[must_use]
    pub const fn new(buy: bool, price: i32) -> Self {
        Self {
            buy,
            price,
            yes: false,
        }
    }

    pub fn step(&mut self, pressed: ButtonState) -> Option<bool> {
        if pressed.is_held(DsButton::B) {
            return Some(false);
        }
        if pressed.is_held(DsButton::Up) || pressed.is_held(DsButton::Down) {
            self.yes = !self.yes;
        } else if pressed.is_held(DsButton::A) {
            return Some(self.yes);
        }
        None
    }

    #[must_use]
    pub fn lines(&self) -> (Vec<String>, usize) {
        let prompt = if self.buy {
            format!("Pay {} Poke for stock?", self.price)
        } else {
            format!("Sell items for {} Poke?", self.price)
        };
        let cursor = usize::from(!self.yes) + 1;
        (
            vec![prompt, String::from("Yes"), String::from("No")],
            cursor,
        )
    }
}

/// Stairs Yes/No prompt before descending/ascending (`yes` starts at `true`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StairsConfirm {
    pub yes: bool,
}

impl Default for StairsConfirm {
    fn default() -> Self {
        Self { yes: true }
    }
}

impl StairsConfirm {
    pub fn step(&mut self, pressed: ButtonState) -> Option<bool> {
        if pressed.is_held(DsButton::B) {
            return Some(false);
        }
        if pressed.is_held(DsButton::Up) || pressed.is_held(DsButton::Down) {
            self.yes = !self.yes;
        } else if pressed.is_held(DsButton::A) {
            return Some(self.yes);
        }
        None
    }

    #[must_use]
    pub fn lines(&self) -> (Vec<String>, usize) {
        let cursor = usize::from(!self.yes) + 1;
        (
            vec![
                String::from("Proceed down the stairs?"),
                String::from("Yes"),
                String::from("No"),
            ],
            cursor,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rescue_sim::state::GameState;

    fn press(btn: DsButton) -> ButtonState {
        let mut s = ButtonState::default();
        s.set(btn, true);
        s
    }

    #[test]
    fn team_menu_switches_tactics_and_shows_iq_skills() {
        use rescue_sim::state::{EntityInfo, Monster, MoveSlot};

        let (floor, _) = crate::dungeon::first_floor(crate::dungeon::SEED, None).unwrap();
        let leader = Monster {
            pos: (10, 10),
            visible: true,
            info: EntityInfo {
                species: 25,
                apparent_species: 25,
                not_team_member: false,
                is_team_leader: true,
                level: 5,
                iq: 50,
                hp: 30,
                max_hp: 30,
                attack: [10, 10],
                defence: [5, 5],
                offensive_stages: [10, 10],
                defensive_stages: [10, 10],
                accuracy_stage: 10,
                evasion_stage: 10,
                types: [0, 0],
                abilities: [0, 0],
                moves: [MoveSlot::default(); 4],
                speed_up: [0; 5],
                speed_down: [0; 5],
                direction: 0,
                belly: 100,
                belly_empty: false,
                regen_acc: 0,
                status: Default::default(),
                regen_speed: 0,
                exp: 0,
                exp_gained: 0,
                iq_skills: 0,
                bide_move_slot: 0,
                exposed: false,
            },
        };
        let state = GameState::in_dungeon(0, floor, vec![leader], 1).unwrap();

        let mut menu = TeamMenu::new();
        assert!(matches!(
            menu.step(press(DsButton::A), 2),
            TeamStep::Keep(None)
        ));
        assert!(matches!(menu.mode, TeamMode::Tactics { .. }));
        assert!(matches!(
            menu.step(press(DsButton::Down), 2),
            TeamStep::Keep(None)
        ));
        assert!(matches!(
            menu.step(press(DsButton::A), 2),
            TeamStep::Keep(Some("Go after foes"))
        ));
        assert_eq!(menu.tactics[0], Tactic::GoAfterFoes);

        assert!(matches!(
            menu.step(press(DsButton::Y), 2),
            TeamStep::Keep(None)
        ));
        let (iq_lines, _) = menu.lines(&state);
        assert!(
            iq_lines
                .iter()
                .any(|l| l.starts_with("* Efficiency Expert"))
        );
        assert!(matches!(
            menu.step(press(DsButton::B), 2),
            TeamStep::Keep(None)
        ));
        assert!(matches!(menu.step(press(DsButton::B), 2), TeamStep::Close));
    }

    #[test]
    fn give_shop_and_stairs_confirm_menus_respond_to_buttons() {
        let mut give = GiveMenu {
            bag_slot: 0,
            cursor: 0,
        };
        assert_eq!(give.step(press(DsButton::Down), 2), None);
        assert_eq!(give.step(press(DsButton::A), 2), Some(Some(1)));

        let mut shop = ShopConfirm::new(true, 250);
        assert_eq!(shop.lines().0[0], "Pay 250 Poke for stock?");
        assert_eq!(shop.step(press(DsButton::Up)), None);
        assert_eq!(shop.step(press(DsButton::A)), Some(true));

        let mut stairs = StairsConfirm::default();
        assert_eq!(stairs.step(press(DsButton::Down)), None);
        assert_eq!(stairs.step(press(DsButton::A)), Some(false));
    }
}
