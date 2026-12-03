---
name: Discrepancy
about: Golden-trace or behavior mismatch between rescue-sim and Blue Rescue Team
title: "[Discrepancy] <scenario>: <field> at turn <N>"
labels: discrepancy
---

## Scenario

- **Scenario:** <!-- e.g. `movement` (`scripts/scenarios/movement.json`) -->
- **Input file:** <!-- e.g. `verification/v7-trace/movement_inputs.txt` -->
- **Command:** <!-- e.g. `cargo run -p rescue-trace-harness -- <trace.jsonl> --scenario scripts/scenarios/movement.json` -->

## First divergent turn

- **Turn / row:** <!-- 0-based row index and turn counter -->
- **Differing field(s):** <!-- e.g. `team[0].x`, `dungeonRng`, `actions[0].id` -->
- **Expected (Blue):** <!-- value from the golden trace -->
- **Actual (`rescue-sim`):** <!-- value from `rescue-sim` -->

## Suspected routine

- **Address / function:** <!-- e.g. `ov_0001::02140FAC` (`RunLeaderTurn_Async`) -->
- **Crate / module:** <!-- e.g. `crates/sim/src/turn.rs` -->

## Evidence

> A discrepancy is fixed **only with Blue evidence** (`ghidra-cli` / `~/rescue-re/export` decompilation or xref, or a `rescue-emu-probe` runtime check), never by tuning numbers. `pmd-red` code alone is a hypothesis, not evidence.

- **Source:** <!-- `~/rescue-re/export` (with STAMP date), `ghidra-cli` query, or `rescue-emu-probe` run -->
- **Findings:** <!-- address, xref, and what Blue actually does (no pasted decompiler output or ROM bytes) -->
- **Docs updated:** <!-- matching `docs/re/*.md` note, and `docs/blue-vs-red.md` if different from Red -->
