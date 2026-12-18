# Changelog

All notable changes to `beichen-builder` are documented in this file.

## [0.7.0] - 2026-12-18

### Added
- Procedural cone generation commands `//cone <pattern> <radius> [height]` and `//hcone <pattern> <radius> [height]` (`worldedit.generation.cone`), supporting elliptical radii (`rx,rz`), inverted cones via negative heights, and `#clipboard` tiling patterns.
- Flood-fill cavity commands `//fill <pattern> <radius> [depth]` (`worldedit.fill`, horizontal + downward BFS) and `//fillr <pattern> <radius> [depth]` (`worldedit.fill.recursive`, 6-directional BFS into overhangs at or below player Y), supporting `#clipboard` patterns with bounded scans.
- Gravity brush `//brush gravity [radius] [-h]` (`worldedit.brush.gravity`) settling blocks downward in each column while respecting `//mask` as immovable obstacles, and per-brush raycast range modifier `//brush range <distance>` (`worldedit.brush.options.range`, `1..=256`).
- Completed `#clipboard` tiling pattern support across `//overlay`, `//hollow`, and `//move` leave-patterns.
- Updated `plugin.toml` (62 commands), tab completion, and added 4 new native unit tests (60 total).

## [0.6.2] - 2026-12-17

### Fixed
- Gate brush right-click painting on Creative mode like the selection wand, so bound brush items never cancel Survival or Adventure right-clicks.
- Accept `worldedit.wand` as well as `worldedit.selection.pos` for wand clicks, so a player granted only `worldedit.wand` gets a working selection wand.

## [0.6.1] - 2026-12-17

### Fixed
- The wooden axe selection wand now only intercepts block clicks in Creative mode; in Survival and Adventure the click is not cancelled, so the axe chops trees and strips logs normally.

## [0.6.0] - 2026-12-16

### Added
- `#clipboard` tiling pattern support across `//set`, `//replace`, `//walls`, `//faces`/`//outline`, `//center`, `//line`, `//sphere`/`//hsphere`, `//cyl`/`//hcyl`, `//pyramid`/`//hpyramid`, `//replacenear`, and sphere/cylinder brushes using Euclidean modulo wrapping.
- Clipboard brush `//brush clipboard [-a] [-o]` (`worldedit.brush.clipboard`) stamping the player's clipboard via host `Paste` (preserving block entities) or masked `SetBlocks` when a brush mask is active.
- Brush modifier subcommands `//brush size <radius>` (`worldedit.brush.options.size`) and `//brush material <pattern>` / `//brush mat <pattern>` (`worldedit.brush.options.material`) to update bound brushes in place.
- World utility commands `//flora [radius]` (`worldedit.flora`, scattering grass/flowers on exposed grass and dead bushes/spaced cacti on sand) and `//replacenear <radius> <mask> <pattern>` (`worldedit.replacenear`, supporting negated masks and `#clipboard`).
- Updated `plugin.toml` (58 commands), tab completion, and 5 new native unit tests (53 total).

## [0.5.0] - 2026-12-14

### Added
- Terrain heightmap smoothing command `//smooth [iterations] [mask]` (`worldedit.region.smooth`) and smooth brush `//brush smooth [radius] [iterations]` (`worldedit.brush.smooth`, compatible with `//mask`) using a 3x3 Gaussian-weighted filter that preserves surface strata.
- 3D line geometry command `//line <pattern> [thickness]` (`worldedit.region.line`) rasterizing between raw `pos1` and `pos2` endpoints with optional spherical thickness radius and block caps.
- World utility commands: `//green <radius> [-f]` (`worldedit.green`), `//extinguish <radius>` / `//ex <radius>` (`worldedit.extinguish`), `//removenear <mask> [radius]` (`worldedit.removenear`), `//removeabove [size] [height]` (`worldedit.removeabove`), and `//removebelow [size] [height]` (`worldedit.removebelow`).
- Updated `plugin.toml` (56 commands), tab completion, and 5 new native unit tests (48 total).

## [0.4.0] - 2026-12-11

### Added
- Guest-side mask negation (`!<mask>`) across `//count`, `//replace` (including 1-arg `//replace <pattern>` for non-air replacement), and item-bound brushes (`//mask [mask]`, `//brush mask [mask]`, `worldedit.brush.options.mask`).
- Region geometry and terrain commands: `//center <pattern>` (`worldedit.region.center`), `//outline <pattern>` (alias for `//faces`), `//overlay <pattern>` (`worldedit.region.overlay`), `//naturalize` (`worldedit.region.naturalize`), and `//hollow [thickness] [pattern]` (`worldedit.region.hollow`).
- World utility commands over bounded `world.get-blocks` scans and paced `SetBlocks` jobs: `//drain <radius> [-w]`, `//fixwater <radius>`, `//fixlava <radius>`, `//thaw <radius>`, and `//snow <radius>`.
- 9 new native unit tests (43 total) covering negated masks, brush mask descriptions, selection center parity, overlay, naturalize, hollow BFS, and fluid/snow/thaw utilities.

## [0.3.1] - 2026-12-10

### Changed
- Fast-path wand interact checks using cached `wand_id`, drop unused `mc-data` dependency, and shrink release WASM binary and stack size.

## [0.3.0] - 2026-12-09

### Added
- Clipboard mirroring (`//flip [direction]`, `worldedit.clipboard.flip`) reversing cells, origin offset, block-entity relative coordinates, and directional block-state properties (`facing`, `half`, `hinge`, `type`, `shape`, `rotation`, `orientation`, directional connections).
- Procedural pyramid generation (`//pyramid`, `//hpyramid`, `worldedit.generation.pyramid`) with size and block caps.
- Item-bound brush system (`//brush` / `//br sphere|cyl|none|info`, `worldedit.brush.sphere`, `worldedit.brush.cylinder`) painting at the targeted block on right-click via paced `SetBlocks` jobs.
- Selection analysis and bulk transform commands: `//count <mask>`, `//distr [-d]`, `//stack <count> [direction] [-a] [-s]`, and `//move <count> [direction] [leave-pattern] [-a] [-s]` with bounded `world.get-blocks` reads and unloaded-chunk validation.
- Expanded tab completion and 11 new unit tests covering clipboard flipping, pyramids, brushes, mask counting, block distribution, stacking, and overlapping moves.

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
