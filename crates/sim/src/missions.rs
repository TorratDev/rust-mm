//! Job boards, mail, rescue missions, rewards and team rank (`docs/re/missions.md`).
//!
//! All randomness uses [`GlobalRng`] in Blue's draw order; no floats, no `HashMap`/`HashSet`.

use serde::{Deserialize, Serialize};

use crate::items::{Bag, Item};
use crate::rng::GlobalRng;

pub const MAILBOX_SLOTS: usize = 4;
pub const BOARD_SLOTS: usize = 8;
pub const ACCEPTED_SLOTS: usize = 8;
pub const NEWS_FLAG_COUNT: usize = 56;
pub const WONDER_MAIL_SLOTS: usize = 32;
pub const EMPTY_DUNGEON_ID: u8 = 99;
pub const RANK_POINTS_CAP: i32 = 999_999;

/// Rescue team rank point thresholds (`0x02091C18` / Red `sRescueRankMaxPoints`).
/// Index 0..=5 thresholds give ranks 0..=5; `>= 15000` is top rank 6 (Lucario Rank).
pub const RANK_THRESHOLDS: [i32; 6] = [50, 500, 1500, 3000, 7500, 15000];

/// Rank points awarded per difficulty `0..=15` (`0x020B7810`, `FUN_0206A63C`).
pub const DIFFICULTY_RANK_POINTS: [i32; 16] = [
    5, 10, 15, 20, 30, 40, 50, 70, 90, 110, 140, 170, 200, 250, 300, 350,
];

/// Mission-type distribution table (`0x02091D5C`, 8 entries).
const MISSION_TYPE_TABLE: [MissionType; 8] = [
    MissionType::RescueClient,
    MissionType::RescueClient,
    MissionType::RescueTarget,
    MissionType::Escort,
    MissionType::FindItem,
    MissionType::DeliverItem,
    MissionType::RescueClient,
    MissionType::RescueTarget,
];

/// Job mail lifecycle type (`+0x00` of the 0x14-byte job record).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MailType {
    #[default]
    Empty = 0,
    PkmnNews = 1,
    Story2 = 2,
    Story3 = 3,
    Story4 = 4,
    Accepted = 5,
    Taken = 6,
    Cleared7 = 7,
    TargetDone = 8,
    ReadyForReward = 9,
}

/// Job mission objective (`+0x01` of the 0x14-byte job record).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MissionType {
    #[default]
    RescueClient = 0,
    RescueTarget = 1,
    Escort = 2,
    FindItem = 3,
    DeliverItem = 4,
}

/// One 0x14-byte job / mail record (`docs/re/missions.md` P1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRecord {
    pub mail_type: MailType,
    pub mission_type: MissionType,
    pub story_index: u8,
    pub dungeon_id: u8,
    pub floor: u8,
    pub seed: u32,
    pub client_species: u16,
    pub target_species: u16,
    pub target_item: u8,
    pub reward_kind: u8,
    pub reward_item: u8,
    pub friend_area_reward: u8,
}

impl Default for JobRecord {
    fn default() -> Self {
        Self::empty()
    }
}

impl JobRecord {
    /// Empty slot as initialized by `ResetJobSlot` (`0x0200E350`).
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            mail_type: MailType::Empty,
            mission_type: MissionType::RescueClient,
            story_index: 0,
            dungeon_id: EMPTY_DUNGEON_ID,
            floor: 0,
            seed: 0,
            client_species: 0,
            target_species: 0,
            target_item: 0,
            reward_kind: 5,
            reward_item: 0,
            friend_area_reward: 0,
        }
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        matches!(self.mail_type, MailType::Empty)
    }

    /// Difficulty `FUN_0206A694`: base difficulty + 2 for Escort, capped at 15.
    #[must_use]
    pub fn effective_difficulty(&self, base_difficulty: u8) -> u8 {
        let extra = if matches!(self.mission_type, MissionType::Escort) {
            2
        } else {
            0
        };
        base_difficulty.saturating_add(extra).min(15)
    }
}

/// One 0x30-byte Wonder Mail / rescue mail entry (`docs/re/missions.md` P4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WonderMailRecord {
    pub kind: u8,
    pub nonce: u32,
    pub item: u8,
    pub flag: u8,
}

/// Errors when manipulating job slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobError {
    BadSlot,
    EmptySlot,
    AcceptedFull,
    InvalidState,
}

