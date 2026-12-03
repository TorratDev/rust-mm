//! Pelipper Post Office job board & accepted jobs UI (`apps/game`, #532).

use rescue_platform::{ButtonState, DsButton};
use rescue_render::bg::Frame;
use rescue_sim::missions::{BOARD_SLOTS, MailType, MissionType, points_to_next_rank, rank_name};
use rescue_sim::rng::GlobalRng;
use rescue_sim::story::StoryState;

use crate::ground::{draw_text, fill_rect, stroke_rect};

/// UI state for browsing the Pelipper Job Board and Accepted Job List.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobBoardUi {
    /// `0` = Pelipper Board, `1` = Accepted Jobs.
    pub tab: usize,
    pub cursor: usize,
    pub status_msg: String,
}

impl Default for JobBoardUi {
    fn default() -> Self {
        Self::new()
    }
}

impl JobBoardUi {
    #[must_use]
    pub fn new() -> Self {
        Self {
            tab: 0,
            cursor: 0,
            status_msg: "A: ACCEPT/TAKE  X: REFRESH  B: BACK".to_string(),
        }
    }

    /// Steps one tick of input. Returns `false` when the player presses B to return to Ground.
    pub fn step(
        &mut self,
        pressed: ButtonState,
        story: &mut StoryState,
        rng: &mut GlobalRng,
    ) -> bool {
        if pressed.is_held(DsButton::B) {
            return false;
        }
        if pressed.is_held(DsButton::Left) || pressed.is_held(DsButton::Right) {
            self.tab = 1 - self.tab;
            self.cursor = 0;
        }
        let max_len = BOARD_SLOTS;
        if pressed.is_held(DsButton::Down) {
            self.cursor = (self.cursor + 1) % max_len;
        } else if pressed.is_held(DsButton::Up) {
            self.cursor = (self.cursor + max_len - 1) % max_len;
        } else if pressed.is_held(DsButton::X) && self.tab == 0 {
            let rank = story.rescue_rank();
            story.jobs.generate_pelipper_jobs(
                rng,
                &[(0, 3), (1, 5), (2, 9)],
                &[1, 4, 7, 10, 16, 25],
                &[1, 2, 3, 5, 70],
                rank,
            );
            self.status_msg = "BOARD REFRESHED".to_string();
        } else if pressed.is_held(DsButton::A) {
            if self.tab == 0 {
                match story.jobs.accept_from_board(self.cursor, true) {
                    Ok(slot) => self.status_msg = format!("ACCEPTED INTO SLOT {}", slot + 1),
                    Err(_) => self.status_msg = "CANNOT ACCEPT JOB".to_string(),
                }
            } else {
                let is_taken = story
                    .jobs
                    .accepted
                    .get(self.cursor)
                    .is_some_and(|j| matches!(j.mail_type, MailType::Taken));
                let res = if is_taken {
                    story.jobs.untake_job(self.cursor)
                } else {
                    story.jobs.take_job(self.cursor)
                };
                match res {
                    Ok(()) => {
                        self.status_msg = if is_taken {
                            "JOB SUSPENDED".to_string()
                        } else {
                            "JOB TAKEN FOR DUNGEON".to_string()
                        };
                    }
                    Err(_) => self.status_msg = "NO JOB IN SLOT".to_string(),
                }
            }
        }
        true
    }

    /// Renders the top screen: board/accepted list and rank summary.
    #[must_use]
    pub fn render_top(&self, story: &StoryState) -> Frame {
        let mut frame = Frame::filled([20, 36, 68, 255]);
        stroke_rect(&mut frame, 4, 4, 248, 184, [232, 236, 248, 255]);
        let title = if self.tab == 0 {
            "PELIPPER JOB BOARD  [TAB: ACCEPTED]"
        } else {
            "ACCEPTED JOBS       [TAB: BOARD]"
        };
        draw_text(&mut frame, 12, 12, title, [250, 216, 96, 255]);

        let list = if self.tab == 0 {
            &story.jobs.board
        } else {
            &story.jobs.accepted
        };
        for (i, job) in list.iter().enumerate() {
            let y = 30 + (i as i32) * 16;
            if i == self.cursor {
                fill_rect(&mut frame, 10, y - 2, 236, 13, [44, 72, 128, 255]);
                draw_text(&mut frame, 12, y, ">", [250, 216, 96, 255]);
            }
            if job.is_empty() {
                draw_text(&mut frame, 22, y, "--- EMPTY ---", [130, 148, 176, 255]);
            } else {
                let kind = match job.mission_type {
                    MissionType::RescueClient => "RESCUE",
                    MissionType::RescueTarget => "FIND MON",
                    MissionType::Escort => "ESCORT",
                    MissionType::FindItem => "FIND ITEM",
                    MissionType::DeliverItem => "DELIVER",
                };
                let tag = if matches!(job.mail_type, MailType::Taken) {
                    " [GO]"
                } else {
                    ""
                };
                let line = format!(
                    "{kind} D{} F{} SP:{}{tag}",
                    job.dungeon_id, job.floor, job.target_species
                );
                draw_text(&mut frame, 22, y, &line, [240, 245, 255, 255]);
            }
        }

        draw_text(&mut frame, 12, 166, &self.status_msg, [180, 240, 190, 255]);
        frame
    }

    /// Renders the bottom screen: Rescue Team Rank and points to next rank.
    #[must_use]
    pub fn render_bottom(&self, story: &StoryState) -> Frame {
        let mut frame = Frame::filled([16, 44, 48, 255]);
        stroke_rect(&mut frame, 8, 8, 240, 176, [140, 200, 180, 255]);
        let rank = rank_name(story.rescue_rank());
        let next = points_to_next_rank(story.rescue_rank_points);
        draw_text(&mut frame, 20, 24, "TEAM STATUS", [250, 216, 96, 255]);
        draw_text(
            &mut frame,
            20,
            48,
            &format!("RANK: {rank}"),
            [240, 248, 255, 255],
        );
        draw_text(
            &mut frame,
            20,
            64,
            &format!("POINTS: {}  NEXT: {next}", story.rescue_rank_points),
            [200, 235, 220, 255],
        );
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(b: DsButton) -> ButtonState {
        let mut s = ButtonState::default();
        s.set(b, true);
        s
    }

    #[test]
    fn job_board_ui_refreshes_accepts_takes_and_exits() {
        let mut ui = JobBoardUi::new();
        let mut story = StoryState::new_game();
        let mut rng = GlobalRng::from_state(55);

        assert!(ui.step(press(DsButton::X), &mut story, &mut rng));
        assert!(!story.jobs.board[0].is_empty());

        assert!(ui.step(press(DsButton::A), &mut story, &mut rng));
        assert!(!story.jobs.accepted[0].is_empty());

        // Switch to Accepted tab and take slot 0.
        assert!(ui.step(press(DsButton::Right), &mut story, &mut rng));
        assert_eq!(ui.tab, 1);
        assert!(ui.step(press(DsButton::A), &mut story, &mut rng));
        assert_eq!(story.jobs.accepted[0].mail_type, MailType::Taken);

        let top = ui.render_top(&story);
        assert!(!top.pixels.is_empty());
        assert!(!ui.step(press(DsButton::B), &mut story, &mut rng));
    }
}
