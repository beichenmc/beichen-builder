# Changelog

All notable changes to `beichen-builder` are documented in this file.

## [0.2.0] - 2026-12-07

### Added
- Selection manipulation commands: `//hpos1`, `//hpos2`, `//expand` (including `vert`), `//contract`, `//shift`, `//outset [-h|-v]`, `//inset [-h|-v]`, and optional explicit coordinates (`x,y,z` or `x y z`) for `//pos1` / `//pos2`.
- Procedural geometry commands over paced `SetBlocks` jobs with memory and radius caps: `//walls`, `//faces`, `//sphere`, `//hsphere`, `//cyl`, and `//hcyl`.
- `//schem delete <name>` (`worldedit.schematic.delete`) and `//cancel` (`worldedit.cancel`) with per-player active region job tracking.
- Expanded tab completion for `//schem`, `//rotate`, `//paste`, `//expand`, `//contract`, `//shift`, `//outset`, and `//inset`.
- Unit test suite (23 tests) covering pattern/mask parsing, Sponge v2/v3 schematics, selection geometry, procedural shapes, rotation angles, and job tracking.

### Fixed
- Bracket-aware pattern and mask parsing so block states with multiple properties (e.g. `oak_stairs[facing=north,half=top]`) are not split on inner commas.
- `//size` dimension calculation now uses 64-bit arithmetic to avoid `i32` overflow on extreme coordinates.
- `//rotate` now accepts negative angles and arbitrary multiples of 90° (e.g. `-90`, `0`, `360`).
- Sponge v2 schematic decoder now also reads legacy `TileEntities` lists and rejects oversized 5-byte varints.

## [0.1.1] - Initial release
- Initial BeichenMC WASM plugin release (`//wand`, `//pos1`, `//pos2`, `//sel`, `//size`, `//set`, `//replace`, `//copy`, `//cut`, `//paste`, `//rotate`, `//undo`, `//redo`, `//schem save|load|list`).
