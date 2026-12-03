//! Wonder Mail, Pelipper Post Office job board, accepted missions, rewards, and rescue rank
//! progression (`docs/re/missions.md`). Integer math only; deterministic with [`GlobalRng`].

use serde::{Deserialize, Serialize};

use crate::items::{Bag, Item};
use crate::progression::Progression;
use crate::rng::GlobalRng;

/// Mailbox slot count (`+0x00` in job store).
pub const MAILBOX_SLOTS: usize = 4;
/// Pelipper Post Office bulletin board slot count (`+0x50` in job store).
pub const BOARD_SLOTS: usize = 8;
/// Accepted mission job list capacity (`+0xF0` in job store).
pub const ACCEPTED_SLOTS: usize = 8;

/// Rescue Team rank point thresholds matching Blue (`GetRescueTeamRank`, `0200881C`).
const RANK_THRESHOLDS: &[(i32, &str)] = &[
    (50, "Normal"),
    (500, "Bronze"),
    (1_500, "Silver"),
    (3_000, "Gold"),
    (7_500, "Platinum"),
    (15_000, "Diamond"),
];

/// Mail record states (`mailType` in `docs/re/missions.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MailType {
    Empty = 0,
    News = 1,
    Story2 = 2,
    Story3 = 3,
    Story4 = 4,
    Open = 5,
    Taken = 6,
    Cleared = 7,
    DoneInDungeon = 8,
    ReadyForReward = 9,
}

/// Mission objective kinds (`0..=4`, `docs/re/missions.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MissionType {
    RescueClient = 0,
    RescueTarget = 1,
    Escort = 2,
    FindItem = 3,
    DeliverItem = 4,
}

/// One 0x14-byte Wonder Mail / Pelipper board / accepted job record (`docs/re/missions.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRecord {
    pub mail_type: u8,
    pub mission_type: u8,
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
    /// Empty job record (`ResetJobSlot` `0200E350`).
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            mail_type: MailType::Empty as u8,
            mission_type: 0,
            story_index: 0,
            dungeon_id: 99,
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
        self.mail_type == MailType::Empty as u8
    }

    /// Mission rank `0..=6` (`min(difficulty / 2, 6)`, `FUN_0206A428`).
    #[must_use]
    pub fn rank(&self) -> i32 {
        let base = i32::from(self.dungeon_id).min(12) + i32::from(self.floor) / 3;
        let escort_bonus = if self.mission_type == MissionType::Escort as u8 {
            2
        } else {
            0
        };
        let difficulty = (base + escort_bonus).clamp(0, 15);
        (difficulty / 2).clamp(0, 6)
    }

    /// Rescue team points granted on completion (`FUN_0206A63C`).
    #[must_use]
    pub fn reward_points(&self) -> i32 {
        5 * (self.rank() + 1)
    }
}

/// Concrete payout produced when claiming a completed job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MissionReward {
    pub money: i32,
    pub reward_item: Option<u8>,
    pub friend_area: Option<usize>,
    pub rank_points: i32,
}

/// Mailbox, Pelipper Post Office bulletin board, and accepted jobs (`0x020DF6F8`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobBoard {
    #[serde(default)]
    pub mailbox: [JobRecord; MAILBOX_SLOTS],
    #[serde(default)]
    pub pelipper_board: [JobRecord; BOARD_SLOTS],
    #[serde(default)]
    pub accepted: [JobRecord; ACCEPTED_SLOTS],
}

impl Default for JobBoard {
    fn default() -> Self {
        Self::empty()
    }
}

