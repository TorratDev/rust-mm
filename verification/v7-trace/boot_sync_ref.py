#!/usr/bin/env python3
"""DeSmuME reference for the dust boot (#661): writes boot_to_dungeon.sync.txt.

Replays the boot inputs from power-on in py-desmume, as capture_golden.py --make-state
does, and writes, for each input line, the global-LCG index (steps from the boot seed)
before that frame runs. It also writes the LCG state each time the ARM9 reaches a
checkpoint (the quiz question pick, the nature pick, the run-seed draw), each ground-script
opcode dispatch with its LCG index, and the index after the
frame capture_golden.py saves its state on.

`rescue-trace-harness capture --make-state` (dust) presses each key on the frame where the
LCG index reaches the line's index instead of on the line's frame, and checks the
checkpoints: see docs/golden-traces.md "On dust (#661)".

Usage: boot_sync_ref.py ROM OUT [--boot-inputs FILE] [--max-boot-frames N]
"""

import argparse
import hashlib
import importlib.metadata
import os
import sys

from desmume.emulator import DeSmuME

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import retail_trace as rt  # noqa: E402

S_PRNG = 0x020DF704
MUL = 0x5D588B65
SEED_SOURCE = 0x027FFCF4
# GenerateNewQuestionOrGender, RevealPersonality, and the Rand32Bit call that draws the
# run seed in RunDungeon_Async (docs/re/rng.md).
CHECKPOINTS = (0x0206C590, 0x0206C394, 0x0206DEA8)
RUN_SEED_DRAW = 0x0206DEA8
LIBDESMUME = "0.9.12"  # as in scripts/capture_golden.py (the version libdesmume prints)
# The ground-script interpreter's opcode dispatch, r2 = opcode (docs/re/scripts.md).
SCRIPT_DISPATCH = 0x02142344


def seed_state(mac):
    """SeedRng: s = m4*m5 + m2*m3 + m0*m1 + 0xD305 (docs/re/rng.md)."""
    return (mac[4] * mac[5] + mac[2] * mac[3] + mac[0] * mac[1] + 0xD305) & 0xFFFFFFFF


def main():
    p = argparse.ArgumentParser()
    p.add_argument("rom")
    p.add_argument("out")
    p.add_argument("--boot-inputs", default=os.path.join(HERE, "boot_to_dungeon.txt"))
    p.add_argument("--max-boot-frames", type=int, default=30000)
    args = p.parse_args()

    lines = []
    with open(args.boot_inputs, encoding="utf-8") as f:
        for raw in f:
            words = raw.split("#")[0].split()
            if words:
                lines.append((int(words[0]), words[1:]))
    boot = rt.parse_inputs(args.boot_inputs)

    with open(args.rom, "rb") as f:
        rom_sha1 = hashlib.sha1(f.read()).hexdigest()
    emu = DeSmuME()
    emu.open(args.rom)
    ram = rt.Ram(emu)
    checks = []

    def hook(addr):
        def cb(*_):
            if addr == RUN_SEED_DRAW and any(a == RUN_SEED_DRAW for a, _ in checks):
                return
            checks.append((addr, ram.u32(S_PRNG)))
        return cb

    for addr in CHECKPOINTS:
        emu.memory.register_exec(addr, hook(addr))
    scripts = []
    seed = state = None
    index = 0

    def catch_up():
        nonlocal state, index
        v = ram.u32(S_PRNG)
        for _ in range(1_000_000):
            if state == v:
                return
            state = (state * MUL + 1) & 0xFFFFFFFF
            index += 1
        sys.exit("lost the LCG")

    def on_dispatch(*_):
        if seed is not None:
            catch_up()
            scripts.append((index, emu.memory.register_arm9.r2 & 0xFF))

    emu.memory.register_exec(SCRIPT_DISPATCH, on_dispatch)

    indices = []
    save = None
    for f in range(args.max_boot_frames):
        if seed is None and ram.u32(S_PRNG) not in (0, 1):
            mac = [ram.u8(SEED_SOURCE + i) for i in range(6)]
            seed = state = seed_state(mac)
        if seed is not None:
            catch_up()
        while len(indices) < len(lines) and lines[len(indices)][0] == f:
            if seed is None:
                sys.exit(f"input at frame {f} before the boot seed")
            indices.append(index)
        if f in boot:
            emu.input.keypad_update(boot[f])
        emu.cycle(with_joystick=False)
        # capture_golden.py saves its state after this frame (its f % 10 test).
        if save is None and f % 10 == 0 and ram.u32(rt.G_DUNGEON) != 0:
            catch_up()
            save = (f, index)
        if any(a == RUN_SEED_DRAW for a, _ in checks):
            break
    else:
        sys.exit("no run-seed draw; check the ROM and the boot inputs")
    emu.destroy()

    with open(args.out, "w", encoding="utf-8") as out:
        out.write("# DeSmuME reference for the dust boot (#661), from boot_sync_ref.py.\n")
        out.write(f"# py-desmume {importlib.metadata.version('py-desmume')} (libdesmume {LIBDESMUME}), "
                  f"firmware MAC {':'.join(f'{b:02X}' for b in mac)}, ROM SHA-1 {rom_sha1}.\n")
        out.write("# seed STATE: the LCG state SeedRng sets.\n")
        out.write("# input FRAME INDEX KEYS: a boot_to_dungeon.txt line and the LCG index before that frame.\n")
        out.write("# check ADDR STATE: sPRNGState each time the ARM9 reaches ADDR, in order.\n")
        out.write("# script INDEX OPCODE: a ground-script dispatch and the LCG index when it ran, in order.\n")
        out.write("# save FRAME INDEX: capture_golden.py's state frame and the LCG index after it.\n")
        out.write(f"seed {seed:08x}\n")
        for (frame, keys), idx in zip(lines, indices):
            out.write(f"input {frame} {idx} {' '.join(keys)}\n")
        for addr, value in checks:
            out.write(f"check {addr:08x} {value:08x}\n")
        for n, op in scripts:
            out.write(f"script {n} {op:02x}\n")
        out.write(f"save {save[0]} {save[1]}\n")
    print(f"{len(indices)} inputs, {len(checks)} checks, {len(scripts)} dispatches, save {save}",
          file=sys.stderr)


if __name__ == "__main__":
    main()
