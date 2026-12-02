//! Item-scenario trace replay (#556): verifies money pickup, bag drop/pickup, berry/food use,
//! and throwing against local golden traces from the retail dump (`docs/golden-traces.md`).
//! Each test runs only when its `RESCUE_TRACE_ITEMS_*` variable is set; otherwise it prints
//! SKIPPED and passes.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use rescue_nds::rom::{
    CONFIG_FILE_NAME, ROM_PATH_ENV, SUPPORTED_DUMPS, identify_bytes, resolve_rom_path,
};
use rescue_trace_harness::combat::{CombatSetup, replay_items};
use rescue_trace_harness::floor::start_properties;
use rescue_trace_harness::scenario::parse_scenario;
use rescue_trace_harness::{Replay, check_rom, render_divergence, render_sim_gap};

const DEFAULT_SCENARIO: &str = "../../scripts/scenarios/combat_attack.json";

fn run_item_trace(test: &str, trace_var: &str, scenario_var: &str) {
    let Some(trace_path) = std::env::var_os(trace_var) else {
        eprintln!("SKIPPED {test}: {trace_var} not set");
        return;
    };
    let scenario_path = std::env::var_os(scenario_var)
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join(DEFAULT_SCENARIO));
    let trace_path = PathBuf::from(trace_path);
    let trace = rescue_trace::read_trace(BufReader::new(
        File::open(&trace_path).unwrap_or_else(|e| panic!("{}: {e}", trace_path.display())),
    ))
    .unwrap_or_else(|e| panic!("{}: {e}", trace_path.display()));
    check_rom(&trace.header, SUPPORTED_DUMPS).unwrap_or_else(|e| panic!("{e}"));

    let rom_path = resolve_rom_path(
        std::env::var_os(ROM_PATH_ENV),
        Some(Path::new(CONFIG_FILE_NAME)),
    )
    .unwrap_or_else(|e| panic!("{e}"))
    .unwrap_or_else(|| panic!("the trace needs the ROM: set {ROM_PATH_ENV}"));
    let rom = std::fs::read(&rom_path).unwrap_or_else(|e| panic!("{}: {e}", rom_path.display()));
    let rom_sha1 = identify_bytes(&rom)
        .unwrap_or_else(|e| panic!("{}: {e}", rom_path.display()))
        .dump()
        .sha1
        .to_string();
    assert_eq!(
        rom_sha1, trace.header.rom.sha1,
        "{ROM_PATH_ENV} is not the trace's dump"
    );
    let text = std::fs::read_to_string(&scenario_path)
        .unwrap_or_else(|e| panic!("{}: {e}", scenario_path.display()));
    let scenario =
        parse_scenario(&text).unwrap_or_else(|e| panic!("{}: {e}", scenario_path.display()));
    let floor = start_properties(&rom, scenario).unwrap_or_else(|e| panic!("{e}"));
    let leader = trace
        .rows
        .first()
        .and_then(|row| row.team[0])
        .map(|e| e.species)
        .and_then(|s| u16::try_from(s).ok())
        .unwrap_or_else(|| panic!("the trace's first row has no leader species"));
    let setup = CombatSetup::from_rom(&rom, leader).unwrap_or_else(|e| panic!("{e}"));

    match replay_items(&trace.rows, Some(&floor), &setup).expect("replay") {
        Replay::Match { rows } => {
            eprintln!("{test}: no field difference over {rows} trace rows");
        }
        Replay::Divergence(d) => panic!("{}", render_divergence(&d)),
        Replay::SimGap { row, command } => panic!("{}", render_sim_gap(row, command)),
    }
}

#[test]
fn items_money_matches_every_row_of_the_trace() {
    run_item_trace(
        "items_money_matches_every_row_of_the_trace",
        "RESCUE_TRACE_ITEMS_MONEY",
        "RESCUE_TRACE_ITEMS_MONEY_SCENARIO",
    );
}

#[test]
fn items_pickup_drop_matches_every_row_of_the_trace() {
    run_item_trace(
        "items_pickup_drop_matches_every_row_of_the_trace",
        "RESCUE_TRACE_ITEMS_PICKUP",
        "RESCUE_TRACE_ITEMS_PICKUP_SCENARIO",
    );
}

#[test]
fn items_berry_matches_every_row_of_the_trace() {
    run_item_trace(
        "items_berry_matches_every_row_of_the_trace",
        "RESCUE_TRACE_ITEMS_BERRY",
        "RESCUE_TRACE_ITEMS_BERRY_SCENARIO",
    );
}

#[test]
fn items_throw_matches_every_row_of_the_trace() {
    run_item_trace(
        "items_throw_matches_every_row_of_the_trace",
        "RESCUE_TRACE_ITEMS_THROW",
        "RESCUE_TRACE_ITEMS_THROW_SCENARIO",
    );
}
