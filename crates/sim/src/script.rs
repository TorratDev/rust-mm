//! Ground script execution VM (`docs/re/script-opcodes.md`) for story chapters,
//! dungeon-entry cutscenes, NPC dialogue, Yes/No prompts, and campaign credits transitions.
//! Integer math only.

use serde::{Deserialize, Serialize};

use crate::progression::Progression;

/// Script opcode subset used for campaign story chapters, ground transitions, and town cutscenes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScriptOp {
    /// Writes `value` into `Progression::story_vars[offset]`.
    SetVar { offset: usize, value: u8 },
    /// Sets or clears bit `bit` of `Progression::story_vars[offset]`.
    SetFlag { offset: usize, bit: u8, value: bool },
    /// Jumps to instruction `target` when `story_vars[offset] == equals`.
    BranchIfVar {
        offset: usize,
        equals: u8,
        target: usize,
    },
    /// Records current ground map ID (`GROUND_MAP`).
    SetMap { map_id: u16 },
    /// Shows speaker dialogue text and waits for A/confirm.
    ShowText { speaker: String, text: String },
    /// Asks a Yes/No prompt and jumps to `yes_target` or `no_target`.
    AskYesNo {
        prompt: String,
        yes_target: usize,
        no_target: usize,
    },
    /// Requests entering `(dungeon_id, floor)` from the script (`0x1F` / `0x02`).
    EnterDungeon { dungeon_id: u8, floor: u8 },
    /// Unlocks Friend Area `area_id`.
    UnlockFriendArea { area_id: usize },
    /// Advances `SCENARIO_MAIN` (`story_vars[0x10]`) to `chapter`.
    AdvanceStory { chapter: u8 },
    /// Grants `points` Rescue Rank points.
    GrantRankPoints { points: i32 },
    /// Triggers the main story ending credits screen.
    ShowCredits,
    /// Terminates script execution.
    End,
}

/// Active suspension state when the script VM waits on UI or scene transition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScriptWait {
    Text {
        speaker: String,
        text: String,
    },
    YesNo {
        prompt: String,
        yes_target: usize,
        no_target: usize,
    },
    Dungeon {
        dungeon_id: u8,
        floor: u8,
    },
    Credits,
}

/// Stepwise ground script virtual machine operating over [`Progression`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptVm {
    program: Vec<ScriptOp>,
    pc: usize,
    waiting: Option<ScriptWait>,
    finished: bool,
    pub current_map: Option<u16>,
}

impl ScriptVm {
    #[must_use]
    pub fn new(program: Vec<ScriptOp>) -> Self {
        Self {
            program,
            pc: 0,
            waiting: None,
            finished: false,
            current_map: None,
        }
    }

    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    #[must_use]
    pub fn waiting(&self) -> Option<&ScriptWait> {
        self.waiting.as_ref()
    }

    /// Executes instructions until a UI wait (`Text`, `YesNo`, `Dungeon`, `Credits`) or `End`.
    pub fn step(&mut self, prog: &mut Progression) -> Option<&ScriptWait> {
        if self.waiting.is_some() || self.finished {
            return self.waiting.as_ref();
        }
        let mut steps = 0usize;
        while !self.finished && steps < 1024 {
            steps += 1;
            let Some(op) = self.program.get(self.pc).cloned() else {
                self.finished = true;
                break;
            };
            self.pc += 1;
            match op {
                ScriptOp::SetVar { offset, value } => prog.set_story_var_u8(offset, value),
                ScriptOp::SetFlag { offset, bit, value } => prog.set_story_flag(offset, bit, value),
                ScriptOp::BranchIfVar {
                    offset,
                    equals,
                    target,
                } => {
                    if prog.story_var_u8(offset) == equals {
                        self.pc = target;
                    }
                }
                ScriptOp::SetMap { map_id } => {
                    self.current_map = Some(map_id);
                    prog.set_story_var_u16(0x11, map_id);
                }
                ScriptOp::ShowText { speaker, text } => {
                    self.waiting = Some(ScriptWait::Text { speaker, text });
                    return self.waiting.as_ref();
                }
                ScriptOp::AskYesNo {
                    prompt,
                    yes_target,
                    no_target,
                } => {
                    self.waiting = Some(ScriptWait::YesNo {
                        prompt,
                        yes_target,
                        no_target,
                    });
                    return self.waiting.as_ref();
                }
                ScriptOp::EnterDungeon { dungeon_id, floor } => {
                    self.waiting = Some(ScriptWait::Dungeon { dungeon_id, floor });
                    return self.waiting.as_ref();
                }
                ScriptOp::UnlockFriendArea { area_id } => prog.set_friend_area(area_id, true),
                ScriptOp::AdvanceStory { chapter } => prog.set_story_var_u8(0x10, chapter),
                ScriptOp::GrantRankPoints { points } => {
                    prog.rescue_points = prog.rescue_points.saturating_add(points);
                }
                ScriptOp::ShowCredits => {
                    self.waiting = Some(ScriptWait::Credits);
                    return self.waiting.as_ref();
                }
                ScriptOp::End => {
                    self.finished = true;
                    break;
                }
            }
        }
        self.waiting.as_ref()
    }

    /// Clears a `Text`, `Dungeon`, or `Credits` wait so execution resumes on the next `step`.
    pub fn advance_text(&mut self) {
        if !matches!(self.waiting, Some(ScriptWait::YesNo { .. })) {
            self.waiting = None;
        }
    }

    /// Resolves a `YesNo` prompt and jumps to `yes_target` or `no_target`.
    pub fn answer_yes_no(&mut self, yes: bool) {
        if let Some(ScriptWait::YesNo {
            yes_target,
            no_target,
            ..
        }) = self.waiting.take()
        {
            self.pc = if yes { yes_target } else { no_target };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_vm_executes_vars_yes_no_branch_dungeon_and_credits() {
        let mut prog = Progression::new();
        let program = vec![
            ScriptOp::SetVar {
                offset: 0x20,
                value: 1,
            },
            ScriptOp::SetMap { map_id: 13 },
            ScriptOp::AskYesNo {
                prompt: String::from("Enter Tiny Woods?"),
                yes_target: 4,
                no_target: 3,
            },
            ScriptOp::End,
            ScriptOp::UnlockFriendArea { area_id: 7 },
            ScriptOp::AdvanceStory { chapter: 2 },
            ScriptOp::EnterDungeon {
                dungeon_id: 0,
                floor: 1,
            },
            ScriptOp::ShowCredits,
            ScriptOp::End,
        ];

        let mut vm = ScriptVm::new(program);
        assert!(matches!(vm.step(&mut prog), Some(ScriptWait::YesNo { .. })));
        assert_eq!(prog.story_var_u8(0x20), 1);
        assert_eq!(vm.current_map, Some(13));

        vm.answer_yes_no(true);
        assert_eq!(
            vm.step(&mut prog),
            Some(&ScriptWait::Dungeon {
                dungeon_id: 0,
                floor: 1,
            })
        );
        assert!(prog.owns_friend_area(7));
        assert_eq!(prog.story_var_u8(0x10), 2);

        vm.advance_text();
        assert_eq!(vm.step(&mut prog), Some(&ScriptWait::Credits));
        vm.advance_text();
        assert_eq!(vm.step(&mut prog), None);
        assert!(vm.is_finished());
    }
}
