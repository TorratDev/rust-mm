//! Deterministic ground-mode script VM (`docs/re/scripts.md`, `docs/re/script-opcodes.md`).
//!
//! Runs one frame per [`ScriptVm::step_frame`] call with no floats, no `HashMap`/`HashSet`,
//! and all randomness routed through [`GlobalRng`].

use std::collections::BTreeMap;

use rescue_formats::script::ScriptCommand;
use serde::{Deserialize, Serialize};

use super::vars::{
    ComputedVars, LOCAL_VAR_COUNT, ScriptVars, VAR_DUNGEON_ENTER, VAR_DUNGEON_RESULT,
    VAR_GROUND_MAP, VAR_GROUND_PLACE, VAR_WARP_LOCK, apply_arith, eval_compare,
};
use crate::rng::GlobalRng;

/// Maximum instructions executed by a single context in one frame (infinite-loop guard).
const MAX_STEPS_PER_CONTEXT: usize = 512;
/// Number of sync tokens (`0..0x80`).
const SYNC_TOKEN_COUNT: usize = 128;

/// Identifies a script in [`ScriptLibrary`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ScriptId {
    /// Entry in the ARM9 loader table (`0..406`).
    Loader(u16),
    /// Entry in a bank overlay (`bank`, `group`, `sector`, list `index`).
    Bank {
        bank: u16,
        group: u16,
        sector: u8,
        index: u16,
    },
}

/// A parsed or hand-built script plus resolved text lines indexed by command position.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptProgram {
    pub commands: Vec<ScriptCommand>,
    pub strings: BTreeMap<usize, String>,
}

impl ScriptProgram {
    #[must_use]
    pub fn new(commands: Vec<ScriptCommand>) -> Self {
        Self {
            commands,
            strings: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn with_strings(commands: Vec<ScriptCommand>, strings: BTreeMap<usize, String>) -> Self {
        Self { commands, strings }
    }

    /// Resolves the display string for command `idx` (inline or fallback label).
    #[must_use]
    pub fn text_at(&self, idx: usize) -> String {
        self.strings
            .get(&idx)
            .cloned()
            .unwrap_or_else(|| format!("[msg #{idx}]"))
    }
}

/// Deterministic script store keyed by [`ScriptId`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptLibrary {
    pub scripts: BTreeMap<ScriptId, ScriptProgram>,
}

impl ScriptLibrary {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, id: ScriptId, program: ScriptProgram) {
        self.scripts.insert(id, program);
    }

    #[must_use]
    pub fn get(&self, id: &ScriptId) -> Option<&ScriptProgram> {
        self.scripts.get(id)
    }
}

/// Context owner kind (`ctx+8`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextKind {
    Main = 0,
    Lives = 1,
    Object = 2,
    Effect = 3,
}

/// Stepper state (`ctx+0x26`, `FUN_021461D0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextState {
    Idle = 0,
    Suspended = 1,
    Waiting = 2,
    Running = 3,
    Finished = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitState {
    None,
    Frames(i32),
    SyncToken {
        token: u8,
        case_dispatch: bool,
    },
    SyncHandshake {
        token: u8,
        result: i32,
    },
    Dialogue,
    Choice {
        result_var: Option<u16>,
        case_dispatch: bool,
    },
    ActorMove,
    ActorTurn,
    Camera,
    ScreenFade,
    Special(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActorMoveState {
    pub target_x: i32,
    pub target_y: i32,
    pub speed: i32,
    pub frames_left: i32,
    pub turn_to_move: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActorTurnState {
    pub target_facing: u8,
    pub frames_left: i32,
}

/// One script execution context (main, lives, object, or effect).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptContext {
    pub kind: ContextKind,
    pub owner_id: i16,
    pub state: ContextState,
    pub active: Option<ScriptId>,
    pub cursor: usize,
    pub group: i16,
    pub sector: i8,
    pub saved_return: Option<(ScriptId, usize, i16, i8)>,
    pub pending: Option<ScriptId>,
    pub locals: [i16; LOCAL_VAR_COUNT],
    pub wait: WaitState,
    pub last_opcode: u8,
    pub anim_id: i16,
    pub facing: u8,
    /// Position in 1/256-pixel units.
    pub pos: (i32, i32),
    /// Vertical height in 1/256-pixel units.
    pub height: i32,
    pub move_state: Option<ActorMoveState>,
    pub turn_state: Option<ActorTurnState>,
}

impl ScriptContext {
    #[must_use]
    pub fn new(kind: ContextKind, owner_id: i16) -> Self {
        Self {
            kind,
            owner_id,
            state: ContextState::Idle,
            active: None,
            cursor: 0,
            group: 0,
            sector: 0,
            saved_return: None,
            pending: None,
            locals: [0; LOCAL_VAR_COUNT],
            wait: WaitState::None,
            last_opcode: 0,
            anim_id: 0x807u16 as i16,
            facing: 0,
            pos: (0, 0),
            height: 0,
            move_state: None,
            turn_state: None,
        }
    }

    /// Installs `script` immediately on this context and enters `Running`.
    pub fn install_immediate(&mut self, script: ScriptId, group: i16, sector: i8) {
        self.active = Some(script);
        self.cursor = 0;
        self.group = group;
        self.sector = sector;
        self.saved_return = None;
        self.wait = WaitState::None;
        self.state = ContextState::Running;
    }

    /// Queues `script` into the pending slot (`FUN_02147C48`).
    pub fn install_pending(&mut self, script: ScriptId) {
        if self.state == ContextState::Idle {
            self.install_immediate(script, self.group, self.sector);
        } else {
            self.pending = Some(script);
        }
    }

    fn finish_script(&mut self) {
        if let Some(next) = self.pending.take() {
            self.install_immediate(next, self.group, self.sector);
        } else {
            self.active = None;
            self.cursor = 0;
            self.saved_return = None;
            self.wait = WaitState::None;
            self.state = ContextState::Idle;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncToken {
    pub signalled: bool,
    pub result: i32,
}

/// Active dialogue box / choice menu state for rendering in `apps/game`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DialogueState {
    pub open: bool,
    pub speaker_name: String,
    pub portrait_slot: Option<(u8, u8)>,
    pub text: String,
    pub choices: Vec<(String, i32)>,
    pub choice_cursor: usize,
    pub is_yes_no: bool,
}

/// Script-driven camera state (`0x0215D2F0`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptCamera {
    pub target_kind: u8,
    pub target_id: i16,
    /// `0` = attach/fixed, `1..=3` = timed moves.
    pub mode: u8,
    pub frames_left: i32,
    pub speed: i32,
    pub pos: (i32, i32),
    pub target_pos: (i32, i32),
    pub shake: (i32, i32),
    pub shake_frames: i32,
}

/// Screen fade state (`0x22`–`0x28`, `0x42`–`0x43`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FadeState {
    pub alpha: u8,
    pub start_alpha: u8,
    pub target_alpha: u8,
    pub total_frames: i32,
    pub frames_left: i32,
    pub color: [u8; 3],
}

/// Events emitted by [`ScriptVm::step_frame`] for the host game/sim loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScriptEvent {
    ModeTransition {
        mode: i16,
        arg_b: u8,
        arg_c: i16,
    },
    RequestDungeonEntry {
        dungeon: i16,
        param: i16,
    },
    MapChanged {
        map_id: i16,
        bank: i16,
    },
    BankLoaded {
        bank: i16,
        group: i16,
        sector: i8,
        is_1e: bool,
    },
    LayerLoad {
        layer: u8,
        group: i16,
        sector: i8,
    },
    LayerCancel {
        layer: u8,
        group: i16,
        sector: i8,
    },
    DialogueOpened {
        text: String,
        speaker: String,
    },
    DialogueClosed,
    ChoiceOpened {
        prompt: String,
        options: Vec<String>,
    },
    PortraitChanged {
        slot: u8,
        expression: u8,
    },
    ScreenFade {
        target_alpha: u8,
        frames: i32,
    },
    Bgm {
        id: i32,
        fade: i16,
        stop: bool,
    },
    ScriptSpecial {
        id: u8,
        param_c: i16,
        param_a: i32,
    },
    UnhandledOpcode {
        opcode: u8,
        context_kind: ContextKind,
    },
}

/// Complete ground-mode script virtual machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptVm {
    pub main: ScriptContext,
    pub lives: Vec<ScriptContext>,
    pub objects: Vec<ScriptContext>,
    pub effects: Vec<ScriptContext>,
    pub tokens: [SyncToken; SYNC_TOKEN_COUNT],
    pub tokens_dirty: bool,
    pub dialogue: DialogueState,
    pub camera: ScriptCamera,
    pub fade: FadeState,
    pub current_bank: u16,
    pub current_map: i16,
    pub last_choice_result: Option<i32>,
    pub pending_special_result: Option<i32>,
    events: Vec<ScriptEvent>,
}

