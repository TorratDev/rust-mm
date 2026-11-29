#!/usr/bin/env python3
"""Runtime hooks for the friend-area notes (#594, docs/re/progression/p4-friend-areas.md P4).

One boot per run: boot_to_dungeon.txt from a fresh save until the first dungeon floor, a snapshot
of the owned set, then optional turn inputs from that frame. Exec hooks (addresses are the
retail EUR dump, see docs/re/progression/p4-friend-areas.md P4):
  owned set : 02069848 (bulk setter), 02009014 (setter, r0 = area), 02003510 (new hero/partner)
              At the first floor the 58 owned bytes at *020DED04 are read (area 0 = index 0).
  exit      : 0206DC20 (entry: r0, result code at gDungeon+0x60), 0206ED24, 0206ED3C, 0206ED4C,
              02177FD8, 02178068 (entry: r0 = flag)
  gate      : 0217F7EC (entry: r0 = species; record +0x12, +0x16 and the owned byte of that area),
              return sites 0217FB40, 02172168, 0217F274 (r0 = the gate's return value)
  areas     : at the floor, the area table through each reader's literal (02009110 field 3 u32,
              02009120 field 2 u8, capacity s16 before it; stride 8) and *(*020428E8)+0x234
  writes    : 020E7B6C+9 and +26 (owned bytes for areas 9 and 26 on the fresh-save path; the
              writer's pc is logged). The base is read again at the floor as *020DED04.

Keys in the input file are "FRAME KEYS" lines, as in retail_trace.py. Nothing is written to the
repository; the JSON goes to OUT. A hook that never fires is reported as not reached, not as a
negative result for the code it guards. The two write watches use their own "write:area9" and
"write:area26" names in not_reached; zero write events mean the writer was not observed, not that
no writer exists.

Usage: friend_areas_probe.py ROM OUT.json [--turn-inputs FILE] [--frames N]
Keep ROM and OUT outside the repository; use a throwaway copy of the ROM (DeSmuME writes
<rom>.dsv next to the ROM name in ~/.config/desmume).
"""
import argparse
import json
import os
import sys
from collections import Counter

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
os.environ.setdefault("SDL_VIDEODRIVER", "dummy")
os.environ.setdefault("SDL_AUDIODRIVER", "dummy")
from desmume.emulator import DeSmuME  # noqa: E402
from retail_trace import G_DUNGEON, TEAM, Ram, parse_inputs  # noqa: E402

OWNED_PTR = 0x020DED04       # *ptr = 58 owned bytes, index = area id
SPECIES_FLAG_PTR = 0x020022A0  # reader 02002288: *(*ptr) = species base, stride 0x48, +0x12 flag
SPECIES_AREA_PTR = 0x020022F4  # reader 020022DC: *(*ptr) = species base (its own literal), +0x16 area
REC, FRIEND, AREA = 0x48, 0x12, 0x16
N_AREAS = 58
SPECIES_COUNT = 0x1A8        # 424 records, static loop bound; the table is in VRAM, not main RAM
FRESH_OWNED_BASE = 0x020E7B6C  # fresh-save base observed at the first floor (*020DED04)
MAIN_RAM = (0x02000000, 0x02400000)
VRAM = (0x06000000, 0x06800000)  # ARM9 VRAM; the monspara copy starts at 0x06608000
SETTERS = (0x02069848, 0x02009014, 0x02003510)
EXIT = (0x0206DC20, 0x0206ED24, 0x0206ED3C, 0x0206ED4C, 0x02177FD8, 0x02178068)
GATE = 0x0217F7EC
GATE_RET = (0x0217FB40, 0x02172168, 0x0217F274)
RESULT_CODE = 0x60           # s16 at gDungeon+0x60 (exit code, as in exit_probe.py)
AREA_F3_LIT = 0x0200911C     # 02009110: u32 field 3 at base + area*8
AREA_F2_LIT = 0x0200912C     # 02009120: u8 field 2 at base + area*8 (capacity s16 two bytes before)
STORED_LIT = 0x020428E8      # 02042674: *(*lit)+0x234 is the value field 3 is compared with
WRITE_WATCHES = ((9, "area9"), (26, "area26"))  # offsets from FRESH_OWNED_BASE