/// Computed reward for a completed job (`FUN_0206A428`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobReward {
    pub money: u32,
    pub items: Vec<u8>,
    pub friend_area: Option<u8>,
    pub rank_points: i32,
}

/// Complete mail and job store (`0x020DF6F8` / Red `unkStruct_203B490`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobStore {
    pub mailbox: [JobRecord; MAILBOX_SLOTS],
    pub board: [JobRecord; BOARD_SLOTS],
    pub accepted: [JobRecord; ACCEPTED_SLOTS],
    pub news_received: Vec<bool>,
    pub new_mail_pending: bool,
    pub wonder_mail: Vec<WonderMailRecord>,
}

impl Default for JobStore {
    fn default() -> Self {
        Self::new()
    }
}

impl JobStore {
    #[must_use]
    pub fn new() -> Self {
        Self {
            mailbox: [JobRecord::empty(); MAILBOX_SLOTS],
            board: [JobRecord::empty(); BOARD_SLOTS],
            accepted: [JobRecord::empty(); ACCEPTED_SLOTS],
            news_received: vec![false; NEWS_FLAG_COUNT],
            new_mail_pending: false,
            wonder_mail: Vec::new(),
        }
    }

    /// Consumes the first kind-7 (OKD) Wonder Mail on Continue (`GameLoop_Async` P4).
    /// Returns `true` if one was found and deleted (selecting `StartMode::ContinueOkd`).
    pub fn consume_okd_mail(&mut self) -> bool {
        if let Some(pos) = self.wonder_mail.iter().position(|m| m.kind == 7) {
            self.wonder_mail.remove(pos);
            true
        } else {
            false
        }
    }

    /// Generates the Pelipper Post Office job board (`GeneratePelipperJobs`, `0x0200E8BC`).
    pub fn generate_pelipper_jobs(
        &mut self,
        rng: &mut GlobalRng,
        open_dungeons: &[(u8, u8)],
        allowed_species: &[u16],
        allowed_items: &[u8],
        rescue_rank: u8,
    ) {
        let range = rng.range(4, 8).clamp(0, (BOARD_SLOTS - 1) as i32) as usize;
        for slot in &mut self.board {
            *slot = JobRecord::empty();
        }
        for i in 0..=range {
            if let Some(mut job) = self.generate_mail_job_info(
                rng,
                open_dungeons,
                allowed_species,
                allowed_items,
                rescue_rank,
            ) {
                job.reward_kind = rng.range(0, 4) as u8;
                self.board[i] = job;
            } else {
                break;
            }
        }
        self.sort_board();
        self.shift_board_down();
    }

    /// Generates mailbox news or mail jobs when `new_mail_pending` is set (`0x0200EED4`).
    pub fn generate_mailbox(
        &mut self,
        rng: &mut GlobalRng,
        open_dungeons: &[(u8, u8)],
        allowed_species: &[u16],
        allowed_items: &[u8],
        rescue_rank: u8,
        friend_area: Option<u8>,
    ) -> bool {
        let filled = self.mailbox.iter().filter(|m| !m.is_empty()).count();
        if filled >= MAILBOX_SLOTS || !self.new_mail_pending {
            return false;
        }
        self.new_mail_pending = false;

        if let Some(news_idx) = self.news_received.iter().position(|&r| !r) {
            self.news_received[news_idx] = true;
            if let Some(slot) = self.mailbox.iter_mut().find(|m| m.is_empty()) {
                *slot = JobRecord {
                    mail_type: MailType::PkmnNews,
                    mission_type: MissionType::RescueClient,
                    story_index: 0,
                    dungeon_id: 0x62,
                    floor: news_idx as u8,
                    seed: 0,
                    client_species: 0,
                    target_species: 0,
                    target_item: 0,
                    reward_kind: 5,
                    reward_item: 0,
                    friend_area_reward: 0,
                };
            }
            return true;
        }

        let target = rng
            .range(filled as i32, MAILBOX_SLOTS as i32)
            .clamp(0, MAILBOX_SLOTS as i32) as usize;
        for idx in 0..target {
            if self.mailbox[idx].is_empty()
                && let Some(mut job) = self.generate_mail_job_info(
                    rng,
                    open_dungeons,
                    allowed_species,
                    allowed_items,
                    rescue_rank,
                )
            {
                let mut kind = rng.range(5, 10) as u8;
                if kind == 9 {
                    if let Some(area) = friend_area {
                        job.friend_area_reward = area;
                    } else {
                        kind = 5;
                    }
                }
                job.reward_kind = kind;
                self.mailbox[idx] = job;
            }
        }
        true
    }

