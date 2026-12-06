# Instructions for Claude

## Decompiling and inspecting the ARM9 and overlays

Use **ghidra-cli** to decompile functions, look up cross-references and read notes in the
`rescue-arm9` Ghidra project. Do not drive Ghidra by hand or use other decompilers. The
project contains the retail ARM9 and all 145 overlays at their real addresses, so
decompiling from it gives correct addresses.

- Tool: [ghidra-cli](https://github.com/akiselev/ghidra-cli) (v0.2.2 is the tested version).
- Setup and the commands: [`docs/ghidra-setup.md`](docs/ghidra-setup.md#6-ghidra-cli).
- For read-only questions (what a function does, who refers to an address), search the text
  export in `~/rescue-re/export` first, if its `STAMP` file exists. It is ghidra-cli output
  from the same project: [`docs/ghidra-setup.md`](docs/ghidra-setup.md#7-text-export-for-read-only-questions).
  Start a bridge only for what the export cannot answer.
- Record what you find as evidence in `docs/re/` (addresses, xrefs, and emulator checks marked
  apart from guesses), as described in [`docs/roadmap.md`](docs/roadmap.md).

## Shell helpers for agents

[`docs/agent-api.md`](docs/agent-api.md) lists helpers (`source scripts/agent.sh`) for the export,
GitHub and hc sessions. Chain them in one shell command and print only the result. Create issues
with `scripts/gh-issue.sh`, never bare `gh issue create`, so the parent, blocked-by links,
labels and assignee are set, not only mentioned in the body.
Open PRs with `scripts/gh-pr.sh --closes <n>` (solves the issue) or `--refs <n>` (part of it),
never bare `gh pr create`: it puts the `Closes`/`Refs` line first, assigns `@me`, and rejects
a Refs body that would close the issue.

## Discrepancy fixes

Never fix a golden-trace or behavior discrepancy by tuning numbers; every fix must cite Blue evidence (`ghidra-cli` / `~/rescue-re/export` or `rescue-emu-probe`), and update the matching `docs/re/` note (and `docs/blue-vs-red.md` when it differs from Red). See [`docs/re/workflow.md`](docs/re/workflow.md#discrepancy-investigation).

## Project rules

All sessions and contributors must follow these rules (see [`docs/legal.md`](docs/legal.md) and [`docs/roadmap.md`](docs/roadmap.md#engineering-principles) for background):

- **Sim determinism (`crates/sim`, `crates/data`):** integer or fixed-point math only (no `f32` or `f64`), no `HashMap` iteration in logic paths (use `Vec`, `BTreeMap`, or `IndexMap`), and no SDL or platform dependencies.
- **Parsers and protocol code (`crates/nds`, `crates/formats`, `crates/trace`, `crates/save`):** must not panic on malformed input. Return a `Result` with context, and never `unwrap`, `expect`, or index into input bytes without bounds checks.
- **Legal hygiene and never-committed files:** never commit ROM data (`*.nds`, `*.gba`, `*.srl`), extracted assets, save files or savestates, `reference/` contents (`pret/pmd-red`), emulator dumps from the retail ROM, or Ghidra projects and exports (`*.gpr`, `*.rep/`, `*.gzf`, `rescue-re/ghidra` logs). Use the neutral `rescue` prefix (`rescue-*`, no "Pokémon" or Nintendo trademarks in crate, binary, or package names). Dumps are identified by SHA-1; tests that need a ROM must skip cleanly when none is configured ([`docs/rom-tests.md`](docs/rom-tests.md)).
- **`pmd-red` is read-only:** read and cite `pret/pmd-red` (`tools/fetch_pmd_red.sh` into `reference/`); never copy its code or data.
- **Docs style:** write links as standard Markdown (`[text](file.md)`), with no `[[wikilinks]]` and no YAML frontmatter. Record reverse-engineering findings in `docs/re/` using [`docs/templates/re-finding.md`](docs/templates/re-finding.md).
- **Evidence tags (single set everywhere):**
  - `[blue-verified]` — reproduced in Blue's ARM9, overlays, or a retail emulator trace, with an address and routine or trace reference.
  - `[red-hypothesis]` — from `pret/pmd-red` (read-only), not yet confirmed in Blue.
  - `[lead]` — inferred or a pointer to investigate, not yet reproduced.
- **PR wording (`Closes` vs `Refs`):** open PRs with `scripts/gh-pr.sh --closes <n>` or `--refs <n>`. In a `Refs` PR, never write `close`, `fix`, or `resolve` (in any tense) next to an issue number, even negated.
