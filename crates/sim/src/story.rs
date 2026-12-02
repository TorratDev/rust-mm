//! Story flags, start-mode flow and post-dungeon result handling
//! (`docs/re/story-flags.md`, `docs/re/execution-model.md`).

use serde::{Deserialize, Serialize};

use crate::items::{BAG_SLOTS, Bag, Item};
use crate::missions::{JobStore, rescue_team_rank};
use crate::rng::GlobalRng;
use crate::script::vars::{
    ScriptVars, VAR_DUNGEON_CLEAR_LIST, VAR_DUNGEON_ENTER, VAR_DUNGEON_ENTER_FREQUENCY,
    VAR_DUNGEON_ENTER_LIST, VAR_DUNGEON_RESULT, VAR_EVENT_S08E01, VAR_SCENARIO_MAIN,
    VAR_SCENARIO_SELECT, VAR_START_MODE, VAR_WARP_LOCK,
};

/// `RunGameMode_Async` start modes (`docs/re/execution-model.md`, `docs/re/story-flags.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartMode {
    NewGame = 0,
    Continue = 1,
    ContinueOkd = 2,
    AdventureLog = 3,
    PostDungeonMode5 = 5,
    DungeonClear = 9,
    Mode11 = 11,
    Mode12 = 12,
}

/// Post-dungeon result (`setup+0x60` in `docs/re/story-flags.md` P4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DungeonResult {
    Clear = 1,
    OtherExit = 2,
    Quicksave = 3,
    RescueClear = 4,
    NoQuicksave = 5,
    Defeat = -1,
    RescueDefeat = -2,
}

/// Persistent story progression, variables, rescue rank and job store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoryState {
    pub vars: ScriptVars,
    pub rescue_rank_points: i32,
    pub jobs: JobStore,
    pub active_start_mode: u8,
}

impl Default for StoryState {
    fn default() -> Self {
        Self {
            vars: ScriptVars::default(),
            rescue_rank_points: 0,
            jobs: JobStore::new(),
            active_start_mode: StartMode::NewGame as u8,
        }
    }
}

impl StoryState {
    /// Initializes a brand-new game (`INITALL` -> `RunGameMode_Async(0)` -> `START_MODE = 1`,
    /// `SCENARIO_SELECT = (0, 0)`, `SCENARIO_MAIN = (1, 0)`).
    #[must_use]
    pub fn new_game() -> Self {
        let mut s = Self::default();
        s.vars.init_all();
        s.set_var(VAR_START_MODE, 1);
        s.vars.set_scenario(VAR_SCENARIO_SELECT, 0, 0);
        s.vars.set_scenario(VAR_SCENARIO_MAIN, 1, 0);
        s.active_start_mode = StartMode::Continue as u8;
        s
    }

    /// Resolves Continue mode (`GameLoop_Async` P4): consumes kind-7 OKD mail if present.
    pub fn on_continue(&mut self) -> StartMode {
        if self.jobs.consume_okd_mail() {
            self.active_start_mode = StartMode::ContinueOkd as u8;
            StartMode::ContinueOkd
        } else {
            self.active_start_mode = StartMode::Continue as u8;
            StartMode::Continue
        }
    }

    /// Current Rescue Team rank `0..=6`.
    #[must_use]
    pub fn rescue_rank(&self) -> u8 {
        rescue_team_rank(self.rescue_rank_points)
    }

    /// Evaluates `CheckStoryFlag(id)` (`FUN_0201F994`).
    #[must_use]
    pub fn check_flag(&self, id: u16) -> bool {
        self.vars.check_story_flag(id, self.rescue_rank())
    }

    /// Bag gate (`CheckStoryFlag(0)` / `dungeon+0x64C`): off in the first dungeon `(2, 1)`,
    /// enabled once `SCENARIO_MAIN.stage > 2`.
    #[must_use]
    pub fn bag_enabled(&self) -> bool {
        self.check_flag(0)
    }

    /// World map gate (`CheckStoryFlag(1)`).
    #[must_use]
    pub fn world_map_open(&self) -> bool {
        self.check_flag(1)
    }

    /// Friend area list gate (`CheckStoryFlag(6)`).
    #[must_use]
    pub fn friend_areas_unlocked(&self) -> bool {
        self.check_flag(6)
    }

    /// Records dungeon entry (`RunDungeon` setup: `DUNGEON_ENTER`, `DUNGEON_ENTER_LIST[id] = 1`).
    pub fn begin_dungeon_entry(&mut self, dungeon_id: u8) {
        self.set_var(VAR_DUNGEON_ENTER, i32::from(dungeon_id));
        self.set_var_elem(VAR_DUNGEON_ENTER_LIST, usize::from(dungeon_id), 1);
        self.set_var(VAR_DUNGEON_RESULT, 0);
    }

