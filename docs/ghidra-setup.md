# Ghidra setup: ARM9 and overlays at their real addresses

How to build, on your own machine and from your own dump, a Ghidra project with Blue's ARM9 binary and every ARM9 overlay mapped at its real RAM address. This is the setup for Phase 0 check V8 ([#18](https://github.com/TorratDev/rust-mm/issues/18)) and the shared project of [#42](https://github.com/TorratDev/rust-mm/issues/42). It works on Windows and Linux.

**Legal:** the extracted binaries and the Ghidra project contain game code. Keep both outside the repository, or in an ignored folder (`extracted/`, `*.gpr`, `*.rep/` are git-ignored). Never commit, upload or attach them. Only the scripts are committed. See [`legal.md`](legal.md).

## What you need

| Tool | Version | Notes |
|------|---------|-------|
| Your dump | SHA-1 `6f01887356268de39085df01490347bbcc3aa330`, 33,554,432 bytes | the only supported dump ([`supported-dumps.md`](supported-dumps.md)) |
| Python | 3.8 or later | standard library only |
| JDK | 21 (64-bit) | e.g. Eclipse Temurin 21, or `openjdk-21-jdk` on Debian/Ubuntu |
| Ghidra | 11.4.3 (tested) | [release page](https://github.com/NationalSecurityAgency/ghidra/releases), file `ghidra_11.4.3_PUBLIC_20251203.zip`. Ghidra 12.1.4 also works (retail run, see "Tested so far"). |

### Tool and project paths (Linux and Windows)

Standard locations outside the repository used by scripts and agent prompts:

| Item | Linux | Windows |
|------|-------|---------|
| Ghidra install (`GHIDRA_INSTALL_DIR`) | `~/tools/ghidra_11.4.3_PUBLIC` (or `12.1.4_PUBLIC`) | `C:\tools\ghidra_11.4.3_PUBLIC` (or `12.1.4_PUBLIC`) |
| Extracted code (`RESCUE_CODE`) | `~/rescue-re/code` | `C:\rescue-re\code` (or `%USERPROFILE%\rescue-re\code`) |
| Ghidra projects & copies (`rescue-arm9*`) | `~/rescue-re/ghidra` | `C:\rescue-re\ghidra` (or `%USERPROFILE%\rescue-re\ghidra`) |
| ARM9 text export (`RESCUE_EXPORT`) | `~/rescue-re/export` | `C:\rescue-re\export` (or `%USERPROFILE%\rescue-re\export`) |
| ARM7 text export | `~/rescue-re/export-arm7` | `C:\rescue-re\export-arm7` (or `%USERPROFILE%\rescue-re\export-arm7`) |
| Python with `py-desmume` (`RESCUE_PY`) | `~/venvs/desmume/bin/python` | `%USERPROFILE%\venvs\desmume\Scripts\python.exe` |

Unzip Ghidra anywhere and set `GHIDRA_INSTALL_DIR` to the folder that holds `ghidraRun` / `ghidraRun.bat`:

```sh
export GHIDRA_INSTALL_DIR=~/tools/ghidra_11.4.3_PUBLIC                 # Linux
```
```powershell
$env:GHIDRA_INSTALL_DIR = "C:\tools\ghidra_11.4.3_PUBLIC"              # Windows
```

## 1. Extract the code from your dump

```sh
python3 tools/nds_extract_code.py path/to/your-dump.nds -o ~/rescue-re/code
```

(`py tools\nds_extract_code.py ...` on Windows. The ROM argument can be left out when `RESCUE_ROM` is set. Without `-o`, the output goes to `extracted/code` in the repository, which is git-ignored.)

The tool checks the dump's size and SHA-1 first and refuses any other file. It writes:

| File | Contents |
|------|----------|
| `arm9.bin` | ARM9 binary. If the ROM stores it BLZ-compressed (module params "compressed static end" non-zero), it is decoded first. |
| `overlay_NNNN.bin` | one file per ARM9 overlay (`NNNN` = overlay id), BLZ-decoded when flag bit 24 is set |
| `manifest.json` | ROM SHA-1, entry point, ARM9 RAM address, static size, static BSS, autoload sections (ITCM/DTCM), module params, and for each overlay: id, file id, RAM address and size, BSS, static initialiser range, flags |

It also refuses to write into a folder of the repository that git does not ignore. Read any `warning:` lines it prints: for example, a secure-area warning means the first 2 KiB of the ARM9 may be encrypted in your dump.

Format notes and the BLZ algorithm are in the tool's docstring. The tool is tested on synthetic ROMs (`python3 -m unittest discover -s tools/tests -v`), and its BLZ decoder was cross-checked against `ndspy` in both directions.

## 2a. Build the project headless (recommended)

```sh
tools/ghidra/import.sh ~/rescue-re/code ~/rescue-re/ghidra --check ov_0001+0x72688
```
```powershell
.\tools\ghidra\import.ps1 -CodeDir C:\rescue-re\code -ProjectDir C:\rescue-re\ghidra -Check ov_0001+0x72688
```

This runs Ghidra's `analyzeHeadless`, which:

1. imports `arm9.bin` as a raw binary with language **`ARM:LE:32:v5t`** (ARM946E-S is ARMv5TE; this is Ghidra's closest language id), compiler spec `default`;
2. runs [`RescueNdsImport.java`](../tools/ghidra/RescueNdsImport.java) **before** analysis. It replaces the raw block with the real memory map (table below) and labels `_start`, `ModuleParams`, each `ov_NNNN_start`, each overlay's static initialiser table (`ov_NNNN_sinit`, whose targets become entry points), and the ARM9 I/O registers;
3. runs auto analysis (skip it with `--no-analysis` / `-NoAnalysis` for a quick mapping check);
4. runs [`RescueNdsReport.java`](../tools/ghidra/RescueNdsReport.java), which prints every block with its function count, plus the references to each `--check` address.

The project is `rescue-arm9.gpr` in the project folder, and the full log is `rescue-arm9-import.log` next to it. Full analysis of the real ARM9 and all overlays can take a long time (tens of minutes). `analyzeHeadless` exits 0 even when a script fails, so the wrappers also check the log and exit 1 on a script error.

**Heap:** the wrappers do not set a heap size. One import on 2026-10-14 (13:35) (project `rescue-arm9` in `C:\Users\Troll\rescue-re\ghidra`) mapped all 145 overlays, then auto-analysis failed with `java.lang.OutOfMemoryError: Java heap space` and Ghidra saved no program. A second import with the same script (14:43) created project `rescue-arm9` in `rust-mm\rescue-re\ghidra`; `rescue-arm9-a` is a copy of it. That import finished without an out-of-memory error. Neither log records the heap size. The launcher default is 2G in `support/analyzeHeadless` and 8G in `support/analyzeHeadless.bat`. The cause is not confirmed; see [#42](https://github.com/TorratDev/rust-mm/issues/42) in [`verification.md`](verification.md#42--ghidra-project-acceptance). If analysis runs out of heap, set `GHIDRA_MAXMEM` (for example `8G`) before you run the wrapper: `export GHIDRA_MAXMEM=8G` on Linux, `$env:GHIDRA_MAXMEM = "8G"` in PowerShell.

Memory map created by the script:

| Block | Space | Contents |
|-------|-------|----------|
| `arm9` | RAM | ARM9 static code and data, from the RAM address up to the autoload data |
| `arm9_bss` | RAM | ARM9 static BSS (uninitialised) |
| `autoload_N_XXXXXXXX` (+ `_bss`) | RAM | each autoload section at its destination (ITCM `0x01FF8000`, DTCM, ...). The crt0 copies these at boot, so they are not mapped where they sit in `arm9.bin`. |
| `ov_NNNN` | overlay space `ov_NNNN` | overlay `NNNN`, decoded, at its RAM address |
| `ov_NNNN_bss` | same overlay space | the overlay's BSS |
| `io`, `io_ipc` | RAM | ARM9 I/O registers `0x04000000`–`0x04001FFF` and `0x04100000`, volatile, labelled `REG_*` |

Each overlay gets its own overlay address space, because several overlays share the same RAM range. Inside an overlay, addresses within the overlay resolve to that overlay, and other addresses resolve to the base RAM space (the ARM9). Calls from ARM9 code into an overlay range do **not** resolve, because Ghidra cannot know which overlay is loaded. That is expected, not a mapping error.

## 2b. Or build it in the Ghidra GUI

1. `ghidraRun` (Linux) or `ghidraRun.bat` (Windows); create a project **outside the repository**.
2. *File → Import File* → `arm9.bin`. Format **Raw Binary**, Language **ARM v5t 32 little `ARM:LE:32:v5t`**, compiler `default`. Under *Options*, set the base address to the ARM9 RAM address in `manifest.json` (`0x02000000` normally; the script rebuilds the map anyway).
3. Open the program and answer **No** when asked to analyse.
4. *Window → Script Manager* → *Manage Script Directories* → add `tools/ghidra` from this repository. Run **RescueNdsImport.java** (category *NDS*) and choose `manifest.json`.
5. *Analysis → Auto Analyze*. Then run **RescueNdsReport.java** and enter `ov_0001+0x72688`.

The GUI path uses the same script, but it has not been run in this repository's tests (only the headless path has, see below).

## 2c. Find the rest of the overlay code

Auto-analysis only follows code from entry points it knows, and it leaves literal-pool words untyped, so references through them are missing. On the supported dump only overlays 0, 1 and 7 hold code (the other 142 are data, see V8 in [`verification.md`](verification.md#v8--ghidra-loads-arm9-and-overlays-at-real-addresses)). After the import, run [`RescueOverlayDiscover.java`](../tools/ghidra/RescueOverlayDiscover.java) on those three:

```sh
ghidra --project rescue-arm9 --program arm9.bin script run tools/ghidra/RescueOverlayDiscover.java -- all ov_0000 ov_0001 ov_0007
```
```powershell
ghidra --project rescue-arm9 --program arm9.bin script run tools\ghidra\RescueOverlayDiscover.java -- all ov_0000 ov_0001 ov_0007
```

(or from the Script Manager, category *NDS*, with the same arguments). It creates functions at ARM prologues and after function returns, re-runs analysis, and types pool words that point into the same overlay or the ARM9 as pointers. On the supported dump: 112 more functions and 3,621 pool pointers. A second run changes nothing. Without arguments it processes only overlays that have no functions; `dry` counts candidates without changing anything.

## 2d. Apply the known names

[`symbols.md`](symbols.md) lists every function and global named so far. [`RescueApplySymbols.java`](../tools/ghidra/RescueApplySymbols.java) applies the whole table (names, signatures, data types), then checks each row and ends with `all checks passed`. [`RescueRngLabels.java`](../tools/ghidra/RescueRngLabels.java) does the same for the RNG and also checks the RNG constants.

```sh
ghidra --project rescue-arm9 --program arm9.bin script run tools/ghidra/RescueRngLabels.java
ghidra --project rescue-arm9 --program arm9.bin script run tools/ghidra/RescueApplySymbols.java
```
```powershell
ghidra --project rescue-arm9 --program arm9.bin script run tools\ghidra\RescueRngLabels.java
ghidra --project rescue-arm9 --program arm9.bin script run tools\ghidra\RescueApplySymbols.java
```

Both are safe to run again after you add rows.

## 3. What success looks like

The headless wrapper prints lines like these (from the synthetic test ROM; your dump has many more blocks):

```
RESCUE: block arm9                   02000000 - 020007ff  size 0x800
RESCUE: block autoload_0_01FF8000    01ff8000 - 01ff801f  size 0x20
RESCUE: block ov_0000                ov_0000::02100000 - ov_0000::021001ff  size 0x200  overlay
RESCUE: block ov_0001                ov_0001::02100000 - ov_0001::021003ff  size 0x400  overlay
RESCUE: mapped arm9 + 3 overlays, 12 blocks; ROM SHA-1 ...
RESCUE-REPORT: references to 02000020 (arm9+0x20): 4
RESCUE-REPORT:   from ov_0000::02100004 UNCONDITIONAL_CALL in ov_0000_start @ ov_0000::02100000
...
OK: project /home/you/rescue-re/ghidra/rescue-arm9.gpr
```

Check on your dump:

- `RESCUE: mapped arm9 + N overlays` where N is the number of ARM9 overlays in the manifest. The survey counted 145 overlays across the ARM9 and ARM7 tables ([`file-survey.md`](file-survey.md)); the manifest's `overlays` and `arm7_overlay_count` give the split.
- No `RESCUE: WARNING` about overlapping blocks, and the ROM SHA-1 is the supported one (no `UNSUPPORTED/SYNTHETIC` line).
- `RESCUE: block shared 027ff000 - 027fffff`: the shared main-RAM page ([ARM7 program](#arm7-program-349), "Shared RAM").
- Functions are found in `arm9` and in the `ov_NNNN` blocks, and calls from overlays into the ARM9 resolve (`from ov_...` lines).
- **V8 spot check:** the type chart `gTypeEffectivenessChart` is in overlay 1 at decoded offset `0x72688` (V6). `--check ov_0001+0x72688` should list at least one reference, ideally from code or from a literal pool used by a function in `ov_0001`. If it lists none, look at the address in the GUI. The table may be reached through a pointer computed at run time, or analysis may have missed the function that uses it.

## 4. Record the V8 result

Fill the V8 entry of [`verification.md`](verification.md#v8--ghidra-loads-arm9-and-overlays-at-real-addresses) using its template. Record:

- **Environment:** OS, Ghidra version, JDK version (`java -version`), commit of this repository.
- **Evidence:** the command you ran; the `RESCUE: mapped ...` line; the block count; the number of BLZ-decoded overlays (`nds_extract_code.py` prints it); the function count from `RESCUE-REPORT: functions total`; and the `references to ov_0001::...` lines for the type-chart spot check. Addresses, counts and names are fine to commit. Code bytes, hex dumps and decompiler output are not ([`legal.md`](legal.md)).
- **Outcome:** *confirmed* only if all ARM9 overlays are mapped and the type-chart reference resolves; otherwise *partial*, with what is missing.

Also note whether you tried an NDS loader extension (e.g. NTRGhidra), as #18 asks. The script route does not need one.

## 5. REA (V9) on top of this project

V9 ([#19](https://github.com/TorratDev/rust-mm/issues/19)) checked [REA](https://github.com/morluto/rea) 6.5.0 against this project and did not adopt it: on Windows its Ghidra provider rejects ARM targets, and it imports binaries itself instead of opening this project, so it never sees the overlay mapping. Use ghidra-cli (section 6) instead. Details in the V9 entry of [`verification.md`](verification.md#v9--rea-workflow-on-arm-ds-binaries).

## 6. ghidra-cli

[ghidra-cli](https://github.com/akiselev/ghidra-cli) (GPL-3.0, tested with v0.2.2) runs Ghidra headless as a resident "bridge" and answers queries from the command line in well under a second: decompile, cross-references, renames, signatures, scripts. It is how the RNG work in [`re/rng.md`](re/rng.md) was done.

Setup (Linux and Windows; the release zip holds one `ghidra` binary, `ghidra.exe` on Windows):

```sh
ghidra config set ghidra_install_dir ~/tools/ghidra_12.1.4_PUBLIC
ghidra config set ghidra_project_dir ~/rescue-re/ghidra
ghidra doctor
```
```powershell
ghidra config set ghidra_install_dir C:\tools\ghidra_12.1.4_PUBLIC
ghidra config set ghidra_project_dir C:\rescue-re\ghidra
ghidra doctor
```

Use:

```sh
ghidra --project rescue-arm9 --program arm9.bin decompile ov_0001::0219d058
ghidra --project rescue-arm9 --program arm9.bin x-ref to 0x020df704
ghidra --project rescue-arm9 --program arm9.bin script run tools/ghidra/RescueRngLabels.java
ghidra --project rescue-arm9 --program arm9.bin script run tools/ghidra/RescueNdsReport.java -- ov_0001+0x72688
```
```powershell
ghidra --project rescue-arm9 --program arm9.bin decompile ov_0001::0219d058
ghidra --project rescue-arm9 --program arm9.bin x-ref to 0x020df704
ghidra --project rescue-arm9 --program arm9.bin script run tools\ghidra\RescueRngLabels.java
ghidra --project rescue-arm9 --program arm9.bin script run tools\ghidra\RescueNdsReport.java -- ov_0001+0x72688
```

Things to know:

- **One opener at a time.** The bridge opens the project like the GUI does. Save and close the GUI before you start the bridge, and stop the bridge (`ghidra --project rescue-arm9 stop`) before you reopen the GUI. Changes made through the bridge are on disk after it stops.
- **Stop it when you are done.** The bridge listens on `127.0.0.1` without authentication and can run scripts, so any local program could drive it while it runs.
- **Starting from a script:** the first command starts the bridge as a child process, which keeps the caller's output pipe open. When you capture output (for example `x=$(ghidra ...)` in bash, or `$x = ghidra ...` in PowerShell), start it first, detached from the pipe: on Linux `ghidra --project rescue-arm9 --program arm9.bin start >/dev/null 2>&1 &` (in PowerShell, `Start-Process ghidra -ArgumentList '--project','rescue-arm9','--program','arm9.bin','start'`), then wait for `ghidra --project rescue-arm9 status` to show `State: running`.
- **Script arguments** go after `--`. `script run` does not show compile errors; compile the script with `javac` against Ghidra's jars to see them. A script method must not reuse a `FlatProgramAPI` name (`find`, `setPlateComment`, ...).
- Overlay addresses are written `ov_NNNN::ADDRESS`. Calls from the ARM9 into an overlay land on the `ram` address, not the overlay's.

### Reading overlay memory (#179 P1)

`ghidra memory read` failed on overlay addresses in our test. It rejected `ov_0001::0214C0A4` in upper and lower case, with and without `0x`, and with sizes 4 and 8, and reported `Failed to read memory: Error at index 0`, as if the last hex digit were dropped. Read the words through a small read-only GhidraScript run by the bridge instead. The script takes the output file as its first argument, so the result stays outside the repo:

```java
import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;

public class ReadWords extends GhidraScript {
    @Override
    public void run() throws Exception {
        String[] args = getScriptArgs();
        StringBuilder out = new StringBuilder();
        for (int i = 1; i < args.length; i++) {
            Address ad = currentProgram.getAddressFactory().getAddress(args[i]);
            if (ad == null) {
                out.append(args[i]).append(" bad\n");
                continue;
            }
            out.append(String.format("%s = 0x%08X%n", ad, currentProgram.getMemory().getInt(ad)));
        }
        java.nio.file.Files.writeString(java.nio.file.Path.of(args[0]), out.toString());
    }
}
```

Run it against the project of the copy you are reading. For a copy named `<x>`, that is `rescue-arm9-<x>`; for the project itself it is `rescue-arm9`:

```sh
ghidra --project rescue-arm9-<x> --program arm9.bin script run ReadWords.java -- /path/outside/repo/words.txt ov_0001::0214C0A4 ov_0001::02179124
```

Then read `/path/outside/repo/words.txt`. Notes:

- `script run` does not return `println` output, so the script writes its result to the file. Use a path outside the repo and do not commit the file.
- `getInt` reads little-endian for this program. For the five pool words in #179 P1, the values read this way matched the overlay-file values.
- The script only reads. It changes nothing in the project.
- To cross-check a word, use `ghidra --project ... --program arm9.bin x-ref to ov_0001::ADDRESS`. It lists the loads of each pool word.
- `disasm` at a pool word fails with "No instruction", because the word is data.

### Reading overlay words without the bridge (#350)

[`tools/ov_read.py`](../tools/ov_read.py) reads 32-bit words from the extracted files (section 1), with no Ghidra and no bridge. It takes the address as Ghidra prints it, with the overlay named, and works offline on your own dump:

```sh
python3 tools/ov_read.py ov_0001::0214C0A4          # one word
python3 tools/ov_read.py ov_0001::0214C0A4 4        # four consecutive words
python3 tools/ov_read.py arm9::02000010             # the ARM9 image
```

- An address inside several overlays (overlays share RAM) is refused until you name the one you mean.
- A word past the end of its space, or in BSS, is refused: BSS is not in any file.
- It reads `--code DIR` (default `extracted/code`, or `$RESCUE_CODE`) and changes nothing. Its output is game data: never commit it.
- Tests on the synthetic ROM: `python3 -m unittest discover -s tools/tests -v`.

### ARM7 program (#349)

The ARM7 binary is a second program in the same project, `arm7.bin`, with its own address space (ARMv4T). `nds_extract_code.py` writes `arm7.bin` and an `"arm7"` entry in `manifest.json` laid out like the ARM9 one: the static part, the static BSS and the autoload sections, read from the ARM7 module params (header word `0x74`), plus any ARM7 overlays (`overlay7_NNNN.bin`, `"arm7_overlays"`). No ARM7 binary means `"arm7": null`. `import.sh --arm7` imports it, and `RescueNdsImport.java` maps it from the manifest (second script argument `arm7`). The ARM9 program is not touched by this import.

On the supported dump the static part is only `0x1B0` bytes at `02380000` (the entry `_start`). Most ARM7 code runs from two autoloads: `037F8000` (shared WRAM, `0x10234` bytes plus `0x3874` BSS) and `027E0000` (`0x182A0` bytes plus `0x1968` BSS). There are no ARM7 overlays. An address inside `arm7.bin` is therefore not its RAM address past `+0x1B0`: use the block addresses Ghidra shows, never `02380000 + file offset`.

```sh
python3 tools/nds_extract_code.py <ROM> -o ~/rescue-re/code    # a manifest from before this change lacks the ARM7 layout
tools/ghidra/import.sh --arm7 ~/rescue-re/code ~/rescue-re/ghidra rescue-arm9 --check 027FFFA8
ghidra --project rescue-arm9 --program arm7.bin decompile 037fec28
```
```powershell
python tools\nds_extract_code.py <ROM> -o C:\rescue-re\code
.\tools\ghidra\import.ps1 -Arm7 -CodeDir C:\rescue-re\code -ProjectDir C:\rescue-re\ghidra -Check 027FFFA8
ghidra --project rescue-arm9 --program arm7.bin decompile 037fec28
```

The import prints the blocks (`arm7`, `autoload_0_037F8000` and its `_bss`, `autoload_1_027E0000` and its `_bss`, `io`, `io_ipc`, `shared`). The check address `027FFFA8` is the key shadow word (`docs/re/io.md`). It should list two references, both in `FUN_037fec28`: a load at `037FEC50` and the store at `037FEC54`. To run the check on an imported project without importing again:

```sh
$GHIDRA_INSTALL_DIR/support/analyzeHeadless ~/rescue-re/ghidra rescue-arm9 -process arm7.bin -noanalysis -readOnly \
  -scriptPath tools/ghidra -postScript RescueNdsReport.java 027FFFA8
```

- `--program arm7.bin` works in every ghidra-cli command (`decompile`, `x-ref to`, `function list`), with the same one-opener rule as the ARM9.
- **Text export:** `tools/ghidra/export.sh ~/rescue-re/export-arm7 ~/rescue-re/ghidra arm7.bin` (about 25 s). The `re_*` helpers read it with `RESCUE_EXPORT=~/rescue-re/export-arm7` (for example `RESCUE_EXPORT=~/rescue-re/export-arm7 re_refs 027fffa8`). Regenerate it after an ARM7 import.
- **Shared RAM:** both programs map `027FF000`..`027FFFFF` as an uninitialised, volatile block `shared` ([`RescueSharedRam.java`](../tools/ghidra/RescueSharedRam.java)). It is the top 4 KiB of main RAM, where each CPU reads words the other writes (the key shadow word `027FFFA8`, `027FFC3C` and others). The import scripts run it after `RescueNdsImport.java`; on an existing project, run it on each program (it does nothing if the block is there):

  ```sh
  for p in arm9.bin arm7.bin; do
    $GHIDRA_INSTALL_DIR/support/analyzeHeadless ~/rescue-re/ghidra rescue-arm9 -process $p -noanalysis \
      -scriptPath tools/ghidra -postScript RescueSharedRam.java
  done
  ```

  Its values exist only at run time; read them with a py-desmume probe.
- Copies: make them again after an ARM7 import (below). The copies `rescue-arm9-a`, `-b`, `-c`, `-r` and `-r2` were made on 2026-11-27 after the ARM7 layout import, so they have it and the `docs/symbols.md` names. Older copies are in `~/rescue-re/backup-646/copies/`.
- **Making a copy again** (after an import or `RescueApplySymbols.java`), with no bridge or GUI open on either project: a copy is the `.rep` folder plus an empty `.gpr`, and the folder does not store its own name.

  ```sh
  cd ~/rescue-re/ghidra
  mv rescue-arm9-a.rep <backup folder>/   # or rm -rf, once nothing needs the old copy
  cp -a rescue-arm9.rep rescue-arm9-a.rep && touch rescue-arm9-a.gpr
  ```

## 7. Text export for read-only questions

Most questions about the binary are read-only: what a function does, who refers to an address. [`RescueExport.java`](../tools/ghidra/RescueExport.java) dumps the whole project to text once, so those are answered with a text search and no bridge has to run. Several sessions can read the export at the same time, which the one-opener rule above does not allow for a project.

```sh
ghidra --project rescue-arm9 --program arm9.bin script run tools/ghidra/RescueExport.java -- ~/rescue-re/export
```
```powershell
ghidra --project rescue-arm9 --program arm9.bin script run tools\ghidra\RescueExport.java -- C:\Users\you\rescue-re\export
```

Preferred: the wrapper runs the export headless into an empty folder, stamps it with the SHA-1 of `docs/symbols.md`, and reports the failed functions and the wall-clock time. It needs `GHIDRA_INSTALL_DIR` and a JDK 21, and the bridge and GUI closed:

```sh
GHIDRA_INSTALL_DIR=~/tools/ghidra_11.4.3_PUBLIC tools/ghidra/export.sh ~/rescue-re/export ~/rescue-re/ghidra
tools/ghidra/export.sh --check ~/rescue-re/export     # exit 1 once docs/symbols.md has changed
```
```powershell
.\tools\ghidra\export.ps1 -ExportDir C:\rescue-re\export -ProjectDir C:\rescue-re\ghidra
.\tools\ghidra\export.ps1 -Check -ExportDir C:\rescue-re\export
```

Before the export, apply the names: `RescueApplySymbols.java` renames and types the program from `docs/symbols.md` and prints one `RESCUE-SYMBOLS: OK` or `FAIL` line per row. Close the bridge and run it headless:

```sh
"$GHIDRA_INSTALL_DIR/support/analyzeHeadless" ~/rescue-re/ghidra rescue-arm9 -process arm9.bin -noanalysis \
  -scriptPath tools/ghidra -postScript RescueApplySymbols.java "$PWD/docs/symbols.md"
```

The script is safe to run again. Rows it reports as `FAIL` have a conflict in `docs/symbols.md` (two names for one address, or a type Ghidra cannot parse) and must be fixed in the table, not in Ghidra.

Regenerate the export after `docs/symbols.md` changes, and check it with `--check` before you rely on it. Note that the `--check` mode only compares `docs/symbols.md`: it does not see a changed Ghidra project, so rerun the export after any rename or import too.

Any project that holds the analysed `arm9.bin` works, for example a copy such as `rescue-arm9-a`; "Requested project program file(s) not found: arm9.bin" means the project you named holds no program. It decompiles every function, so expect it to take about as long as the analysis did. If the bridge call times out, run the script headless instead, with the bridge and the GUI closed:

```sh
"$GHIDRA_INSTALL_DIR/support/analyzeHeadless" ~/rescue-re/ghidra rescue-arm9 -process arm9.bin -noanalysis -readOnly \
  -scriptPath tools/ghidra -postScript RescueExport.java ~/rescue-re/export
```

What it writes:

| File | Content |
|---|---|
| `ram/<address>_<name>.c`, `ov_NNNN/<address>_<name>.c` | one decompiled function each |
| `functions.tsv` | address, name, signature, file |
| `xrefs.tsv` | every reference to a memory address: from, from_function, type, to, to_name |
| `FAILED` | functions that did not decompile, with the reason |
| `STAMP` | date, program and counts, written last |

Using it:

- Find a function by name or address: `grep -i dungeonrand ~/rescue-re/export/functions.tsv`, then read the file it names.
- Find references: `grep 0219d058 ~/rescue-re/export/xrefs.tsv`. Search for the bare offset, not `ov_0001::0219d058`: calls into an overlay from outside it land on the `ram` address, and the bare offset matches both.
- No `STAMP` means the export did not finish. Do not use it.
- The export is a snapshot. Rerun it (into an empty directory; the script refuses a non-empty one) after anything that renames or adds functions: `RescueApplySymbols.java`, `RescueRngLabels.java`, `RescueOverlayDiscover.java`.
- It is derived from the retail ROM. Keep it outside the repository and never commit any of it ([`legal.md`](legal.md)).
- It does not replace the bridge for memory words (see "Reading overlay memory"), disassembly, addresses outside any function, or functions listed in `FAILED`.

## Tested so far

- **2026-10-14, Linux, sandbox, no retail dump.** Ghidra 11.4.3 (`ghidra_11.4.3_PUBLIC_20251203.zip`), OpenJDK 21.0.12. Synthetic ROM from [`tools/tests/synth_nds.py`](../tools/tests/synth_nds.py) (`--compress-arm9`: BLZ-compressed ARM9, two autoloads, three overlays, two of them BLZ-compressed, two sharing `0x02100000`). `import.sh` mapped 12 blocks. Analysis found the overlay functions from their static-initialiser entries. Calls from all three overlays to `0x02000020` resolved to the ARM9, and each overlay's literal-pool pointer resolved inside its own overlay space. `import.ps1` was not run (the test session could not run PowerShell).
- **2026-10-14, Windows 11, supported dump.** Ghidra 12.1.4, JDK 25.0.4, headless import wrapper. All 145 overlays mapped (154 blocks); auto-analysis found functions in `arm9` and overlays 0, 1, 2 and 7 only; the other overlays are data. After `RescueOverlayDiscover.java` (step 2c), the type-chart check finds 4 references. Details in V8 of [`verification.md`](verification.md#v8--ghidra-loads-arm9-and-overlays-at-real-addresses). ghidra-cli v0.2.2 used against the same project (section 6).