def main():
    p = argparse.ArgumentParser()
    p.add_argument("rom")
    p.add_argument("out")
    p.add_argument("--turn-inputs", default=os.path.join(HERE, "combat_attack_inputs.txt"))
    p.add_argument("--frames", type=int, default=1500)
    p.add_argument("--force-exit", type=int, default=None,
                   help="FORCED: after the floor settles, write result code CODE at the run struct's +0x60 "
                        "and resume at 0206ECA0 (the exit tail) with r5 = struct, sp = entry sp - 0x20")
    p.add_argument("--force-kind", type=int, default=0,
                   help="FORCED gate: write gDungeon+0x11 = KIND at turn frame --force-frame (0 = off)")
    p.add_argument("--force-frame", type=int, default=0)
    p.add_argument("--force-over", type=int, default=0,
                   help="FORCED: post-loop 0219C868 returns this (nonzero gives code -1 or -2)")
    p.add_argument("--force-stairs", action="store_true",
                   help="FORCED tile check: write gDungeon+1 = 1 at --force-frame; the rest is natural")
    p.add_argument("--stairs-each-floor", action="store_true",
                   help="FORCED tile check on every floor: write gDungeon+1 = 1 once per new floor")
    p.add_argument("--force-668-at-end", action="store_true",
                   help="FORCED: write gDungeon+0x668 (missionKind) = 1 at 0206EB70, after the post-loop "
                        "0219C7A4 read, so only the cleared branch's code 1/4 test sees it")
    p.add_argument("--force-plus6", type=int, default=-1,
                   help="FORCED: write gDungeon+6 = this at --force-frame (-1 = leave it)")
    p.add_argument("--force-668", action="store_true",
                   help="FORCED: write gDungeon+0x668 = 1 at --force-frame (with --force-kind, code 4)")
    p.add_argument("--force-leader-hp", type=int, default=0,
                   help="FORCED: write the leader's HP (info+0xE) = this at --force-frame; the faint is natural")
    p.add_argument("--force-recruit-gate", action="store_true",
                   help="FORCED: gDungeon+0x649 = 1 at --force-frame, and recruitingEnabled (02006400, called "
                        "at 0217FA70) returns 1, so the game's own 0217F9B8 call enters the gate 0217F7EC")
    p.add_argument("--force-owned", type=int, default=-1,
                   help="FORCED: with --force-recruit-gate, also set owned byte AREA (*020DED04 + AREA) = 1")
    a = p.parse_args()

    emu = DeSmuME()
    emu.open(os.path.abspath(a.rom))
    ram = Ram(emu)
    R = emu.memory.register_arm9
    boot = parse_inputs(os.path.join(HERE, "boot_to_dungeon.txt"))
    events = []
    writes = []
    phase = {"floor": False, "frame": 0}
    last_gate = {}

    def on_owned_write(label):
        def cb(addr, size):
            writes.append({"hook": "write:" + label, "frame": phase["frame"],
                           "floor": phase["floor"], "addr": hex(int(addr)),
                           "pc": hex(int(R.r15) & ~1), "value": ram.u8(int(addr))})
        return cb

    for off, label in WRITE_WATCHES:
        emu.memory.register_write(FRESH_OWNED_BASE + off, on_owned_write(label), 1)

    def hook(name, fn=None):
        def cb(addr, size):
            e = {"hook": name, "frame": phase["frame"], "floor": phase["floor"],
                 "r0": int(R.r0), "r1": int(R.r1), "lr": hex(int(R.r14) & ~1)}
            if fn:
                fn(e)
            events.append(e)
        return cb

    def on_gate(e):
        sp = e["r0"]
        f12 = ram.u8(ram.u32(ram.u32(SPECIES_FLAG_PTR)) + sp * REC + FRIEND)
        f16 = ram.u8(ram.u32(ram.u32(SPECIES_AREA_PTR)) + sp * REC + AREA)
        owned = ram.u8(ram.u32(OWNED_PTR) + f16) if f16 < N_AREAS and ram.u32(OWNED_PTR) else None
        e.update(species=sp, plus12=f12, plus16=f16, owned_byte=owned)
        last_gate.clear()
        last_gate.update(e)

    def on_ret(name):
        def fn(e):
            e["gate_species"] = last_gate.get("species")
        return fn

    entry = {}
    setup = {}

    def on_exit(e):
        d = ram.u32(G_DUNGEON)
        if d and e["hook"] == "0206DC20":
            e["code"] = ram.s16(d + RESULT_CODE)
        if e["hook"] == "0206DC20" and "sp" not in entry:
            entry.update(r0=int(R.r0), sp=int(R.sp))
        if e["hook"] == "0206DC20":
            setup["p"] = e["r0"]  # RunDungeon_Async(setup): its exit code is at setup+0x60
        elif setup.get("p"):
            e["setup_code"] = ram.s16(setup["p"] + 0x60)

    for s in SETTERS:
        emu.memory.register_exec(s, hook("%08X" % s))
    for x in EXIT:
        emu.memory.register_exec(x, hook("%08X" % x, on_exit))
    emu.memory.register_exec(GATE, hook("%08X" % GATE, on_gate))
    for r in GATE_RET:
        emu.memory.register_exec(r, hook("%08X" % r, on_ret("%08X" % r)))

    # FORCED floor end: IsFloorOver (0214067C) is called at 0206E6A4 in the turn do-while, return
    # site 0206E6A8. The first return after --force-frame is set to 1, so the do-while ends and
    # gDungeon+0x11 (--force-kind) picks the exit path. Every other return is the game's own.
    forced_end = {}

    def on_floor_over_ret(addr, size):
        if a.force_kind and phase.get("turns") and not forced_end:
            forced_end.update(frame=phase["frame"], r0_natural=int(R.r0) & 0xFFFFFFFF)
            R.r0 = 1
    emu.memory.register_exec(0x0206E6A8, on_floor_over_ret)

    # FORCED exit test: 0219C868 (0206EB6C, return 0206EB70) is the post-loop "game over" test. A
    # nonzero return with gDungeon+6 == 0 gives code -1 (02177FD8, then 02178068(0)); with +6 != 0,
    # code -2 (02178068(0)). --force-over sets that return; --force-plus6 writes gDungeon+6.
    over_done = {}

    def on_868_ret(addr, size):
        if a.force_668_at_end and phase.get("turns") and "mk" not in over_done:
            g = ram.u32(G_DUNGEON)
            over_done.update(mk={"frame": phase["frame"], "natural": ram.u8(g + 0x668)})
            emu.memory.write(g + 0x668, g + 0x669, 1, bytes([1]))
        if a.force_over and phase.get("turns") and "r0_natural" not in over_done:
            over_done.update(frame=phase["frame"], r0_natural=int(R.r0) & 0xFFFFFFFF)
            R.r0 = a.force_over
    emu.memory.register_exec(0x0206EB70, on_868_ret)

    gate_forced = []

    def on_enabled_ret(addr, size):
        if a.force_recruit_gate and phase.get("turns"):
            gate_forced.append({"frame": phase["frame"], "r0_natural": int(R.r0)})
            R.r0 = 1
    emu.memory.register_exec(0x0217FA74, on_enabled_ret)

    for f in range(30000):
        phase["frame"] = f
        if f in boot:
            emu.input.keypad_update(boot[f])
        emu.cycle(with_joystick=False)
        if f % 10 == 0 and ram.u32(G_DUNGEON) != 0:
            break
    else:
        sys.exit("no dungeon floor reached from boot_to_dungeon.txt")
    emu.input.keypad_update(0)
    for _ in range(60):
        emu.cycle(with_joystick=False)

    phase["floor"] = True
    base = ram.u32(OWNED_PTR)
    owned = list(ram.bytes(base, N_AREAS)) if base else []
    flag_base = ram.u32(ram.u32(SPECIES_FLAG_PTR))
    area_base = ram.u32(ram.u32(SPECIES_AREA_PTR))
    in_window = lambda v, w: w[0] <= v < w[1]
    # 0x06609AD0 is the monspara first record in VRAM (0x06608000 + 0x1AD0), so a main-RAM-only
    # check would wrongly reject the correct base. Read the full 424-record table, not past it.
    friend_flags = {s: ram.u8(flag_base + s * REC + FRIEND) for s in range(SPECIES_COUNT)}
    friend_hist = Counter(friend_flags.values())
    nonzero = [s for s, v in friend_flags.items() if v]
    snapshot = {"frame": phase["frame"], "owned_ptr": hex(base), "area0": owned[0] if owned else None,
                "owned_areas": [i for i, v in enumerate(owned) if v],
                "literal_flag": hex(ram.u32(SPECIES_FLAG_PTR)), "literal_area": hex(ram.u32(SPECIES_AREA_PTR)),
                "cell_020DDF80": ram.bytes(0x020DDF80, 4).hex(), "roster_cell_020DDF84": hex(ram.u32(0x020DDF84)),
                "species_base": hex(flag_base), "area_base": hex(area_base),
                "flag_base_in_main_ram": in_window(flag_base, MAIN_RAM),
                "flag_base_in_vram": in_window(flag_base, VRAM),
                "flag_base_mapped": in_window(flag_base, MAIN_RAM) or in_window(flag_base, VRAM),
                "area_base_in_main_ram": in_window(area_base, MAIN_RAM),
                "area_base_in_vram": in_window(area_base, VRAM),
                "area_base_mapped": in_window(area_base, MAIN_RAM) or in_window(area_base, VRAM),
                "friend_flag_values": dict(friend_hist),
                "friend_flag_nonzero": nonzero,
                "friend_flag_nonzero_count": len(nonzero)}

    # Area table (P4 fields): each reader's own literal gives its base, stride 8, 58 areas.
    f3_base, f2_base = ram.u32(AREA_F3_LIT), ram.u32(AREA_F2_LIT)
    snapshot["area_table"] = {
        "field3_base": hex(f3_base), "field2_base": hex(f2_base),
        "capacity_sum": sum(ram.s16(f2_base - 2 + i * 8) for i in range(N_AREAS)),
        "field2": [ram.u8(f2_base + i * 8) for i in range(N_AREAS)],
        "field3": [ram.u32(f3_base + i * 8) for i in range(N_AREAS)],
        "value_234": ram.u32(ram.u32(ram.u32(STORED_LIT)) + 0x234)}

    turns = parse_inputs(a.turn_inputs) if a.turn_inputs else {}
    t0 = phase["frame"]
    forced = None
    stairs_trace = []
    seen_floor = {}
    each_floor = []
    phase["turns"] = True
    for k in range(a.frames):
        phase["frame"] = t0 + k
        if k == 0 and a.force_exit is not None:
            if "sp" not in entry:
                sys.exit("0206DC20 entry was not seen; no forced exit")
            code = a.force_exit & 0xFFFF
            struct = entry["r0"]
            emu.memory.write_byte(struct + RESULT_CODE, code & 0xFF)
            emu.memory.write_byte(struct + RESULT_CODE + 1, code >> 8)
            R.r5 = struct
            R.sp = entry["sp"] - 0x20  # prologue: stmdb 5 regs (20) + sub 12
            R.pc = 0x0206ECA0
            forced = {"code": a.force_exit, "struct": hex(struct), "entry_sp": hex(entry["sp"]),
                      "resume": "0206ECA0", "frame": phase["frame"]}
        if k in turns:
            emu.input.keypad_update(turns[k])
        if k % 30 == 0 and ram.u32(G_DUNGEON):
            g = ram.u32(G_DUNGEON)
            stairs_trace.append({"frame": t0 + k, "dun+1": ram.u8(g + 1), "dun+2": ram.u8(g + 2),
                                 "dun+0x648": ram.u8(g + 0x648), "dun+0x11": ram.u8(g + 0x11),
                                 "dun+0x63D": ram.u8(g + 0x63D)})
        if a.stairs_each_floor and k % 10 == 0 and ram.u32(G_DUNGEON):
            g = ram.u32(G_DUNGEON)
            fl = ram.u8(g + 0x63D)
            if fl != seen_floor.get("f"):
                seen_floor.update(f=fl, pend=k + 60)
            if seen_floor.get("pend") == k:
                emu.memory.write(g + 1, g + 2, 1, bytes([1]))
                each_floor.append({"frame": t0 + k, "floor": fl, "dun+1_after_write": ram.u8(g + 1)})
        if a.force_stairs and k == a.force_frame:
            g = ram.u32(G_DUNGEON)
            emu.memory.write(g + 1, g + 2, 1, bytes([1]))
            forced = {"stairs_flag_forced": True, "frame": t0 + k, "dun+1_after_write": ram.u8(g + 1)}
        if a.force_kind and k == a.force_frame:
            g = ram.u32(G_DUNGEON)
            emu.memory.write(g + 0x11, g + 0x12, 1, bytes([a.force_kind & 0xFF]))
            forced = {"kind": a.force_kind, "frame": t0 + k, "gDungeon": hex(g),
                      "byte_0x11_after_write": ram.u8(g + 0x11)}
            if a.force_668:
                emu.memory.write(g + 0x668, g + 0x669, 1, bytes([1]))
                forced["byte_0x668_after_write"] = ram.u8(g + 0x668)
            if a.force_plus6 >= 0:
                emu.memory.write(g + 6, g + 7, 1, bytes([a.force_plus6 & 0xFF]))
                forced["plus6_after_write"] = ram.u8(g + 6)
        if a.force_recruit_gate and k == a.force_frame:
            g = ram.u32(G_DUNGEON)
            emu.memory.write(g + 0x649, g + 0x64A, 1, bytes([1]))
            forced = {"recruit_gate": True, "frame": t0 + k, "byte_0x649_after_write": ram.u8(g + 0x649),
                      "enabled_returns": gate_forced}
            if a.force_owned >= 0:
                o = ram.u32(OWNED_PTR) + a.force_owned
                emu.memory.write(o, o + 1, 1, bytes([1]))
                forced["owned_forced"] = {"area": a.force_owned, "after_write": ram.u8(o)}
        if a.force_leader_hp and k == a.force_frame:
            info = ram.u32(ram.u32(ram.u32(G_DUNGEON) + TEAM) + 0x70)
            emu.memory.write(info + 0xE, info + 0x10, 2, a.force_leader_hp.to_bytes(2, "little"))
            forced = {"leader_hp": a.force_leader_hp, "frame": t0 + k, "hp_after_write": ram.s16(info + 0xE)}
        emu.cycle(with_joystick=False)
    emu.input.keypad_update(0)
    if a.force_668_at_end:
        forced = dict(forced or {}, mission_kind_at_end=over_done.get("mk"))
    if forced is not None:
        forced["floor_end"] = forced_end or None
        forced["post_loop_868"] = over_done or None

    fired_hooks = {e["hook"] for e in events}
    fired_writes = {w["hook"] for w in writes}
    not_reached = ["%08X" % x for x in SETTERS + EXIT + (GATE,) + GATE_RET
                   if "%08X" % x not in fired_hooks]
    not_reached += ["write:" + label for _, label in WRITE_WATCHES
                    if "write:" + label not in fired_writes]
    summary = {"hooks": dict(Counter(e["hook"] for e in events)),
               "write_hooks": dict(Counter(w["hook"] for w in writes)),
               "owned_write_events": len(writes),
               "not_reached": not_reached}
    summary["forced"] = forced
    res = {"snapshot": snapshot, "summary": summary, "events": events, "owned_writes": writes,
           "forced": forced, "stairs_trace": stairs_trace, "stairs_each_floor": each_floor}
    with open(a.out, "w") as f:
        json.dump(res, f, indent=1)
    print(json.dumps({"snapshot": {k: snapshot[k] for k in ("owned_ptr", "area0", "owned_areas",
                                                             "literal_flag", "literal_area",
                                                             "species_base", "flag_base_in_main_ram",
                                                             "flag_base_in_vram", "flag_base_mapped",
                                                             "area_base", "area_base_mapped",
                                                             "friend_flag_nonzero_count",
                                                             "friend_flag_nonzero")},
                      "friend_flag_value_counts": snapshot["friend_flag_values"],
                      "area_table": snapshot["area_table"],
                      "summary": summary}, indent=1), flush=True)
    emu.destroy()


if __name__ == "__main__":
    import romarg; romarg.fill()
    main()