    /// Applies the post-dungeon result switch of `RunGameMode_Async` (`0x0201EB30`),
    /// updating story variables, job states, and applying loss penalties to `bag`.
    pub fn apply_dungeon_result(
        &mut self,
        dungeon_id: u8,
        result: DungeonResult,
        bag: &mut Bag,
        rng: &mut GlobalRng,
    ) -> StartMode {
        let mut dummy_l = [0i16; 4];
        let mut dummy_c = crate::script::vars::ComputedVars::default();

        let next_mode = match result {
            DungeonResult::Clear => {
                self.vars
                    .set_elem(VAR_EVENT_S08E01, 0, 1, &mut dummy_l, &mut dummy_c);
                self.set_var(VAR_DUNGEON_RESULT, 9);
                self.set_var(VAR_WARP_LOCK, 0);
                let freq = self
                    .vars
                    .get(VAR_DUNGEON_ENTER_FREQUENCY, &dummy_l, &dummy_c);
                self.set_var(VAR_DUNGEON_ENTER_FREQUENCY, freq.saturating_add(1));
                self.vars.set_elem(
                    VAR_DUNGEON_CLEAR_LIST,
                    usize::from(dungeon_id),
                    1,
                    &mut dummy_l,
                    &mut dummy_c,
                );
                self.jobs.finalize_completed_on_exit();
                StartMode::DungeonClear
            }
            DungeonResult::OtherExit => {
                self.set_var(VAR_DUNGEON_RESULT, 2);
                self.jobs.finalize_completed_on_exit();
                StartMode::PostDungeonMode5
            }
            DungeonResult::RescueClear => {
                self.set_var(VAR_DUNGEON_RESULT, 4);
                StartMode::PostDungeonMode5
            }
            DungeonResult::Defeat => {
                self.set_var(VAR_DUNGEON_RESULT, -1);
                remove_money_and_random_items(bag, rng);
                StartMode::PostDungeonMode5
            }
            DungeonResult::RescueDefeat => {
                self.set_var(VAR_DUNGEON_RESULT, -2);
                remove_all_money_and_items(bag);
                StartMode::PostDungeonMode5
            }
            DungeonResult::Quicksave => {
                self.set_var(VAR_DUNGEON_RESULT, 3);
                StartMode::Continue
            }
            DungeonResult::NoQuicksave => {
                self.set_var(VAR_DUNGEON_RESULT, 5);
                StartMode::Continue
            }
        };

        self.set_var(VAR_START_MODE, next_mode as i32);
        self.active_start_mode = next_mode as u8;
        next_mode
    }

    fn set_var(&mut self, id: u16, value: i32) {
        let mut dummy_l = [0i16; 4];
        let mut dummy_c = crate::script::vars::ComputedVars::default();
        self.vars.set(id, value, &mut dummy_l, &mut dummy_c);
    }

    fn set_var_elem(&mut self, id: u16, idx: usize, value: i32) {
        let mut dummy_l = [0i16; 4];
        let mut dummy_c = crate::script::vars::ComputedVars::default();
        self.vars
            .set_elem(id, idx, value, &mut dummy_l, &mut dummy_c);
    }
}

/// Defeat penalty (`RemoveMoneyAndRandomItems`): loses all carried money and removes
/// roughly half (at least 1 if non-empty) of the bag's item slots using [`GlobalRng`].
pub fn remove_money_and_random_items(bag: &mut Bag, rng: &mut GlobalRng) {
    bag.money = 0;
    let occupied: Vec<usize> = bag
        .slots
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.exists().then_some(i))
        .collect();
    if occupied.is_empty() {
        return;
    }
    let to_lose = (occupied.len() / 2).max(1);
    let mut remaining = occupied;
    for _ in 0..to_lose {
        let pick = rng.int(remaining.len() as i32).max(0) as usize % remaining.len();
        let slot_idx = remaining.remove(pick);
        bag.slots[slot_idx] = Item::default();
    }
    bag.compact();
}

/// Harsh defeat penalty (`RemoveAllMoneyAndItems`): clears all carried money and bag slots.
pub fn remove_all_money_and_items(bag: &mut Bag) {
    bag.money = 0;
    bag.slots = [Item::default(); BAG_SLOTS];
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::vars::ComputedVars;

    #[test]
    fn new_game_to_first_dungeon_and_clear_updates_story_flags() {
        let mut story = StoryState::new_game();
        assert_eq!(story.vars.get_pair(VAR_SCENARIO_MAIN), (1, 0));
        assert!(!story.bag_enabled());

        story.vars.set_scenario(VAR_SCENARIO_MAIN, 2, 1);
        story.begin_dungeon_entry(0);
        assert!(!story.bag_enabled()); // still off in first dungeon (2, 1)

        let mut bag = Bag::default();
        let mut rng = GlobalRng::from_state(42);
        let mode = story.apply_dungeon_result(0, DungeonResult::Clear, &mut bag, &mut rng);
        assert_eq!(mode, StartMode::DungeonClear);

        let locals = [0i16; 4];
        let comp = ComputedVars::default();
        assert_eq!(
            story
                .vars
                .get_elem(VAR_DUNGEON_CLEAR_LIST, 0, &locals, &comp),
            1
        );
        assert_eq!(story.vars.get_elem(VAR_EVENT_S08E01, 0, &locals, &comp), 1);

        story.vars.set_scenario(VAR_SCENARIO_MAIN, 3, 0);
        assert!(story.bag_enabled());
    }

    #[test]
    fn defeat_penalties_remove_money_and_items() {
        let mut story = StoryState::new_game();
        let mut bag = Bag {
            money: 500,
            ..Bag::default()
        };
        bag.add(Item::new(1, 1));
        bag.add(Item::new(2, 1));
        bag.add(Item::new(3, 1));

        let mut rng = GlobalRng::from_state(99);
        let mode = story.apply_dungeon_result(0, DungeonResult::Defeat, &mut bag, &mut rng);
        assert_eq!(mode, StartMode::PostDungeonMode5);
        assert_eq!(bag.money, 0);
        let left = bag.slots.iter().filter(|s| s.exists()).count();
        assert!(left < 3);

        bag.money = 200;
        let _ = story.apply_dungeon_result(0, DungeonResult::RescueDefeat, &mut bag, &mut rng);
        assert_eq!(bag.money, 0);
        assert!(bag.slots.iter().all(|s| !s.exists()));
    }
}
