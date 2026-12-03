# Supported dumps

The tools accept only the dumps listed here. A dump is identified by the SHA-1 of the whole file: two files with the same SHA-1 are byte-for-byte identical, so every parser can rely on the data being where it expects. Any other file (another region or revision, a trimmed or patched ROM, a bad dump) is refused with an error that states its SHA-1 and points to this page. See [`legal.md`](legal.md): you supply a dump of a cartridge you own; the project never distributes one.

| ID (`rescue_nds::rom::RomId`) | Game | Platform | Region | Revision | Size (bytes) | SHA-1 |
|-------------------------------|------|----------|--------|----------|--------------|-------|
| `BlueRescueTeamEur` | Blue Rescue Team | NDS | EUR | `0` (header `0x1E` of reference dump) | 33,554,432 | `6f01887356268de39085df01490347bbcc3aa330` |

The list in code is `SUPPORTED_DUMPS` in [`crates/nds/src/rom.rs`](../crates/nds/src/rom.rs). Keep the two in sync. This is the reference dump used in Phase 0 ([`verification.md`](verification.md#dumps-used)).

Only whole-ROM hashes belong here. Hashes, sizes or other data of extracted files go in [`file-survey.md`](file-survey.md) under the rules in [`legal.md`](legal.md).

## Pointing the game and tools at your dump

1. Set the `RESCUE_ROM` environment variable to the path of your dump, or
2. set `rom_path` in your user `config.toml` (`%APPDATA%\rescue\config.toml` on Windows, `~/.config/rescue/config.toml` on Linux), or
3. create `rescue.toml` (git-ignored) in the working directory:

   ```toml
   rom_path = "roms/my-dump.nds"   # relative paths are relative to this file
   ```

   Use single quotes for Windows paths with backslashes: `rom_path = 'C:\roms\my-dump.nds'`.

`RESCUE_ROM` takes precedence over `config.toml`, which takes precedence over `rescue.toml`. Running ROM-dependent tests is described in [`rom-tests.md`](rom-tests.md).

## Checking a dump by hand

```sh
sha1sum my-dump.nds                       # Linux
Get-FileHash my-dump.nds -Algorithm SHA1  # Windows (PowerShell)
certutil -hashfile my-dump.nds SHA1       # Windows (cmd)
```

If a dump's SHA-1 does not match the table above, `rescue` refuses to load it and prints an error naming the file's SHA-1 and pointing to this document.

## Limitations

Features of Blue Rescue Team that the port does not have yet. Each one is shown, not hidden: the title menu lists it as Blue does, and choosing it opens a message that it is not available in this version (decision on [#537](https://github.com/TorratDev/rust-mm/issues/537); input for the support matrix of #88).

| Feature | Title menu entry (with a save) | Why it is not available | Later |
|---------|--------------------------------|-------------------------|-------|
| Friend Rescue | Friend Rescue | Needs the DS wireless link, which is not ported | not planned |
| Trade Items | Trade Items | Needs the DS wireless link, which is not ported | not planned |
| Wonder Mail | Wonder Mail | Needs the rescue password system, which is not ported | porting the passwords can be an issue under #78 |

The Adventure Log screen shows what the port's save holds (the suspended run's floors and team), not Blue's career record. The text of these three entries' descriptions is not shown on the menu: their message ids are not known.