impl JobBoard {
    /// Const empty job store for `Progression::empty`.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            mailbox: [JobRecord::empty(); MAILBOX_SLOTS],
            pelipper_board: [JobRecord::empty(); BOARD_SLOTS],
            accepted: [JobRecord::empty(); ACCEPTED_SLOTS],
        }
    }

    /// Rescue rank index (`0..=6`) and title matching `GetRescueTeamRank` (`0200881C`).
    #[must_use]
    pub fn rescue_rank(points: i32) -> (u8, &'static str) {
        for (idx, &(cap, name)) in RANK_THRESHOLDS.iter().enumerate() {
            if points < cap {
                return (idx as u8, name);
            }
        }
        (6, "Lucario")
    }

    /// Refreshes the Pelipper Post Office board using `rng` and `unlocked_dungeons`
    /// (`GeneratePelipperJobs`, `0200E8BC`).
    pub fn generate_pelipper_jobs(&mut self, rng: &mut GlobalRng, unlocked_dungeons: &[u8]) {
        self.pelipper_board = [JobRecord::empty(); BOARD_SLOTS];
        let dungeons: &[u8] = if unlocked_dungeons.is_empty() {
            &[0, 1]
        } else {
            unlocked_dungeons
        };
        let count = usize::try_from(rng.range(4, 9))
            .unwrap_or(4)
            .min(BOARD_SLOTS);
        let client_pool: &[u16] = &[1, 4, 7, 16, 19, 25, 37, 52, 133, 152, 155, 158];
        let item_pool: &[u8] = &[0x46, 0x52, 0x37, 0x10, 0x16, 0x57];

        for slot in self.pelipper_board.iter_mut().take(count) {
            let d_idx = usize::try_from(rng.int(dungeons.len() as i32)).unwrap_or(0);
            let dungeon_id = dungeons[d_idx];
            let floor = u8::try_from(rng.range(1, 5)).unwrap_or(1);
            let mission_type = u8::try_from(rng.int(5)).unwrap_or(0);
            let client_idx = usize::try_from(rng.int(client_pool.len() as i32)).unwrap_or(0);
            let target_idx = usize::try_from(rng.int(client_pool.len() as i32)).unwrap_or(0);
            let item_idx = usize::try_from(rng.int(item_pool.len() as i32)).unwrap_or(0);
            let reward_idx = usize::try_from(rng.int(item_pool.len() as i32)).unwrap_or(0);
            let client_species = client_pool[client_idx];
            let target_species = if mission_type == MissionType::RescueTarget as u8
                || mission_type == MissionType::Escort as u8
            {
                client_pool[target_idx]
            } else {
                client_species
            };
            let reward_kind = u8::try_from(rng.range(0, 4)).unwrap_or(0);
            *slot = JobRecord {
                mail_type: MailType::Open as u8,
                mission_type,
                story_index: 0,
                dungeon_id,
                floor,
                seed: rng.next_u32() & 0x00FF_FFFF,
                client_species,
                target_species,
                target_item: if mission_type >= 3 {
                    item_pool[item_idx]
                } else {
                    0
                },
                reward_kind,
                reward_item: if reward_kind >= 1 {
                    item_pool[reward_idx]
                } else {
                    0
                },
                friend_area_reward: 0,
            };
        }
        self.sort_pelipper_board();
    }

    fn sort_pelipper_board(&mut self) {
        self.pelipper_board.sort_by_key(|job| {
            (
                job.is_empty(),
                job.dungeon_id,
                job.floor,
                job.client_species,
            )
        });
    }

    /// Accepts a job from `pelipper_board[board_slot]` into the first empty `accepted` slot
    /// (`AcceptJob`, `0200E598`).
    pub fn accept_job(&mut self, board_slot: usize) -> bool {
        let Some(job) = self.pelipper_board.get(board_slot).copied() else {
            return false;
        };
        if job.is_empty() {
            return false;
        }
        let Some(dst) = self.accepted.iter_mut().find(|slot| slot.is_empty()) else {
            return false;
        };
        *dst = job;
        dst.mail_type = MailType::Open as u8;
        self.pelipper_board[board_slot] = JobRecord::empty();
        self.sort_pelipper_board();
        true
    }

    /// Marks `accepted[accepted_slot]` as Taken (`6`) for the next dungeon run.
    pub fn take_job(&mut self, accepted_slot: usize) -> bool {
        let Some(job) = self.accepted.get_mut(accepted_slot) else {
            return false;
        };
        if job.is_empty() {
            return false;
        }
        if job.mail_type == MailType::Open as u8 {
            job.mail_type = MailType::Taken as u8;
            true
        } else if job.mail_type == MailType::Taken as u8 {
            job.mail_type = MailType::Open as u8;
            true
        } else {
            false
        }
    }

    /// Marks any taken job matching `dungeon_id` (and reached floor >= `job.floor`) ready for
    /// reward (`6 -> 8 -> 9`, `ov_0001::0219D8E8` / `0219D8B0`).
    pub fn mark_dungeon_complete(&mut self, dungeon_id: u8, max_floor_reached: u8) -> usize {
        let mut completed = 0;
        for job in &mut self.accepted {
            if job.mail_type == MailType::Taken as u8
                && job.dungeon_id == dungeon_id
                && max_floor_reached >= job.floor
            {
                job.mail_type = MailType::ReadyForReward as u8;
                completed += 1;
            }
        }
        completed
    }

    /// Claims all `ReadyForReward` (`9`) jobs into `bag` and `prog`, clearing those slots and
    /// returning each payout (`MR_InitStateDialogue`, `02057994`).
    pub fn claim_rewards(&mut self, bag: &mut Bag, prog: &mut Progression) -> Vec<MissionReward> {
        let mut out = Vec::new();
        for slot in &mut self.accepted {
            if slot.mail_type != MailType::ReadyForReward as u8 {
                continue;
            }
            let rank = slot.rank();
            let money = match slot.reward_kind {
                0 | 1 => (rank + 1) * 100,
                5..=8 => (rank + 1) * 200,
                _ => 0,
            };
            if money > 0 {
                bag.add_money(money);
            }
            let reward_item = if matches!(slot.reward_kind, 1..=3 | 6..=8) && slot.reward_item != 0
            {
                let item = Item::new(slot.reward_item, 1);
                if !bag.add(item) {
                    prog.deposit_item(slot.reward_item, 1);
                }
                Some(slot.reward_item)
            } else {
                None
            };
            let friend_area = if slot.reward_kind == 9 && usize::from(slot.friend_area_reward) < 58
            {
                let area = usize::from(slot.friend_area_reward);
                prog.set_friend_area(area, true);
                Some(area)
            } else {
                None
            };
            let rank_points = slot.reward_points();
            prog.rescue_points = prog.rescue_points.saturating_add(rank_points);
            out.push(MissionReward {
                money,
                reward_item,
                friend_area,
                rank_points,
            });
            *slot = JobRecord::empty();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_board_generate_accept_take_complete_and_claim_work() {
        let mut rng = GlobalRng::from_state(0x1234_5678);
        let mut board = JobBoard::empty();
        board.generate_pelipper_jobs(&mut rng, &[0, 2, 5]);
        assert!(board.pelipper_board.iter().any(|j| !j.is_empty()));

        assert!(board.accept_job(0));
        assert!(!board.accepted[0].is_empty());
        assert_eq!(board.accepted[0].mail_type, MailType::Open as u8);
        let target_dungeon = board.accepted[0].dungeon_id;
        let target_floor = board.accepted[0].floor;

        assert!(board.take_job(0));
        assert_eq!(board.accepted[0].mail_type, MailType::Taken as u8);
        assert_eq!(board.mark_dungeon_complete(target_dungeon, target_floor), 1);
        assert_eq!(board.accepted[0].mail_type, MailType::ReadyForReward as u8);

        let mut prog = Progression::new();
        let mut bag = Bag::default();
        let rewards = board.claim_rewards(&mut bag, &mut prog);
        assert_eq!(rewards.len(), 1);
        assert!(prog.rescue_points > 0);
        assert!(board.accepted[0].is_empty());
    }

    #[test]
    fn rescue_ranks_match_thresholds() {
        assert_eq!(JobBoard::rescue_rank(0), (0, "Normal"));
        assert_eq!(JobBoard::rescue_rank(50), (1, "Bronze"));
        assert_eq!(JobBoard::rescue_rank(500), (2, "Silver"));
        assert_eq!(JobBoard::rescue_rank(1500), (3, "Gold"));
        assert_eq!(JobBoard::rescue_rank(3000), (4, "Platinum"));
        assert_eq!(JobBoard::rescue_rank(7500), (5, "Diamond"));
        assert_eq!(JobBoard::rescue_rank(15000), (6, "Lucario"));
    }
}