impl Default for ScriptVm {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptVm {
    #[must_use]
    pub fn new() -> Self {
        Self {
            main: ScriptContext::new(ContextKind::Main, 0),
            lives: Vec::new(),
            objects: Vec::new(),
            effects: Vec::new(),
            tokens: [SyncToken::default(); SYNC_TOKEN_COUNT],
            tokens_dirty: false,
            dialogue: DialogueState::default(),
            camera: ScriptCamera::default(),
            fade: FadeState::default(),
            current_bank: 0,
            current_map: -1,
            last_choice_result: None,
            pending_special_result: None,
            events: Vec::new(),
        }
    }

    /// Ensures a lives context exists for `owner_id` and returns its index.
    pub fn ensure_lives(&mut self, owner_id: i16) -> usize {
        if let Some(pos) = self.lives.iter().position(|c| c.owner_id == owner_id) {
            pos
        } else {
            self.lives
                .push(ScriptContext::new(ContextKind::Lives, owner_id));
            self.lives.len() - 1
        }
    }

    /// Ensures an object context exists for `owner_id` and returns its index.
    pub fn ensure_object(&mut self, owner_id: i16) -> usize {
        if let Some(pos) = self.objects.iter().position(|c| c.owner_id == owner_id) {
            pos
        } else {
            self.objects
                .push(ScriptContext::new(ContextKind::Object, owner_id));
            self.objects.len() - 1
        }
    }

    /// Starts a loader script on the main context.
    pub fn start_loader(&mut self, loader_idx: u16) {
        self.main
            .install_immediate(ScriptId::Loader(loader_idx), 0, 0);
    }

    /// Starts any script on the main context.
    pub fn start_main(&mut self, script: ScriptId, group: i16, sector: i8) {
        self.main.install_immediate(script, group, sector);
    }

    /// True if no context is actively running or waiting (main & actors idle/finished/suspended).
    #[must_use]
    pub fn is_idle(&self) -> bool {
        let busy =
            |c: &ScriptContext| matches!(c.state, ContextState::Running | ContextState::Waiting);
        !busy(&self.main)
            && !self.lives.iter().any(busy)
            && !self.objects.iter().any(busy)
            && !self.effects.iter().any(busy)
    }

    /// Maps map ID to bank ID (`FUN_0214D1F0`: maps 3 and 4 fold to bank 3).
    #[must_use]
    pub const fn map_to_bank(map_id: i16) -> u16 {
        match map_id {
            3 | 4 => 3,
            m if m >= 0 => m as u16,
            _ => 0,
        }
    }

    /// Advances the VM by one 60 Hz frame, returning all events emitted this frame.
    pub fn step_frame(
        &mut self,
        lib: &ScriptLibrary,
        vars: &mut ScriptVars,
        computed: &mut ComputedVars,
        rng: &mut GlobalRng,
        confirm_pressed: bool,
        choice_delta: i8,
    ) -> Vec<ScriptEvent> {
        self.events.clear();

        // 1. Advance screen fade and camera interpolation/shake.
        self.advance_fade();
        self.advance_camera();

        // 2. Process dialogue/choice player input.
        let mut choice_confirmed: Option<(usize, i32)> = None;
        let mut dialogue_confirmed = false;
        if self.dialogue.open {
            if !self.dialogue.choices.is_empty() {
                let n = self.dialogue.choices.len();
                if choice_delta > 0 {
                    self.dialogue.choice_cursor = (self.dialogue.choice_cursor + 1) % n;
                } else if choice_delta < 0 {
                    self.dialogue.choice_cursor = (self.dialogue.choice_cursor + n - 1) % n;
                }
                if confirm_pressed {
                    let idx = self.dialogue.choice_cursor.min(n - 1);
                    let val = self.dialogue.choices[idx].1;
                    self.last_choice_result = Some(val);
                    choice_confirmed = Some((idx, val));
                    self.dialogue.open = false;
                    self.dialogue.choices.clear();
                    self.events.push(ScriptEvent::DialogueClosed);
                }
            } else if confirm_pressed {
                dialogue_confirmed = true;
                self.dialogue.open = false;
                self.events.push(ScriptEvent::DialogueClosed);
            }
        }

        // 3. Release signalled sync tokens (`FUN_0214074C`).
        let released_tokens = self.consume_signalled_tokens();

        // 4. Step Main, then Lives, Objects, Effects.
        self.step_context_kind(
            ContextKind::Main,
            0,
            lib,
            vars,
            computed,
            rng,
            &released_tokens,
            dialogue_confirmed,
            choice_confirmed,
        );
        for i in 0..self.lives.len() {
            self.step_context_kind(
                ContextKind::Lives,
                i,
                lib,
                vars,
                computed,
                rng,
                &released_tokens,
                dialogue_confirmed,
                choice_confirmed,
            );
        }
        for i in 0..self.objects.len() {
            self.step_context_kind(
                ContextKind::Object,
                i,
                lib,
                vars,
                computed,
                rng,
                &released_tokens,
                dialogue_confirmed,
                choice_confirmed,
            );
        }
        for i in 0..self.effects.len() {
            self.step_context_kind(
                ContextKind::Effect,
                i,
                lib,
                vars,
                computed,
                rng,
                &released_tokens,
                dialogue_confirmed,
                choice_confirmed,
            );
        }

        std::mem::take(&mut self.events)
    }

    fn consume_signalled_tokens(&mut self) -> [Option<i32>; SYNC_TOKEN_COUNT] {
        let mut out = [None; SYNC_TOKEN_COUNT];
        if !self.tokens_dirty {
            return out;
        }
        for (i, tok) in self.tokens.iter_mut().enumerate() {
            if tok.signalled {
                out[i] = Some(tok.result);
                tok.signalled = false;
            }
        }
        self.tokens_dirty = false;
        out
    }

    fn advance_fade(&mut self) {
        if self.fade.frames_left > 0 {
            self.fade.frames_left -= 1;
            if self.fade.frames_left == 0 || self.fade.total_frames <= 0 {
                self.fade.alpha = self.fade.target_alpha;
            } else {
                let done = self.fade.total_frames - self.fade.frames_left;
                let start = i32::from(self.fade.start_alpha);
                let end = i32::from(self.fade.target_alpha);
                self.fade.alpha = (start + (end - start) * done / self.fade.total_frames) as u8;
            }
        }
    }