    fn is_floor_taken(&self, dungeon_id: u8, floor: u8, mission_type: MissionType) -> bool {
        let iter = self
            .mailbox
            .iter()
            .chain(self.board.iter())
            .chain(self.accepted.iter());
        for job in iter {
            if job.is_empty() {
                continue;
            }
            if job.dungeon_id == dungeon_id {
                if matches!(mission_type, MissionType::Escort)
                    || matches!(job.mission_type, MissionType::Escort)
                {
                    return true;
                }
                if job.floor == floor {
                    return true;
                }
            }
        }
        false
    }

    /// `GenerateMailJobInfo` (`0x0200F768`) in Blue's draw order.
    fn generate_mail_job_info(
        &self,
        rng: &mut GlobalRng,
        open_dungeons: &[(u8, u8)],
        allowed_species: &[u16],
        allowed_items: &[u8],
        rescue_rank: u8,
    ) -> Option<JobRecord> {
        let fallback_dungeons = [(0u8, 3u8), (1u8, 5u8)];
        let dungeons = if open_dungeons.is_empty() {
            &fallback_dungeons[..]
        } else {
            open_dungeons
        };

        let m_idx = rng.int(8).clamp(0, 7) as usize;
        let mut mission_type = MISSION_TYPE_TABLE[m_idx];
        if rescue_rank == 0 && matches!(mission_type, MissionType::Escort) {
            mission_type = MissionType::RescueClient;
        }

        // 1. GenerateMailJobDungeonInfo
        let start_d = rng.int(dungeons.len() as i32).max(0) as usize % dungeons.len();
        let mut chosen_df = None;
        'dungeon_loop: for d_off in 0..dungeons.len() {
            let (dungeon_id, total_floors) = dungeons[(start_d + d_off) % dungeons.len()];
            let max_f = total_floors.max(1);
            let min_f = (max_f / 2).max(1);
            let span = (max_f - min_f + 1).max(1);
            let start_f = rng.range(i32::from(min_f), i32::from(max_f) + 1) as u8;
            for f_off in 0..span {
                let f = min_f + ((start_f - min_f + f_off) % span);
                if !self.is_floor_taken(dungeon_id, f, mission_type) {
                    chosen_df = Some((dungeon_id, f));
                    break 'dungeon_loop;
                }
            }
        }
        let (dungeon_id, floor) = chosen_df?;

        // 3. Seed (24-bit)
        let seed = rng.next_u32() & 0x00FF_FFFF;

        // 4. Client & target species
        let fallback_species = [1u16, 4, 7, 10, 16, 25];
        let species_pool = if allowed_species.is_empty() {
            &fallback_species[..]
        } else {
            allowed_species
        };
        let c_idx = rng.int(species_pool.len() as i32).max(0) as usize % species_pool.len();
        let t_idx = rng.int(species_pool.len() as i32).max(0) as usize % species_pool.len();
        let client_species = species_pool[c_idx];
        let target_species = if matches!(
            mission_type,
            MissionType::RescueTarget | MissionType::Escort
        ) {
            species_pool[t_idx]
        } else {
            client_species
        };

        // 5. Target & reward item
        let fallback_items = [1u8, 2, 3, 5, 70];
        let item_pool = if allowed_items.is_empty() {
            &fallback_items[..]
        } else {
            allowed_items
        };
        let ti_idx = rng.int(item_pool.len() as i32).max(0) as usize % item_pool.len();
        let target_item = item_pool[ti_idx];
        let mut reward_item = target_item;
        for _ in 0..8 {
            let ri_idx = rng.int(item_pool.len() as i32).max(0) as usize % item_pool.len();
            let candidate = item_pool[ri_idx];
            if candidate != target_item || item_pool.len() == 1 {
                reward_item = candidate;
                break;
            }
        }
        // Step 6/7 RNG draws
        let _ = rng.int(9999);
        let _ = rng.int(65535);
        let _ = rng.next_u32();

