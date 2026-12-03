//! Golden-trace replay suite (#80).
//!
//! Replays every locally recorded golden trace from Blue through `rescue-trace-harness` and
//! reports per-subsystem pass/fail status with the first divergent turn for any failure.
//! Public CI has no ROM or traces, so the replay test skips cleanly there; non-ROM tests still
//! verify every scenario JSON definition and the report formatter.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use rescue_nds::rom::SUPPORTED_DUMPS;
use rescue_trace_harness::combat::{CombatSetup, replay_combat, replay_enemies, replay_items};
use rescue_trace_harness::floor::start_properties;
use rescue_trace_harness::scenario::parse_scenario;
use rescue_trace_harness::{
    Divergence, Replay, Scope, check_rom, render_divergence, render_sim_gap, replay_with,
};

const TRACES_DIR_ENV: &str = "RESCUE_TRACES_DIR";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplayMode {
    Leader,
    Combat,
    Enemies,
    Items,
}

#[derive(Debug, Clone, Copy)]
struct ScenarioEntry {
    name: &'static str,
    subsystem: &'static str,
    scenario_rel: &'static str,
    trace_file: &'static str,
    mode: ReplayMode,
}

const SCENARIOS: &[ScenarioEntry] = &[
    ScenarioEntry {
        name: "movement",
        subsystem: "movement",
        scenario_rel: "scripts/scenarios/movement.json",
        trace_file: "movement.jsonl",
        mode: ReplayMode::Leader,
    },
    ScenarioEntry {
        name: "combat_attack",
        subsystem: "combat",
        scenario_rel: "scripts/scenarios/combat_attack.json",
        trace_file: "combat_attack.jsonl",
        mode: ReplayMode::Combat,
    },
    ScenarioEntry {
        name: "status_effects",
        subsystem: "status",
        scenario_rel: "scripts/scenarios/status_effects.json",
        trace_file: "status_effects.jsonl",
        mode: ReplayMode::Enemies,
    },
    ScenarioEntry {
        name: "enemies_ai",
        subsystem: "ai",
        scenario_rel: "scripts/scenarios/enemies_ai.json",
        trace_file: "enemies_ai.jsonl",
        mode: ReplayMode::Enemies,
    },
    ScenarioEntry {
        name: "items_money",
        subsystem: "items",
        scenario_rel: "scripts/scenarios/items_money.json",
        trace_file: "items_money.jsonl",
        mode: ReplayMode::Items,
    },
    ScenarioEntry {
        name: "items_pickup_drop",
        subsystem: "items",
        scenario_rel: "scripts/scenarios/items_pickup_drop.json",
        trace_file: "items_pickup_drop.jsonl",
        mode: ReplayMode::Items,
    },
    ScenarioEntry {
        name: "items_berry",
        subsystem: "items",
        scenario_rel: "scripts/scenarios/items_berry.json",
        trace_file: "items_berry.jsonl",
        mode: ReplayMode::Items,
    },
    ScenarioEntry {
        name: "items_throw",
        subsystem: "items",
        scenario_rel: "scripts/scenarios/items_throw.json",
        trace_file: "items_throw.jsonl",
        mode: ReplayMode::Items,
    },
    ScenarioEntry {
        name: "map_generation",
        subsystem: "floor_gen",
        scenario_rel: "scripts/scenarios/map_generation.json",
        trace_file: "map_generation.jsonl",
        mode: ReplayMode::Leader,
    },
    ScenarioEntry {
        name: "level_up",
        subsystem: "progression",
        scenario_rel: "scripts/scenarios/level_up.json",
        trace_file: "level_up.jsonl",
        mode: ReplayMode::Enemies,
    },
    ScenarioEntry {
        name: "recruitment",
        subsystem: "recruitment",
        scenario_rel: "scripts/scenarios/recruitment.json",
        trace_file: "recruitment.jsonl",
        mode: ReplayMode::Enemies,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum ScenarioStatus {
    Pass { rows: usize },
    Divergence(Divergence),
    SimGap { row: usize, command: String },
    Skipped(String),
}

#[derive(Debug, Clone)]
struct ReportRow {
    name: String,
    subsystem: String,
    status: ScenarioStatus,
}

#[derive(Debug, Default)]
struct TraceReport {
    rows: Vec<ReportRow>,
}

impl TraceReport {
    fn push(&mut self, name: &str, subsystem: &str, status: ScenarioStatus) {
        self.rows.push(ReportRow {
            name: name.to_owned(),
            subsystem: subsystem.to_owned(),
            status,
        });
    }

    fn has_failures(&self) -> bool {
        self.rows.iter().any(|r| {
            matches!(
                r.status,
                ScenarioStatus::Divergence(_) | ScenarioStatus::SimGap { .. }
            )
        })
    }

    fn render(&self) -> String {
        let mut out = String::from("Golden-trace replay report:\n");
        for row in &self.rows {
            match &row.status {
                ScenarioStatus::Pass { rows } => {
                    let _ = writeln!(
                        out,
                        "  PASS    [{}] {}: {} rows",
                        row.subsystem, row.name, rows
                    );
                }
                ScenarioStatus::Skipped(reason) => {
                    let _ = writeln!(
                        out,
                        "  SKIP    [{}] {}: {}",
                        row.subsystem, row.name, reason
                    );
                }
                ScenarioStatus::Divergence(d) => {
                    let fields: Vec<&str> = d.diffs.iter().map(|f| f.path.as_str()).collect();
                    let _ = writeln!(
                        out,
                        "  FAIL    [{}] {}: divergence at row {} (frame {}, frac {}): {}",
                        row.subsystem,
                        row.name,
                        d.row,
                        d.frame,
                        d.fractional_turn,
                        fields.join(", ")
                    );
                    let _ = writeln!(out, "{}", render_divergence(d));
                }
                ScenarioStatus::SimGap { row: r, command } => {
                    let _ = writeln!(
                        out,
                        "  GAP     [{}] {}: {}",
                        row.subsystem,
                        row.name,
                        render_sim_gap(*r, command)
                    );
                }
            }
        }
        out
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("tests crate sits under repo root")
        .to_path_buf()
}

fn replay_one(
    entry: &ScenarioEntry,
    trace_path: &Path,
    rom: &[u8],
    rom_sha1: &str,
) -> ScenarioStatus {
    let file =
        File::open(trace_path).unwrap_or_else(|e| panic!("open {}: {e}", trace_path.display()));
    let trace = rescue_trace::read_trace(BufReader::new(file))
        .unwrap_or_else(|e| panic!("read {}: {e}", trace_path.display()));
    check_rom(&trace.header, SUPPORTED_DUMPS).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        rom_sha1, trace.header.rom.sha1,
        "configured ROM does not match trace dump for {}",
        entry.name
    );

    let scenario_path = repo_root().join(entry.scenario_rel);
    let scenario_text = std::fs::read_to_string(&scenario_path)
        .unwrap_or_else(|e| panic!("{}: {e}", scenario_path.display()));
    let scenario = parse_scenario(&scenario_text)
        .unwrap_or_else(|e| panic!("{}: {e}", scenario_path.display()));
    let floor = start_properties(rom, scenario).unwrap_or_else(|e| panic!("{e}"));

    let leader = trace
        .rows
        .first()
        .and_then(|row| row.team[0])
        .and_then(|e| u16::try_from(e.species).ok())
        .unwrap_or(1);

    let result = match entry.mode {
        ReplayMode::Leader => replay_with(&trace.rows, Some(&floor), Scope::Leader),
        ReplayMode::Combat => {
            let setup = CombatSetup::from_rom(rom, leader).unwrap_or_else(|e| panic!("{e}"));
            replay_combat(&trace.rows, Some(&floor), &setup)
        }
        ReplayMode::Enemies => {
            let setup = CombatSetup::from_rom(rom, leader).unwrap_or_else(|e| panic!("{e}"));
            replay_enemies(&trace.rows, Some(&floor), &setup)
        }
        ReplayMode::Items => {
            let setup = CombatSetup::from_rom(rom, leader).unwrap_or_else(|e| panic!("{e}"));
            replay_items(&trace.rows, Some(&floor), &setup)
        }
    }
    .unwrap_or_else(|e| panic!("replay {}: {e}", entry.name));

    match result {
        Replay::Match { rows } => ScenarioStatus::Pass { rows },
        Replay::Divergence(d) => ScenarioStatus::Divergence(d),
        Replay::SimGap { row, command } => ScenarioStatus::SimGap {
            row,
            command: command.to_owned(),
        },
    }
}

rescue_tests::rom_test! {
    fn golden_trace_suite_replays_all_recorded_traces(rom) {
        let traces_dir = std::env::var_os(TRACES_DIR_ENV)
            .map(PathBuf::from)
            .unwrap_or_else(|| rom.fixture_dir("traces"));

        let bytes = rom.read();
        let rom_sha1 = rom.sha1.to_string();
        let mut report = TraceReport::default();

        for entry in SCENARIOS {
            let trace_path = traces_dir.join(entry.trace_file);
            if !trace_path.is_file() {
                report.push(
                    entry.name,
                    entry.subsystem,
                    ScenarioStatus::Skipped(format!("no trace at {}", trace_path.display())),
                );
                continue;
            }
            let status = replay_one(entry, &trace_path, &bytes, &rom_sha1);
            report.push(entry.name, entry.subsystem, status);
        }

        let rendered = report.render();
        eprintln!("{rendered}");
        assert!(!report.has_failures(), "{rendered}");
    }
}

#[test]
fn all_scenario_definitions_parse_and_are_cataloged() {
    let root = repo_root();
    let scenarios_dir = root.join("scripts/scenarios");
    let catalog_text =
        std::fs::read_to_string(root.join("docs/scenarios.md")).expect("docs/scenarios.md");

    let mut seen_files = BTreeSet::new();
    for entry in std::fs::read_dir(&scenarios_dir).expect("read scripts/scenarios") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            let text = std::fs::read_to_string(&path).expect("read scenario json");
            parse_scenario(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let filename = path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(
                catalog_text.contains(&filename),
                "{filename} is missing from docs/scenarios.md"
            );
            seen_files.insert(filename);
        }
    }

    for entry in SCENARIOS {
        let filename = Path::new(entry.scenario_rel)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            seen_files.contains(&filename),
            "{filename} in SCENARIOS is missing on disk"
        );
    }
}

