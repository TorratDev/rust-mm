# Project home

Start here. This folder is an [Obsidian](https://obsidian.md) vault: open `docs/` as the vault. The same notes read normally on GitHub, so links use standard Markdown, not `[[wikilinks]]`.

## Plan and status
- **Status:** tracked in the [epic issues](https://github.com/TorratDev/rust-mm/issues?q=label%3Aepic) and [GitHub Releases](https://github.com/TorratDev/rust-mm/releases).
- [Roadmap](roadmap.md): goal, engineering principles, phases, and verification gates.
- [Verification log](verification.md): one entry per assumption (V1–V9), with evidence.
- [Plans](plans/README.md): one note per plan or decision that is too big for the roadmap.

## Reverse engineering (Blue)
- **Workflow & reference:** [Symbols](symbols.md), [Glossary](glossary.md), [Workflow](re/workflow.md), [Symbol naming](re/symbol-naming.md), [Probe environment](re/probe-environment.md), [Note template](re/note-template.md), [Ghidra setup](ghidra-setup.md), [References](references.md), [Blue vs Red](blue-vs-red.md).
- **Execution, I/O, UI & text:** [Execution model](re/execution-model.md), [I/O, screens & file loading](re/io.md), [UI screens](re/ui-screens.md), [Text engine](re/text-engine.md), [Sprite animations](re/sprite-anims.md), [Data tables](re/data-tables.md).
- **Ground mode, scripts & story:** [Ground BPC](re/ground-bpc.md), [Ground mode](re/ground-mode.md), [Script engine](re/scripts.md), [Script opcodes](re/script-opcodes.md), [Story flags](re/story-flags.md), [Missions & mail](re/missions.md).
- **Dungeon simulation:** [Structs](re/structs.md), [RNG](re/rng.md), [Turns](re/turns.md), [Visibility](re/visibility.md), [Combat](re/combat.md), [Move effects](re/move-effects.md), [Status effects](re/status.md), [AI](re/ai.md), [Items, traps & shops](re/items.md), [Progression](re/progression.md) (level-up, moves, recruiting, friend areas, IQ, evolution, quiz).
- **Floor generation:** [Dungeon generation](re/dungeon-generation.md), [Outer ring (case 3)](re/outer-ring-floor.md), [Layout cases 4, 6, 7](re/layout-cases-4-6-7.md), [Layout cases 5, 9](re/layout-cases-5-9.md), [Outer rooms (case 10)](re/layout-case-10.md), [Fixed rooms](re/fixed-rooms.md).

## File formats
- [Golden-trace format](golden-traces.md): versioned JSON Lines spec for the per-turn retail trace (#54).
- [Format index](formats/README.md): archive, compression, data, effects, graphics, maps, portraits, save, sprites, text, tilesets, NDS container.
- [File survey](file-survey.md): every file in the dump, tagged known, hypothesis or unknown.

## Progress
- [Progress maps](progress/README.md): generated code-size and port-coverage treemaps.

## Setup and policy
- [User setup guide](setup.md), [known limitations](limitations.md), [user README](user-readme.md).
- [Release builds & checklist](release.md), [profiling](profiling.md).
- [Legal](legal.md), [supported dumps](supported-dumps.md), [ROM tests](rom-tests.md).
- [Contributing](../CONTRIBUTING.md) and its evidence rules.

## Templates
- [Plan](templates/plan.md) and [RE finding](templates/re-finding.md). In Obsidian, use the Templates plugin to insert them.