        Some(JobRecord {
            mail_type: MailType::Accepted,
            mission_type,
            story_index: 0,
            dungeon_id,
            floor,
            seed,
            client_species,
            target_species,
            target_item,
            reward_kind: 0,
            reward_item,
            friend_area_reward: 0,
        })
    }

    /// Copies a job from `board[board_slot]` into the first empty `accepted` slot
    /// (`AcceptJob` `0x0200E598`) and optionally clears the board slot.
    pub fn accept_from_board(
        &mut self,
        board_slot: usize,
        remove_from_board: bool,
    ) -> Result<usize, JobError> {
        let job = *self.board.get(board_slot).ok_or(JobError::BadSlot)?;
        if job.is_empty() {
            return Err(JobError::EmptySlot);
        }
        let dst = self
            .accepted
            .iter()
            .position(|j| j.is_empty())
            .ok_or(JobError::AcceptedFull)?;
        let mut accepted_job = job;
        accepted_job.mail_type = MailType::Accepted;
        self.accepted[dst] = accepted_job;
        if remove_from_board {
            self.board[board_slot] = JobRecord::empty();
            self.shift_board_down();
        }
        Ok(dst)
    }

    /// Marks an accepted job as taken for the next dungeon (`Accepted (5) -> Taken (6)`).
    pub fn take_job(&mut self, accepted_slot: usize) -> Result<(), JobError> {
        let slot = self
            .accepted
            .get_mut(accepted_slot)
            .ok_or(JobError::BadSlot)?;
        if slot.is_empty() {
            return Err(JobError::EmptySlot);
        }
        if !matches!(slot.mail_type, MailType::Accepted) {
            return Err(JobError::InvalidState);
        }
        slot.mail_type = MailType::Taken;
        Ok(())
    }

    /// Cancels/untakes a job (`Taken (6) -> Accepted (5)`).
    pub fn untake_job(&mut self, accepted_slot: usize) -> Result<(), JobError> {
        let slot = self
            .accepted
            .get_mut(accepted_slot)
            .ok_or(JobError::BadSlot)?;
        if matches!(slot.mail_type, MailType::Taken) {
            slot.mail_type = MailType::Accepted;
            Ok(())
        } else {
            Err(JobError::InvalidState)
        }
    }

    /// All `Taken` jobs matching `(dungeon_id, floor)` (`ov_0001::0219D980`).
    #[must_use]
    pub fn taken_jobs_for_floor(&self, dungeon_id: u8, floor: u8) -> Vec<JobRecord> {
        self.accepted
            .iter()
            .copied()
            .filter(|j| {
                matches!(j.mail_type, MailType::Taken)
                    && j.dungeon_id == dungeon_id
                    && j.floor == floor
            })
            .collect()
    }

    /// Marks matching `Taken` jobs on `(dungeon_id, floor)` with `target_species` as
    /// `TargetDone (8)` (`ov_0001::0219D8E8`). Returns number of jobs updated.
    pub fn mark_target_completed(
        &mut self,
        dungeon_id: u8,
        floor: u8,
        target_species: u16,
    ) -> usize {
        let mut count = 0;
        for job in &mut self.accepted {
            if matches!(job.mail_type, MailType::Taken)
                && job.dungeon_id == dungeon_id
                && job.floor == floor
                && job.target_species == target_species
            {
                job.mail_type = MailType::TargetDone;
                count += 1;
            }
        }
        count
    }

    /// Advances `TargetDone (8) -> ReadyForReward (9)` on dungeon clear/exit (`ov_0001::0219D8B0`).
    pub fn finalize_completed_on_exit(&mut self) -> usize {
        let mut count = 0;
        for job in &mut self.accepted {
            if matches!(job.mail_type, MailType::TargetDone) {
                job.mail_type = MailType::ReadyForReward;
                count += 1;
            }
        }
        count
    }

    /// Marks `FindItem` jobs ready when the bag contains their `target_item` (`0x0200E45C`).
    pub fn check_find_item_jobs(&mut self, bag: &Bag) -> usize {
        let mut count = 0;
        for job in &mut self.accepted {
            if matches!(job.mail_type, MailType::Taken)
                && matches!(job.mission_type, MissionType::FindItem)
                && bag
                    .slots
                    .iter()
                    .any(|s| s.exists() && s.id == job.target_item)
            {
                job.mail_type = MailType::ReadyForReward;
                count += 1;
            }
        }
        count
    }

    /// Claims all `ReadyForReward (9)` jobs, adding money, items, and rank points.
    /// Clears types 7–9, shifts down, and sorts accepted slots (`0x0200E3FC`).
    pub fn claim_ready_rewards(
        &mut self,
        bag: &mut Bag,
        rank_points: &mut i32,
        rng: &mut GlobalRng,
        bonus_items: &[u8],
        default_difficulty: u8,
    ) -> Vec<(JobReward, bool)> {
        let mut claimed = Vec::new();
        for job in &mut self.accepted {
            if matches!(job.mail_type, MailType::ReadyForReward) {
                let diff = job.effective_difficulty(default_difficulty);
                let reward = build_reward(job, diff, rng, bonus_items);
                bag.add_money(reward.money as i32);
                for &item_id in &reward.items {
                    let _ = bag.add(Item::new(item_id, 1));
                }
                let ranked_up = add_rank_points(rank_points, reward.rank_points);
                claimed.push((reward, ranked_up));
                *job = JobRecord::empty();
            } else if matches!(job.mail_type, MailType::Cleared7 | MailType::TargetDone) {
                *job = JobRecord::empty();
            }
        }
        self.sort_accepted();
        self.shift_accepted_down();
        claimed
    }

    #[must_use]
    pub fn num_accepted(&self) -> usize {
        self.accepted.iter().filter(|j| !j.is_empty()).count()
    }

    pub fn sort_board(&mut self) {
        sort_slots(&mut self.board);
    }

    pub fn shift_board_down(&mut self) {
        shift_slots_down(&mut self.board);
    }

    pub fn sort_accepted(&mut self) {
        sort_slots(&mut self.accepted);
    }

    pub fn shift_accepted_down(&mut self) {
        shift_slots_down(&mut self.accepted);
    }
}