#[test]
fn trace_report_renders_pass_divergence_sim_gap_and_skip() {
    use rescue_trace_harness::FieldDiff;

    let mut report = TraceReport::default();
    report.push("movement", "movement", ScenarioStatus::Pass { rows: 42 });
    report.push(
        "combat_attack",
        "combat",
        ScenarioStatus::Divergence(Divergence {
            row: 5,
            frame: 180,
            fractional_turn: 0,
            diffs: vec![FieldDiff {
                path: "wild[0].hp".to_owned(),
                expected: "12".to_owned(),
                actual: "13".to_owned(),
            }],
        }),
    );
    report.push(
        "items_throw",
        "items",
        ScenarioStatus::SimGap {
            row: 3,
            command: "Throw".to_owned(),
        },
    );
    report.push(
        "recruitment",
        "recruitment",
        ScenarioStatus::Skipped("not recorded".to_owned()),
    );

    assert!(report.has_failures());
    let rendered = report.render();
    assert!(rendered.contains("PASS    [movement] movement: 42 rows"));
    assert!(rendered.contains("FAIL    [combat] combat_attack: divergence at row 5"));
    assert!(rendered.contains("wild[0].hp"));
    assert!(rendered.contains("GAP     [items] items_throw:"));
    assert!(rendered.contains("SKIP    [recruitment] recruitment: not recorded"));
}