    fn advance_camera(&mut self) {
        if self.camera.shake_frames > 0 {
            self.camera.shake_frames -= 1;
            let sign = if self.camera.shake_frames % 2 == 0 {
                2
            } else {
                -2
            };
            self.camera.shake = (sign, 0);
            if self.camera.shake_frames == 0 {
                self.camera.shake = (0, 0);
            }
        }
        if self.camera.mode != 0 {
            if self.camera.frames_left > 1 {
                let dx = (self.camera.target_pos.0 - self.camera.pos.0) / self.camera.frames_left;
                let dy = (self.camera.target_pos.1 - self.camera.pos.1) / self.camera.frames_left;
                self.camera.pos.0 += dx;
                self.camera.pos.1 += dy;
                self.camera.frames_left -= 1;
            } else {
                self.camera.pos = self.camera.target_pos;
                self.camera.frames_left = 0;
                self.camera.mode = 0;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn step_context_kind(
        &mut self,
        kind: ContextKind,
        idx: usize,
        lib: &ScriptLibrary,
        vars: &mut ScriptVars,
        computed: &mut ComputedVars,
        rng: &mut GlobalRng,
        released_tokens: &[Option<i32>; SYNC_TOKEN_COUNT],
        dialogue_confirmed: bool,
        choice_confirmed: Option<(usize, i32)>,
    ) {
        // Advance actor movement/turn ticks if waiting.
        let camera_idle = self.camera.mode == 0;
        let fade_done = self.fade.frames_left == 0;
        let pending_special = self.pending_special_result;
        {
            let ctx = self.ctx_mut(kind, idx);
            if ctx.state == ContextState::Waiting {
                let resumed_val = Self::poll_wait(
                    ctx,
                    camera_idle,
                    fade_done,
                    released_tokens,
                    dialogue_confirmed,
                    choice_confirmed,
                    pending_special,
                );
                match resumed_val {
                    WaitResolution::StillWaiting => return,
                    WaitResolution::Continue => {
                        ctx.wait = WaitState::None;
                        ctx.state = ContextState::Running;
                    }
                    WaitResolution::CaseDispatch(val) => {
                        let result_var = match ctx.wait {
                            WaitState::Choice { result_var, .. } => result_var,
                            _ => None,
                        };
                        let do_case = match ctx.wait {
                            WaitState::SyncToken { case_dispatch, .. }
                            | WaitState::Choice { case_dispatch, .. } => case_dispatch,
                            _ => true,
                        };
                        if let Some(vid) = result_var {
                            vars.set(vid, val, &mut ctx.locals, computed);
                        }
                        ctx.wait = WaitState::None;
                        ctx.state = ContextState::Running;
                        if do_case
                            && let Some(id) = ctx.active
                            && let Some(prog) = lib.get(&id)
                        {
                            Self::case_dispatch(ctx, prog, val, vars, computed);
                        }
                    }
                }
            }
        }

        // Run up to MAX_STEPS_PER_CONTEXT commands while Running.
        for _ in 0..MAX_STEPS_PER_CONTEXT {
            let (is_running, active_id, cursor) = {
                let ctx = self.ctx(kind, idx);
                (ctx.state == ContextState::Running, ctx.active, ctx.cursor)
            };
            if !is_running {
                break;
            }
            let Some(id) = active_id else {
                self.ctx_mut(kind, idx).state = ContextState::Idle;
                break;
            };
            let Some(prog) = lib.get(&id) else {
                self.ctx_mut(kind, idx).finish_script();
                break;
            };
            let Some(&cmd) = prog.commands.get(cursor) else {
                self.ctx_mut(kind, idx).finish_script();
                break;
            };

            {
                let ctx = self.ctx_mut(kind, idx);
                ctx.cursor += 1;
                ctx.last_opcode = cmd.opcode;
            }

            let step_outcome =
                self.exec_command(kind, idx, cursor, cmd, prog, lib, vars, computed, rng);
            match step_outcome {
                ExecOutcome::Continue => {}
                ExecOutcome::Wait(w) => {
                    let ctx = self.ctx_mut(kind, idx);
                    ctx.wait = w;
                    ctx.state = ContextState::Waiting;
                    break;
                }
                ExecOutcome::Suspend => {
                    self.ctx_mut(kind, idx).state = ContextState::Suspended;
                    break;
                }
                ExecOutcome::Finish => {
                    self.ctx_mut(kind, idx).state = ContextState::Finished;
                    break;
                }
                ExecOutcome::End => {
                    self.ctx_mut(kind, idx).finish_script();
                    break;
                }
            }
        }
    }

    fn poll_wait(
        ctx: &mut ScriptContext,
        camera_idle: bool,
        fade_done: bool,
        released_tokens: &[Option<i32>; SYNC_TOKEN_COUNT],
        dialogue_confirmed: bool,
        choice_confirmed: Option<(usize, i32)>,
        pending_special: Option<i32>,
    ) -> WaitResolution {
        match ctx.wait {
            WaitState::None => WaitResolution::Continue,
            WaitState::Frames(left) => {
                if left <= 1 {
                    WaitResolution::Continue
                } else {
                    ctx.wait = WaitState::Frames(left - 1);
                    WaitResolution::StillWaiting
                }
            }
            WaitState::SyncToken { token, .. } => {
                let idx = usize::from(token) & 0x7F;
                if let Some(res) = released_tokens[idx] {
                    WaitResolution::CaseDispatch(res)
                } else {
                    WaitResolution::StillWaiting
                }
            }
            WaitState::SyncHandshake { token, .. } => {
                let idx = usize::from(token) & 0x7F;
                if let Some(res) = released_tokens[idx] {
                    WaitResolution::CaseDispatch(res)
                } else {
                    WaitResolution::StillWaiting
                }
            }
            WaitState::Dialogue => {
                if dialogue_confirmed {
                    WaitResolution::Continue
                } else {
                    WaitResolution::StillWaiting
                }
            }
            WaitState::Choice { .. } => {
                if let Some((_, val)) = choice_confirmed {
                    WaitResolution::CaseDispatch(val)
                } else {
                    WaitResolution::StillWaiting
                }
            }
            WaitState::ActorMove => {
                if let Some(mut mv) = ctx.move_state {
                    if mv.frames_left > 1 {
                        let dx = (mv.target_x - ctx.pos.0) / mv.frames_left;
                        let dy = (mv.target_y - ctx.pos.1) / mv.frames_left;
                        ctx.pos.0 += dx;
                        ctx.pos.1 += dy;
                        mv.frames_left -= 1;
                        ctx.move_state = Some(mv);
                        WaitResolution::StillWaiting
                    } else {
                        ctx.pos = (mv.target_x, mv.target_y);
                        ctx.move_state = None;
                        WaitResolution::Continue
                    }
                } else {
                    WaitResolution::Continue
                }
            }
            WaitState::ActorTurn => {
                if let Some(mut trn) = ctx.turn_state {
                    if trn.frames_left > 1 {
                        trn.frames_left -= 1;
                        ctx.turn_state = Some(trn);
                        WaitResolution::StillWaiting
                    } else {
                        ctx.facing = trn.target_facing & 7;
                        ctx.turn_state = None;
                        WaitResolution::Continue
                    }
                } else {
                    WaitResolution::Continue
                }
            }
            WaitState::Camera => {
                if camera_idle {
                    WaitResolution::Continue
                } else {
                    WaitResolution::StillWaiting
                }
            }
            WaitState::ScreenFade => {
                if fade_done {
                    WaitResolution::Continue
                } else {
                    WaitResolution::StillWaiting
                }
            }
            WaitState::Special(_) => WaitResolution::CaseDispatch(pending_special.unwrap_or(0)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_command(
        &mut self,
        kind: ContextKind,
        idx: usize,
        cmd_idx: usize,
        cmd: ScriptCommand,
        prog: &ScriptProgram,
        lib: &ScriptLibrary,
        vars: &mut ScriptVars,
        computed: &mut ComputedVars,
        rng: &mut GlobalRng,
    ) -> ExecOutcome {
        let op = cmd.opcode;
        match op {
            // Unused / no-op / labels
            0x00 | 0x40 | 0x96 | 0xF2..=0xF6 => ExecOutcome::Continue,
            // End / Suspend / Finish
            0xEF => ExecOutcome::End,
            0xF0 => ExecOutcome::Suspend,
            0xF1 => ExecOutcome::Finish,

            // 0x01: Mode transition
            0x01 => {
                self.events.push(ScriptEvent::ModeTransition {
                    mode: cmd.a_i16(),
                    arg_b: cmd.arg,
                    arg_c: cmd.param,
                });
                ExecOutcome::Continue
            }
            // 0x02 / 0x1F: Request dungeon entry
            0x02 => {
                let d = if cmd.a_i16() == -1 {
                    vars.get(VAR_DUNGEON_ENTER, &self.ctx(kind, idx).locals, computed) as i16
                } else {
                    cmd.a_i16()
                };
                self.events.push(ScriptEvent::RequestDungeonEntry {
                    dungeon: d,
                    param: cmd.param,
                });
                let case_val = if cmd.a_i16() == -1 { 0 } else { 1 };
                Self::case_dispatch(self.ctx_mut(kind, idx), prog, case_val, vars, computed);
                ExecOutcome::Continue
            }
            0x1F => {
                let d = vars.get(VAR_DUNGEON_ENTER, &self.ctx(kind, idx).locals, computed) as i16;
                self.events.push(ScriptEvent::RequestDungeonEntry {
                    dungeon: d,
                    param: cmd.param,
                });
                ExecOutcome::Continue
            }
            // 0x08 / 0x09: Set ground map
            0x08 | 0x09 => {
                let map_id = cmd.a_i16();
                self.current_map = map_id;
                let bank = if op == 0x08 {
                    Self::map_to_bank(map_id)
                } else {
                    map_id.max(0) as u16
                };
                self.current_bank = bank;
                let ctx = self.ctx_mut(kind, idx);
                vars.set(VAR_GROUND_MAP, i32::from(map_id), &mut ctx.locals, computed);
                vars.set(
                    VAR_GROUND_PLACE,
                    i32::from(map_id),
                    &mut ctx.locals,
                    computed,
                );
                self.events.push(ScriptEvent::MapChanged {
                    map_id,
                    bank: bank as i16,
                });
                ExecOutcome::Continue
            }
            // 0x0C..=0x10: Layer loads
            0x0C..=0x10 => {
                let (group, sector) = {
                    let ctx = self.ctx(kind, idx);
                    (
                        resolve_group(cmd.param, ctx.group),
                        resolve_sector(cmd.arg, ctx.sector),
                    )
                };
                self.events.push(ScriptEvent::LayerLoad {
                    layer: op - 0x0C,
                    group,
                    sector,
                });
                ExecOutcome::Continue
            }
            // 0x11..=0x18: Layer cancels
            0x11..=0x18 => {
                let (group, sector) = {
                    let ctx = self.ctx(kind, idx);
                    (
                        resolve_group(cmd.param, ctx.group),
                        resolve_sector(cmd.arg, ctx.sector),
                    )
                };
                self.events.push(ScriptEvent::LayerCancel {
                    layer: op - 0x11,
                    group,
                    sector,
                });
                ExecOutcome::Continue
            }
            // 0x1B / 0x1C / 0x20: Install loader script in pending slot
            0x1B | 0x1C => {
                let target = ScriptId::Loader(cmd.param.max(0) as u16);
                self.main.install_pending(target);
                ExecOutcome::Continue
            }
            0x20 => {
                let target = ScriptId::Loader(cmd.param.max(0) as u16);
                self.ctx_mut(kind, idx).install_pending(target);
                ExecOutcome::Continue
            }
            // 0x1D / 0x1E / 0xEC: Load bank (and run its entry script if present in library)
            0x1D | 0x1E => {
                let map_id = if cmd.a_i16() < 0 {
                    self.current_map
                } else {
                    cmd.a_i16()
                };
                let bank = Self::map_to_bank(map_id);
                let (group, sector) = {
                    let ctx = self.ctx(kind, idx);
                    (
                        resolve_group(cmd.param, ctx.group),
                        resolve_sector(cmd.arg, ctx.sector),
                    )
                };
                let changed = self.current_bank != bank;
                self.current_bank = bank;
                self.events.push(ScriptEvent::BankLoaded {
                    bank: bank as i16,
                    group,
                    sector,
                    is_1e: op == 0x1E,
                });
                let target = ScriptId::Bank {
                    bank,
                    group: group.max(0) as u16,
                    sector: sector.max(0) as u8,
                    index: 0,
                };
                if lib.get(&target).is_some() {
                    self.ctx_mut(kind, idx)
                        .install_immediate(target, group, sector);
                }
                if changed && kind != ContextKind::Main {
                    ExecOutcome::Finish
                } else {
                    ExecOutcome::Continue
                }
            }
            0xEC => {
                let val = vars.get(
                    cmd.param.max(0) as u16,
                    &self.ctx(kind, idx).locals,
                    computed,
                );
                let bank = Self::map_to_bank(val as i16);
                self.current_bank = bank;
                self.events.push(ScriptEvent::BankLoaded {
                    bank: bank as i16,
                    group: 0,
                    sector: 0,
                    is_1e: false,
                });
                let target = ScriptId::Bank {
                    bank,
                    group: 0,
                    sector: 0,
                    index: 0,
                };
                if lib.get(&target).is_some() {
                    self.ctx_mut(kind, idx).install_immediate(target, 0, 0);
                }
                ExecOutcome::Continue
            }

            // 0x22..=0x28, 0x42, 0x43: Screen fades / effects
            0x22..=0x28 | 0x42 | 0x43 => {
                let frames = if cmd.param < 0 {
                    30
                } else {
                    i32::from(cmd.param).max(1)
                };
                let target_alpha = match op {
                    0x22 | 0x42 => 0,
                    0x23 | 0x43 => 255,
                    _ => (cmd.a & 0xFF) as u8,
                };
                self.fade.start_alpha = self.fade.alpha;
                self.fade.target_alpha = target_alpha;
                self.fade.total_frames = frames;
                self.fade.frames_left = frames;
                self.events.push(ScriptEvent::ScreenFade {
                    target_alpha,
                    frames,
                });
                if cmd.arg != 0 && matches!(op, 0x22..=0x28) {
                    ExecOutcome::Wait(WaitState::ScreenFade)
                } else {
                    ExecOutcome::Continue
                }
            }
            // 0x29..=0x2B: Message box params
            0x29..=0x2B => ExecOutcome::Continue,
            // 0x2C: Message wait key
            0x2C => {
                if self.dialogue.open {
                    ExecOutcome::Wait(WaitState::Dialogue)
                } else {
                    ExecOutcome::Continue
                }
            }
            // 0x2D: Bind speaker / name placeholder
            0x2D => {
                self.dialogue.speaker_name = match cmd.arg {
                    0 => String::new(),
                    1..=3 => format!("Actor #{}", self.ctx(kind, idx).owner_id),
                    _ => format!("Speaker #{}", cmd.a_i16()),
                };
                ExecOutcome::Continue
            }
            // 0x2E / 0x2F: Portrait slot
            0x2E | 0x2F => {
                let slot = cmd.param.max(0) as u8;
                let expr = (cmd.a & 0xFF) as u8;
                self.dialogue.portrait_slot = Some((slot, expr));
                self.events.push(ScriptEvent::PortraitChanged {
                    slot,
                    expression: expr,
                });
                ExecOutcome::Continue
            }
            // 0x30 / 0x31: Close / force message box
            0x30 | 0x31 => {
                self.dialogue.open = false;
                self.dialogue.choices.clear();
                self.events.push(ScriptEvent::DialogueClosed);
                ExecOutcome::Continue
            }
            // 0x32..=0x39: Show dialogue text
            0x32..=0x39 => {
                if op == 0x37 {
                    self.dialogue.speaker_name.clear();
                    self.dialogue.portrait_slot = None;
                }
                let text = prog.text_at(cmd_idx);
                self.dialogue.open = true;
                self.dialogue.text = text.clone();
                self.dialogue.choices.clear();
                self.dialogue.is_yes_no = false;
                self.events.push(ScriptEvent::DialogueOpened {
                    text,
                    speaker: self.dialogue.speaker_name.clone(),
                });
                ExecOutcome::Wait(WaitState::Dialogue)
            }
            // 0x3A: Yes/No question
            0x3A => {
                let prompt = prog.text_at(cmd_idx);
                self.dialogue.open = true;
                self.dialogue.text = prompt.clone();
                self.dialogue.choices = vec![("Yes".to_string(), 1), ("No".to_string(), 0)];
                self.dialogue.choice_cursor = if cmd.arg != 0 { 0 } else { 1 };
                self.dialogue.is_yes_no = true;
                self.events.push(ScriptEvent::ChoiceOpened {
                    prompt,
                    options: vec!["Yes".to_string(), "No".to_string()],
                });
                ExecOutcome::Wait(WaitState::Choice {
                    result_var: None,
                    case_dispatch: true,
                })
            }
            // 0x3B: Script special
            0x3B => {
                self.events.push(ScriptEvent::ScriptSpecial {
                    id: cmd.arg,
                    param_c: cmd.param,
                    param_a: cmd.a,
                });
                let val = self.pending_special_result.unwrap_or(0);
                Self::case_dispatch(self.ctx_mut(kind, idx), prog, val, vars, computed);
                ExecOutcome::Continue
            }
            // 0x3C..=0x3F: Query / name entry
            0x3C..=0x3F => {
                let prompt = prog.text_at(cmd_idx);
                self.dialogue.open = true;
                self.dialogue.text = prompt.clone();
                self.dialogue.choices = vec![("Confirm".to_string(), 1)];
                self.dialogue.choice_cursor = 0;
                self.dialogue.is_yes_no = false;
                self.events.push(ScriptEvent::ChoiceOpened {
                    prompt,
                    options: vec!["Confirm".to_string()],
                });
                ExecOutcome::Wait(WaitState::Choice {
                    result_var: None,
                    case_dispatch: true,
                })
            }
            // 0x41, 0x44..=0x4E: Audio / BGM
            0x41 | 0x49..=0x4E => ExecOutcome::Continue,
            0x44..=0x48 => {
                let stop = matches!(op, 0x47 | 0x48) || cmd.a == 0x3E7;
                let fade = if cmd.param < 0 { 30 } else { cmd.param };
                self.events.push(ScriptEvent::Bgm {
                    id: cmd.a,
                    fade,
                    stop,
                });
                ExecOutcome::Continue
            }

            // 0x4F..=0x95: Actor commands
            0x4F => {
                self.ctx_mut(kind, idx).pending = None;
                ExecOutcome::Continue
            }
            0x50 | 0x51 => ExecOutcome::Continue,
            0x52 | 0x53 => {
                if op == 0x53 && (cmd.a & 0x400) != 0 {
                    self.ctx_mut(kind, idx).pending = None;
                }
                ExecOutcome::Continue
            }
            0x54 => {
                if cmd.param != 0 {
                    self.ctx_mut(kind, idx).anim_id = cmd.param;
                }
                ExecOutcome::Continue
            }
            0x55..=0x57 => ExecOutcome::Continue,
            0x58 => {
                let ctx = self.ctx_mut(kind, idx);
                ctx.pos = (cmd.a << 8, cmd.b << 8);
                let frames = i32::from(cmd.arg);
                if frames > 0 {
                    ExecOutcome::Wait(WaitState::Frames(frames))
                } else {
                    ExecOutcome::Continue
                }
            }
            0x59 => {
                let ctx = self.ctx_mut(kind, idx);
                ctx.pos.0 += i32::from(cmd.param) << 8;
                ctx.pos.1 += cmd.a << 8;
                let frames = i32::from(cmd.arg);
                if frames > 0 {
                    ExecOutcome::Wait(WaitState::Frames(frames))
                } else {
                    ExecOutcome::Continue
                }
            }
            0x5A => {
                let x = if cmd.param > 0 {
                    rng.int(i32::from(cmd.param)) << 8
                } else {
                    0
                };
                let y = if cmd.a > 0 { rng.int(cmd.a) << 8 } else { 0 };
                self.ctx_mut(kind, idx).pos = (x, y);
                ExecOutcome::Continue
            }
            0x5B..=0x5D => ExecOutcome::Continue,
            0x5E => {
                let (x, y, h, f) = {
                    let l = &self.ctx(kind, idx).locals;
                    (
                        vars.get(super::vars::VAR_ACTOR_SAVE_BASE, l, computed),
                        vars.get(super::vars::VAR_ACTOR_SAVE_BASE + 1, l, computed),
                        vars.get(super::vars::VAR_ACTOR_SAVE_BASE + 2, l, computed),
                        vars.get(super::vars::VAR_ACTOR_SAVE_BASE + 3, l, computed) as u8,
                    )
                };
                let ctx = self.ctx_mut(kind, idx);
                ctx.pos = (x, y);
                ctx.height = h;
                ctx.facing = f & 7;
                ExecOutcome::Continue
            }
            0x5F => {
                let (x, y, h, f) = {
                    let ctx = self.ctx(kind, idx);
                    (ctx.pos.0, ctx.pos.1, ctx.height, i32::from(ctx.facing))
                };
                let mut dummy_l = [0i16; LOCAL_VAR_COUNT];
                vars.set(super::vars::VAR_ACTOR_SAVE_BASE, x, &mut dummy_l, computed);
                vars.set(
                    super::vars::VAR_ACTOR_SAVE_BASE + 1,
                    y,
                    &mut dummy_l,
                    computed,
                );
                vars.set(
                    super::vars::VAR_ACTOR_SAVE_BASE + 2,
                    h,
                    &mut dummy_l,
                    computed,
                );
                vars.set(
                    super::vars::VAR_ACTOR_SAVE_BASE + 3,
                    f,
                    &mut dummy_l,
                    computed,
                );
                ExecOutcome::Continue
            }
            0x60 => {
                self.ctx_mut(kind, idx).height = cmd.a << 8;
                ExecOutcome::Continue
            }
            // Walks & Slides (0x61..=0x88)
            0x61..=0x88 => {
                let frames = if (0x71..=0x7C).contains(&op) {
                    i32::from(cmd.param).max(1)
                } else {
                    i32::from(cmd.arg).max(1)
                };
                let ctx = self.ctx_mut(kind, idx);
                let (tx, ty) = if matches!(op, 0x61 | 0x69 | 0x71 | 0x77 | 0x7D | 0x83) {
                    (cmd.a << 8, cmd.b << 8)
                } else if matches!(op, 0x62 | 0x6A | 0x72 | 0x78 | 0x7E | 0x84) {
                    (ctx.pos.0 + (cmd.a << 8), ctx.pos.1 + (cmd.b << 8))
                } else {
                    ctx.pos
                };
                ctx.move_state = Some(ActorMoveState {
                    target_x: tx,
                    target_y: ty,
                    speed: i32::from(cmd.param).max(1),
                    frames_left: frames,
                    turn_to_move: op >= 0x69,
                });
                ExecOutcome::Wait(WaitState::ActorMove)
            }
            0x89 | 0x8B => {
                let dir = if op == 0x8B {
                    cmd.param as u8
                } else {
                    (cmd.a & 0xFF) as u8
                };
                self.ctx_mut(kind, idx).facing = dir & 7;
                ExecOutcome::Continue
            }
            0x8A | 0x8C..=0x92 => {
                if op == 0x8A || op == 0x8D {
                    let ctx = self.ctx_mut(kind, idx);
                    ctx.facing = (ctx.facing.wrapping_add(cmd.arg)) & 7;
                }
                ExecOutcome::Continue
            }
            0x93..=0x95 => {
                let ctx = self.ctx_mut(kind, idx);
                ctx.turn_state = Some(ActorTurnState {
                    target_facing: (cmd.arg) & 7,
                    frames_left: i32::from(cmd.param).max(1),
                });
                ExecOutcome::Wait(WaitState::ActorTurn)
            }

            // 0x97..=0xA3: Camera commands
            0x97 => {
                self.camera.shake_frames = i32::from(cmd.param).max(1);
                ExecOutcome::Continue
            }
            0x98..=0x9A => {
                self.camera.mode = 0;
                self.camera.target_kind = kind as u8;
                self.camera.target_id = self.ctx(kind, idx).owner_id;
                if op == 0x99 {
                    self.camera.pos = self.ctx(kind, idx).pos;
                }
                ExecOutcome::Continue
            }
            0x9B..=0xA3 => {
                let frames = i32::from(cmd.param).max(1);
                self.camera.mode = if op <= 0x9D {
                    1
                } else if op <= 0xA0 {
                    2
                } else {
                    3
                };
                self.camera.frames_left = frames;
                self.camera.target_pos = self.ctx(kind, idx).pos;
                if op == 0xA3 {
                    ExecOutcome::Wait(WaitState::Camera)
                } else {
                    ExecOutcome::Continue
                }
            }

            // 0xA4..=0xB2: Variable & flag writers
            0xA4 => {
                vars.reset_var(cmd.param.max(0) as u16, &mut self.ctx_mut(kind, idx).locals);
                ExecOutcome::Continue
            }
            0xA5 => {
                vars.clear_var(cmd.param.max(0) as u16, &mut self.ctx_mut(kind, idx).locals);
                ExecOutcome::Continue
            }
            0xA6 => {
                let id = cmd.param.max(0) as u16;
                let ctx = self.ctx_mut(kind, idx);
                let cur = vars.get(id, &ctx.locals, computed);
                let next = apply_arith(cmd.arg, cur, cmd.a, rng);
                vars.set(id, next, &mut ctx.locals, computed);
                ExecOutcome::Continue
            }
            0xA7 => {
                let dst = cmd.param.max(0) as u16;
                let src = cmd.a_i16().max(0) as u16;
                let ctx = self.ctx_mut(kind, idx);
                let cur = vars.get(dst, &ctx.locals, computed);
                let rhs = vars.get(src, &ctx.locals, computed);
                let next = apply_arith(cmd.arg, cur, rhs, rng);
                vars.set(dst, next, &mut ctx.locals, computed);
                ExecOutcome::Continue
            }
            0xA8 => {
                let id = cmd.param.max(0) as u16;
                let index = cmd.a.max(0) as usize;
                let ctx = self.ctx_mut(kind, idx);
                vars.set_elem(id, index, cmd.b, &mut ctx.locals, computed);
                ExecOutcome::Continue
            }
            0xA9 => {
                vars.set_scenario(cmd.param.max(0) as u16, cmd.a as u8, cmd.b as u8);
                ExecOutcome::Continue
            }
            0xAA => {
                let _ = vars.advance_scenario(cmd.param.max(0) as u16, cmd.a as u8);
                ExecOutcome::Continue
            }
            0xAB => {
                let ctx = self.ctx_mut(kind, idx);
                vars.set(VAR_DUNGEON_ENTER, cmd.a, &mut ctx.locals, computed);
                vars.set(
                    VAR_DUNGEON_RESULT,
                    i32::from(cmd.param),
                    &mut ctx.locals,
                    computed,
                );
                ExecOutcome::Continue
            }
            0xAC => {
                let ctx = self.ctx_mut(kind, idx);
                vars.set(
                    VAR_WARP_LOCK,
                    i32::from(cmd.param),
                    &mut ctx.locals,
                    computed,
                );
                ExecOutcome::Continue
            }
            0xAD..=0xB1 => {
                let bit = cmd.param.max(0) as u16;
                let enable = cmd.arg != 0;
                match op {
                    0xAE | 0xB0 => vars.set_quest(bit, enable),
                    0xAF => vars.set_friend_area(bit, enable),
                    _ => {}
                }
                ExecOutcome::Continue
            }
            0xB2 => ExecOutcome::Continue,

            // 0xB3..=0xBF: Conditional label branches
            0xB3 => {
                let val = vars.get(
                    cmd.param.max(0) as u16,
                    &self.ctx(kind, idx).locals,
                    computed,
                );
                if val == cmd.a {
                    Self::jump_label(self.ctx_mut(kind, idx), prog, i16::from(cmd.arg));
                }
                ExecOutcome::Continue
            }
            0xB4 => {
                let val = vars.get(
                    cmd.a_i16().max(0) as u16,
                    &self.ctx(kind, idx).locals,
                    computed,
                );
                if eval_compare(cmd.arg, val, cmd.b) {
                    Self::jump_label(self.ctx_mut(kind, idx), prog, cmd.param);
                }
                ExecOutcome::Continue
            }
            0xB5 => {
                let l = &self.ctx(kind, idx).locals;
                let lhs = vars.get(cmd.a_i16().max(0) as u16, l, computed);
                let rhs = vars.get(cmd.b_i16().max(0) as u16, l, computed);
                if eval_compare(cmd.arg, lhs, rhs) {
                    Self::jump_label(self.ctx_mut(kind, idx), prog, cmd.param);
                }
                ExecOutcome::Continue
            }
            0xB6 => {
                let val = vars.get_elem(
                    cmd.a_i16().max(0) as u16,
                    cmd.b.max(0) as usize,
                    &self.ctx(kind, idx).locals,
                    computed,
                );
                if val != 0 {
                    Self::jump_label(self.ctx_mut(kind, idx), prog, cmd.param);
                }
                ExecOutcome::Continue
            }
            0xB7 => {
                let sum = vars.get_sum(
                    cmd.a_i16().max(0) as u16,
                    &self.ctx(kind, idx).locals,
                    computed,
                );
                if eval_compare(cmd.arg, sum, cmd.b) {
                    Self::jump_label(self.ctx_mut(kind, idx), prog, cmd.param);
                }
                ExecOutcome::Continue
            }
            0xB8 => {
                if vars.scenario_before(cmd.param.max(0) as u16, cmd.a as u8, cmd.b as i16) {
                    Self::jump_label(self.ctx_mut(kind, idx), prog, i16::from(cmd.arg));
                }
                ExecOutcome::Continue
            }
            0xB9 => {
                if vars.scenario_exact(cmd.param.max(0) as u16, cmd.a as u8, cmd.b as i16) {
                    Self::jump_label(self.ctx_mut(kind, idx), prog, i16::from(cmd.arg));
                }
                ExecOutcome::Continue
            }
            0xBA => {
                if vars.scenario_past(cmd.param.max(0) as u16, cmd.a as u8, cmd.b as i16) {
                    Self::jump_label(self.ctx_mut(kind, idx), prog, i16::from(cmd.arg));
                }
                ExecOutcome::Continue
            }
            0xBB => {
                if vars.check_story_flag(cmd.param.max(0) as u16, 0) {
                    Self::jump_label(self.ctx_mut(kind, idx), prog, i16::from(cmd.arg));
                }
                ExecOutcome::Continue
            }
            0xBC..=0xBF => ExecOutcome::Continue,

            // 0xC0..=0xCB: Value ops -> case dispatch (`FUN_021405B4`)
            0xC0..=0xCB => {
                let val = self.eval_value_op(kind, idx, cmd, vars, computed, rng);
                Self::case_dispatch(self.ctx_mut(kind, idx), prog, val, vars, computed);
                ExecOutcome::Continue
            }
            0xCC..=0xCE => ExecOutcome::Continue,

            // 0xCF: Message variant by variable value (followed by 0xD0 / 0xD1 records)
            0xCF => {
                let val = vars.get(
                    cmd.param.max(0) as u16,
                    &self.ctx(kind, idx).locals,
                    computed,
                );
                let mut chosen: Option<usize> = None;
                let mut default_idx: Option<usize> = None;
                let mut scan = self.ctx(kind, idx).cursor;
                while let Some(rec) = prog.commands.get(scan) {
                    match rec.opcode {
                        0xD0 => {
                            if chosen.is_none() && rec.a == val {
                                chosen = Some(scan);
                            }
                            scan += 1;
                        }
                        0xD1 => {
                            if default_idx.is_none() {
                                default_idx = Some(scan);
                            }
                            scan += 1;
                        }
                        _ => break,
                    }
                }
                self.ctx_mut(kind, idx).cursor = scan;
                if let Some(msg_idx) = chosen.or(default_idx) {
                    let text = prog.text_at(msg_idx);
                    self.dialogue.open = true;
                    self.dialogue.text = text.clone();
                    self.dialogue.choices.clear();
                    self.events.push(ScriptEvent::DialogueOpened {
                        text,
                        speaker: self.dialogue.speaker_name.clone(),
                    });
                    ExecOutcome::Wait(WaitState::Dialogue)
                } else {
                    ExecOutcome::Continue
                }
            }
            0xD0 | 0xD1 => ExecOutcome::Continue,

            // 0xD2..=0xD8: Choice menu built from following 0xD9 records
            0xD2..=0xD8 => {
                let mut scan = self.ctx(kind, idx).cursor;
                // Skip optional 0xD0/0xD1 title variants on 0xD6..=0xD8.
                while let Some(rec) = prog.commands.get(scan) {
                    if matches!(rec.opcode, 0xD0 | 0xD1) {
                        scan += 1;
                    } else {
                        break;
                    }
                }
                let mut options = Vec::new();
                let mut labels = Vec::new();
                while let Some(rec) = prog.commands.get(scan) {
                    if rec.opcode == 0xD9 {
                        let label = prog.text_at(scan);
                        labels.push(label.clone());
                        options.push((label, rec.a));
                        scan += 1;
                    } else {
                        break;
                    }
                }
                self.ctx_mut(kind, idx).cursor = scan;
                let prompt = prog.text_at(cmd_idx);
                if options.is_empty() {
                    options.push(("OK".to_string(), 0));
                    labels.push("OK".to_string());
                }
                self.dialogue.open = true;
                self.dialogue.text = prompt.clone();
                self.dialogue.choices = options;
                self.dialogue.choice_cursor = 0;
                self.dialogue.is_yes_no = false;
                self.events.push(ScriptEvent::ChoiceOpened {
                    prompt,
                    options: labels,
                });
                let result_var = if cmd.param >= 0 {
                    Some(cmd.param as u16)
                } else {
                    None
                };
                ExecOutcome::Wait(WaitState::Choice {
                    result_var,
                    case_dispatch: true,
                })
            }
            0xD9 => ExecOutcome::Continue,

            // 0xDA..=0xE5: Waits and Sync tokens
            0xDA => ExecOutcome::Wait(WaitState::Choice {
                result_var: None,
                case_dispatch: true,
            }),
            0xDB => {
                let frames = i32::from(cmd.param);
                if frames > 0 {
                    ExecOutcome::Wait(WaitState::Frames(frames))
                } else {
                    ExecOutcome::Continue
                }
            }
            0xDC => {
                let base = i32::from(cmd.param);
                let span = cmd.a - base;
                let frames = if span > 0 { base + rng.int(span) } else { base };
                if frames > 0 {
                    ExecOutcome::Wait(WaitState::Frames(frames))
                } else {
                    ExecOutcome::Continue
                }
            }
            0xDD => {
                if self.ctx(kind, idx).move_state.is_some() {
                    ExecOutcome::Wait(WaitState::ActorMove)
                } else {
                    ExecOutcome::Continue
                }
            }
            0xDE => {
                if self.ctx(kind, idx).turn_state.is_some() {
                    ExecOutcome::Wait(WaitState::ActorTurn)
                } else {
                    ExecOutcome::Continue
                }
            }
            0xDF | 0xE0 => {
                if self.fade.frames_left > 0 {
                    ExecOutcome::Wait(WaitState::ScreenFade)
                } else {
                    ExecOutcome::Continue
                }
            }
            0xE1 | 0xE2 => ExecOutcome::Continue,
            0xE3 => {
                let token = (cmd.param & 0x7F) as u8;
                if token == 0 && !self.dialogue.open {
                    Self::case_dispatch(self.ctx_mut(kind, idx), prog, 0, vars, computed);
                    ExecOutcome::Continue
                } else {
                    ExecOutcome::Wait(WaitState::SyncToken {
                        token,
                        case_dispatch: true,
                    })
                }
            }
            0xE4 => {
                let token = (cmd.param & 0x7F) as u8;
                self.tokens[usize::from(token)] = SyncToken {
                    signalled: true,
                    result: 0,
                };
                self.tokens_dirty = true;
                ExecOutcome::Continue
            }
            0xE5 => {
                let token = (cmd.param & 0x7F) as u8;
                self.tokens[usize::from(token)].result = i32::from(cmd.arg);
                ExecOutcome::Wait(WaitState::SyncHandshake {
                    token,
                    result: i32::from(cmd.arg),
                })
            }

            // 0xE6..=0xEE: Sub-routine jumps and returns
            0xE6 => {
                let ctx = self.ctx_mut(kind, idx);
                if let Some(id) = ctx.active {
                    ctx.saved_return = Some((id, ctx.cursor, ctx.group, ctx.sector));
                }
                Self::jump_label(ctx, prog, cmd.param);
                ExecOutcome::Continue
            }
            0xE7 => {
                Self::jump_label(self.ctx_mut(kind, idx), prog, cmd.param);
                ExecOutcome::Continue
            }
            0xE8 => {
                let target = ScriptId::Loader(cmd.param.max(0) as u16);
                let ctx = self.ctx_mut(kind, idx);
                if let Some(id) = ctx.active {
                    ctx.saved_return = Some((id, ctx.cursor, ctx.group, ctx.sector));
                }
                if lib.get(&target).is_some() {
                    ctx.active = Some(target);
                    ctx.cursor = 0;
                }
                ExecOutcome::Continue
            }
            0xE9 => {
                let target = ScriptId::Loader(cmd.param.max(0) as u16);
                let ctx = self.ctx_mut(kind, idx);
                if lib.get(&target).is_some() {
                    ctx.active = Some(target);
                    ctx.cursor = 0;
                }
                ExecOutcome::Continue
            }
            0xEA => {
                let (group, sector) = {
                    let ctx = self.ctx(kind, idx);
                    (
                        resolve_group(cmd.param, ctx.group),
                        resolve_sector(cmd.arg, ctx.sector),
                    )
                };
                let target = ScriptId::Bank {
                    bank: self.current_bank,
                    group: group.max(0) as u16,
                    sector: sector.max(0) as u8,
                    index: 0,
                };
                let ctx = self.ctx_mut(kind, idx);
                if let Some(id) = ctx.active {
                    ctx.saved_return = Some((id, ctx.cursor, ctx.group, ctx.sector));
                }
                if lib.get(&target).is_some() {
                    ctx.active = Some(target);
                    ctx.cursor = 0;
                    ctx.group = group;
                    ctx.sector = sector;
                }
                ExecOutcome::Continue
            }
            0xEB => {
                let (group, sector) = {
                    let ctx = self.ctx(kind, idx);
                    (
                        resolve_group(cmd.param, ctx.group),
                        resolve_sector(cmd.arg, ctx.sector),
                    )
                };
                let target = ScriptId::Bank {
                    bank: self.current_bank,
                    group: group.max(0) as u16,
                    sector: sector.max(0) as u8,
                    index: 0,
                };
                let ctx = self.ctx_mut(kind, idx);
                if lib.get(&target).is_some() {
                    ctx.active = Some(target);
                    ctx.cursor = 0;
                    ctx.group = group;
                    ctx.sector = sector;
                }
                ExecOutcome::Continue
            }
            0xED => {
                self.ctx_mut(kind, idx).saved_return = None;
                ExecOutcome::Continue
            }
            0xEE => {
                let ctx = self.ctx_mut(kind, idx);
                if let Some((ret_id, ret_cur, ret_grp, ret_sec)) = ctx.saved_return.take() {
                    ctx.active = Some(ret_id);
                    ctx.cursor = ret_cur;
                    ctx.group = ret_grp;
                    ctx.sector = ret_sec;
                    ExecOutcome::Continue
                } else {
                    ExecOutcome::End
                }
            }

            _ => {
                self.events.push(ScriptEvent::UnhandledOpcode {
                    opcode: op,
                    context_kind: kind,
                });
                ExecOutcome::Continue
            }
        }
    }

    fn eval_value_op(
        &self,
        kind: ContextKind,
        idx: usize,
        cmd: ScriptCommand,
        vars: &ScriptVars,
        computed: &ComputedVars,
        rng: &mut GlobalRng,
    ) -> i32 {
        let l = &self.ctx(kind, idx).locals;
        match cmd.opcode {
            0xC0 => vars.get(cmd.param.max(0) as u16, l, computed),
            0xC1 => {
                let lhs = vars.get(cmd.param.max(0) as u16, l, computed);
                apply_arith(cmd.arg, lhs, cmd.a, rng)
            }
            0xC2 => {
                let lhs = vars.get(cmd.param.max(0) as u16, l, computed);
                let rhs = vars.get(cmd.a_i16().max(0) as u16, l, computed);
                apply_arith(cmd.arg, lhs, rhs, rng)
            }
            0xC3 => {
                if cmd.param > 0 {
                    rng.int(i32::from(cmd.param))
                } else {
                    0
                }
            }
            0xC4 => i32::from(vars.get_pair(cmd.param.max(0) as u16).0),
            0xC5 => i32::from(vars.get_pair(cmd.param.max(0) as u16).1),
            0xC7 => i32::from(self.ctx(kind, idx).facing),
            _ => 0,
        }
    }

    fn jump_label(ctx: &mut ScriptContext, prog: &ScriptProgram, label_id: i16) {
        for (i, c) in prog.commands.iter().enumerate() {
            if matches!(c.opcode, 0x00 | 0xF6) {
                break;
            }
            if c.opcode == 0xF4 && c.param == label_id {
                ctx.cursor = i + 1;
                return;
            }
        }
    }

    fn case_dispatch(
        ctx: &mut ScriptContext,
        prog: &ScriptProgram,
        value: i32,
        vars: &ScriptVars,
        computed: &ComputedVars,
    ) {
        let mut scan = ctx.cursor;
        let mut matched_label: Option<i16> = None;
        while let Some(c) = prog.commands.get(scan) {
            match c.opcode {
                0xCC => {
                    if matched_label.is_none() && value == c.a {
                        matched_label = Some(c.param);
                    }
                    scan += 1;
                }
                0xCD => {
                    if matched_label.is_none() && eval_compare(c.arg, value, c.a) {
                        matched_label = Some(c.param);
                    }
                    scan += 1;
                }
                0xCE => {
                    if matched_label.is_none() {
                        let rhs = vars.get(c.a_i16().max(0) as u16, &ctx.locals, computed);
                        if eval_compare(c.arg, value, rhs) {
                            matched_label = Some(c.param);
                        }
                    }
                    scan += 1;
                }
                _ => break,
            }
        }
        ctx.cursor = scan;
        if let Some(lbl) = matched_label {
            Self::jump_label(ctx, prog, lbl);
        }
    }

    fn ctx(&self, kind: ContextKind, idx: usize) -> &ScriptContext {
        match kind {
            ContextKind::Main => &self.main,
            ContextKind::Lives => &self.lives[idx],
            ContextKind::Object => &self.objects[idx],
            ContextKind::Effect => &self.effects[idx],
        }
    }

    fn ctx_mut(&mut self, kind: ContextKind, idx: usize) -> &mut ScriptContext {
        match kind {
            ContextKind::Main => &mut self.main,
            ContextKind::Lives => &mut self.lives[idx],
            ContextKind::Object => &mut self.objects[idx],
            ContextKind::Effect => &mut self.effects[idx],
        }
    }
}

const fn resolve_group(param: i16, current: i16) -> i16 {
    if param < 0 { current } else { param }
}

const fn resolve_sector(arg: u8, current: i8) -> i8 {
    let s = arg as i8;
    if s < 0 { current } else { s }
}

enum WaitResolution {
    StillWaiting,
    Continue,
    CaseDispatch(i32),
}

enum ExecOutcome {
    Continue,
    Wait(WaitState),
    Suspend,
    Finish,
    End,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::vars::{LOCAL_VAR_BASE, VAR_SCENARIO_MAIN};

    fn cmd(opcode: u8, arg: u8, param: i16, a: i32, b: i32) -> ScriptCommand {
        ScriptCommand {
            opcode,
            arg,
            param,
            a,
            b,
            words: [0; 3],
        }
    }

    #[test]
    fn subroutine_call_switch_wait_and_sync_tokens() {
        let mut lib = ScriptLibrary::new();
        // Loader 1: subroutine sets EVENT_LOCAL = 42 and returns.
        lib.insert(
            ScriptId::Loader(1),
            ScriptProgram::new(vec![cmd(0xA6, 0, 0x3B, 42, 0), cmd(0xEE, 0, 0, 0, 0)]),
        );
        // Loader 0: call Loader 1, wait 2 frames, switch on EVENT_LOCAL, set SCENARIO_MAIN,
        // wait on token 3 (signalled by lives actor 1), then end.
        lib.insert(
            ScriptId::Loader(0),
            ScriptProgram::new(vec![
                cmd(0xE8, 0, 1, 0, 0),    // call Loader(1)
                cmd(0xDB, 0, 2, 0, 0),    // wait 2 frames
                cmd(0xC0, 0, 0x3B, 0, 0), // switch EVENT_LOCAL
                cmd(0xCC, 0, 10, 42, 0),  // case 42 -> label 10
                cmd(0xEF, 0, 0, 0, 0),    // default end
                cmd(0xF4, 0, 10, 0, 0),   // label 10
                cmd(0xA9, 0, 0x04, 2, 1), // SCENARIO_MAIN = (2, 1)
                cmd(0xE3, 0, 3, 0, 0),    // wait token 3
                cmd(0xA9, 0, 0x04, 2, 2), // SCENARIO_MAIN = (2, 2)
                cmd(0xEF, 0, 0, 0, 0),
            ]),
        );
        // Actor script on bank (0,0,0,0): wait 3 frames, signal token 3, end.
        let actor_script = ScriptId::Bank {
            bank: 0,
            group: 0,
            sector: 0,
            index: 0,
        };
        lib.insert(
            actor_script,
            ScriptProgram::new(vec![
                cmd(0xDB, 0, 3, 0, 0),
                cmd(0xE4, 0, 3, 0, 0),
                cmd(0xEF, 0, 0, 0, 0),
            ]),
        );

        let mut vm = ScriptVm::new();
        vm.start_loader(0);
        let l_idx = vm.ensure_lives(1);
        vm.lives[l_idx].install_immediate(actor_script, 0, 0);

        let mut vars = ScriptVars::default();
        let mut computed = ComputedVars::default();
        let mut rng = GlobalRng::from_state(12345);

        // Step 6 frames deterministically.
        for _ in 0..6 {
            vm.step_frame(&lib, &mut vars, &mut computed, &mut rng, false, 0);
        }
        assert_eq!(vars.get_pair(VAR_SCENARIO_MAIN), (2, 2));
        assert!(vm.is_idle());
    }

    #[test]
    fn dialogue_and_choice_menu_write_variable_and_dispatch() {
        let mut lib = ScriptLibrary::new();
        let mut strings = BTreeMap::new();
        strings.insert(0, "Welcome!".to_string());
        strings.insert(1, "Pick one".to_string());
        strings.insert(2, "First".to_string());
        strings.insert(3, "Second".to_string());
        lib.insert(
            ScriptId::Loader(0),
            ScriptProgram::with_strings(
                vec![
                    cmd(0x37, 0, -1, 0, 0),                    // dialogue
                    cmd(0xD2, 0, LOCAL_VAR_BASE as i16, 0, 0), // menu writes LOCAL0
                    cmd(0xD9, 0, 0, 10, 0),                    // item 0 -> 10
                    cmd(0xD9, 0, 0, 20, 0),                    // item 1 -> 20
                    cmd(0xCC, 0, 5, 20, 0),                    // case 20 -> label 5
                    cmd(0xEF, 0, 0, 0, 0),
                    cmd(0xF4, 0, 5, 0, 0),
                    cmd(0xA9, 0, 0x04, 3, 0), // SCENARIO_MAIN = (3, 0)
                    cmd(0xEF, 0, 0, 0, 0),
                ],
                strings,
            ),
        );

        let mut vm = ScriptVm::new();
        vm.start_loader(0);
        let mut vars = ScriptVars::default();
        let mut computed = ComputedVars::default();
        let mut rng = GlobalRng::from_state(1);

        let ev = vm.step_frame(&lib, &mut vars, &mut computed, &mut rng, false, 0);
        assert!(
            ev.iter()
                .any(|e| matches!(e, ScriptEvent::DialogueOpened { .. }))
        );
        assert!(vm.dialogue.open);

        // Confirm dialogue -> opens choice menu.
        let ev = vm.step_frame(&lib, &mut vars, &mut computed, &mut rng, true, 0);
        assert!(
            ev.iter()
                .any(|e| matches!(e, ScriptEvent::ChoiceOpened { .. }))
        );
        assert_eq!(vm.dialogue.choices.len(), 2);

        // Move down to "Second" (value 20) and confirm.
        vm.step_frame(&lib, &mut vars, &mut computed, &mut rng, false, 1);
        vm.step_frame(&lib, &mut vars, &mut computed, &mut rng, true, 0);
        assert_eq!(vm.last_choice_result, Some(20));
        assert_eq!(vars.get_pair(VAR_SCENARIO_MAIN), (3, 0));
    }
}