fn sort_slots(slots: &mut [JobRecord]) {
    slots.sort_by_key(|j| {
        if j.is_empty() {
            (u8::MAX, u8::MAX)
        } else {
            (j.dungeon_id, j.floor)
        }
    });
}

fn shift_slots_down(slots: &mut [JobRecord]) {
    let mut write = 0;
    for read in 0..slots.len() {
        if !slots[read].is_empty() {
            let item = slots[read];
            slots[read] = JobRecord::empty();
            slots[write] = item;
            write += 1;
        }
    }
}

/// Computes rescue team rank `0..=6` from rank points (`GetRescueTeamRank`, `0x0200881C`).
#[must_use]
pub fn rescue_team_rank(points: i32) -> u8 {
    for (idx, &thresh) in RANK_THRESHOLDS.iter().enumerate() {
        if points < thresh {
            return idx as u8;
        }
    }
    6
}

/// Points needed to reach the next rank (`GetPtsToNextRank`, `0x02008894`).
#[must_use]
pub fn points_to_next_rank(points: i32) -> i32 {
    let rank = rescue_team_rank(points) as usize;
    if rank >= RANK_THRESHOLDS.len() {
        0
    } else {
        (RANK_THRESHOLDS[rank] - points).max(0)
    }
}

/// Adds `delta` rank points capped at [`RANK_POINTS_CAP`]. Returns `true` if rank increased.
pub fn add_rank_points(points: &mut i32, delta: i32) -> bool {
    let before = rescue_team_rank(*points);
    *points = (*points).saturating_add(delta.max(0)).min(RANK_POINTS_CAP);
    rescue_team_rank(*points) > before
}

/// Human-readable Rescue Team Rank title.
#[must_use]
pub const fn rank_name(rank: u8) -> &'static str {
    match rank {
        0 => "Normal Rank",
        1 => "Bronze Rank",
        2 => "Silver Rank",
        3 => "Gold Rank",
        4 => "Platinum Rank",
        5 => "Diamond Rank",
        _ => "Lucario Rank",
    }
}

/// Builds the reward bundle for a job (`FUN_0206A428` / `docs/re/missions.md` P3).
#[must_use]
pub fn build_reward(
    job: &JobRecord,
    difficulty: u8,
    rng: &mut GlobalRng,
    bonus_items: &[u8],
) -> JobReward {
    let diff = difficulty.min(15);
    let rank = u32::from((diff / 2).min(6));
    let rank_points = DIFFICULTY_RANK_POINTS[usize::from(diff)];
    let base_money = (rank + 1) * 100;
    let mut money = 0u32;
    let mut items = Vec::new();
    let mut friend_area = None;

    let pick_bonus = |rng: &mut GlobalRng, exclude: u8| -> u8 {
        if bonus_items.is_empty() {
            if exclude == 1 { 2 } else { 1 }
        } else {
            let idx = rng.int(bonus_items.len() as i32).max(0) as usize % bonus_items.len();
            let c = bonus_items[idx];
            if c == exclude && bonus_items.len() > 1 {
                bonus_items[(idx + 1) % bonus_items.len()]
            } else {
                c
            }
        }
    };

    match job.reward_kind {
        0 => money = base_money,
        1 => {
            money = base_money;
            if job.reward_item != 0 {
                items.push(job.reward_item);
            }
        }
        2 => {
            if job.reward_item != 0 {
                items.push(job.reward_item);
            }
        }
        3 => {
            if job.reward_item != 0 {
                items.push(job.reward_item);
            }
            items.push(pick_bonus(rng, job.reward_item));
        }
        5 => money = base_money * 2,
        6 => {
            money = base_money * 2;
            if job.reward_item != 0 {
                items.push(job.reward_item);
            }
        }
        7 => {
            if job.reward_item != 0 {
                items.push(job.reward_item);
            }
        }
        8 => {
            if job.reward_item != 0 {
                items.push(job.reward_item);
            }
            items.push(pick_bonus(rng, job.reward_item));
        }
        9 => {
            friend_area = Some(job.friend_area_reward);
        }
        _ => {}
    }

    JobReward {
        money,
        items,
        friend_area,
        rank_points,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pelipper_board_generation_is_deterministic_and_sorted() {
        let mut s1 = JobStore::new();
        let mut s2 = JobStore::new();
        let dungeons = [(0, 3), (1, 5), (2, 9)];
        let species = [1, 4, 7, 25, 39];
        let items = [1, 2, 3, 70];

        s1.generate_pelipper_jobs(
            &mut GlobalRng::from_state(999),
            &dungeons,
            &species,
            &items,
            0,
        );
        s2.generate_pelipper_jobs(
            &mut GlobalRng::from_state(999),
            &dungeons,
            &species,
            &items,
            0,
        );
        assert_eq!(s1.board, s2.board);

        let non_empty: Vec<_> = s1.board.iter().filter(|j| !j.is_empty()).collect();
        assert!((5..=8).contains(&non_empty.len()));
        for w in non_empty.windows(2) {
            assert!((w[0].dungeon_id, w[0].floor) <= (w[1].dungeon_id, w[1].floor));
        }
    }

    #[test]
    fn accept_take_complete_and_claim_updates_bag_and_rank() {
        let mut store = JobStore::new();
        store.board[0] = JobRecord {
            mail_type: MailType::Accepted,
            mission_type: MissionType::RescueClient,
            story_index: 0,
            dungeon_id: 0,
            floor: 2,
            seed: 0x1234,
            client_species: 10,
            target_species: 10,
            target_item: 0,
            reward_kind: 1, // money + reward item
            reward_item: 70,
            friend_area_reward: 0,
        };
        let slot = store.accept_from_board(0, true).unwrap();
        assert!(store.board[0].is_empty());
        store.take_job(slot).unwrap();
        assert_eq!(store.taken_jobs_for_floor(0, 2).len(), 1);

        assert_eq!(store.mark_target_completed(0, 2, 10), 1);
        assert_eq!(store.accepted[slot].mail_type, MailType::TargetDone);
        assert_eq!(store.finalize_completed_on_exit(), 1);
        assert_eq!(store.accepted[slot].mail_type, MailType::ReadyForReward);

        let mut bag = Bag::default();
        let mut pts = 45;
        let mut rng = GlobalRng::from_state(7);
        let claimed = store.claim_ready_rewards(&mut bag, &mut pts, &mut rng, &[1, 2], 4);
        assert_eq!(claimed.len(), 1);
        assert!(claimed[0].1); // crossed 50 -> Bronze Rank (1)
        assert_eq!(rescue_team_rank(pts), 1);
        assert_eq!(bag.money, 300); // rank 2 => (2+1)*100
        assert!(bag.slots.iter().any(|i| i.id == 70));
        assert_eq!(store.num_accepted(), 0);
    }

    #[test]
    fn okd_wonder_mail_consumes_once() {
        let mut store = JobStore::new();
        store.wonder_mail.push(WonderMailRecord {
            kind: 7,
            nonce: 0xDEAD,
            item: 0,
            flag: 0,
        });
        assert!(store.consume_okd_mail());
        assert!(!store.consume_okd_mail());
    }
}
