# Beichen Builder

Native Blood region editing plugin for BeichenMC with selections, clipboards, shapes, patterns, masks, brushes, and undo/redo.

**v1.0.0-alpha.1 · BeichenMC v1.0.0-alpha.1 · Linux x86_64 · MIT**

Supports cuboid selections, wand interactions, weighted patterns, masks, procedural shapes, nearby cleanup, clipboards, brushes, and batched undo/redo history.

Commands: `//pos1`, `//pos2`, `//sel`, `//expand`, `//contract`, `//inset`, `//outset`, `//shift`, `//size`, `//count`, `//distr`, `//set`, `//replace`, `//walls`, `//faces`, `//outline`, `//hollow`, `//center`, `//sphere`, `//hsphere`, `//cyl`, `//hcyl`, `//pyramid`, `//hpyramid`, `//drain`, `//extinguish`, `//removenear`, `//replacenear`, `//stack`, `//move`, `//copy`, `//cut`, `//paste`, `//rotate`, `//flip`, `//brush`, `//mask`, `//undo`, `//redo`, `//cancel`.

Native package: `xb_builder` (live-reloadable, `caps: []`).

## Install

Download `xb_builder.so` and `SHA256SUMS` from the [alpha release](https://github.com/beichenmc/beichen-builder/releases/tag/v1.0.0-alpha.1). Run `sha256sum -c SHA256SUMS` in the download directory. With the server stopped, copy the verified libraries into `plugins/` and start BeichenMC with `--plugin-dir ./plugins`. Replace files with the same names rather than loading duplicate copies.

Native plugins run in the server process. Only load trusted code. Back up your data and test in a separate server directory before migrating; this alpha does not guarantee feature or data compatibility with [Rust/WASM v0.5](https://github.com/beichenmc/beichen-builder/tree/rust-v0.5).

## Build and test

Install [Blood 0.0.23](https://github.com/anomalyco/blood/releases/tag/v0.0.23), Clang 16+ and GNU binutils. From the repository root:

```sh
./build.sh
```

This checks and tests the workspace, then writes the native libraries and checksums to `dist/`. The [BeichenMC SDK snapshot](https://github.com/beichenmc/beichenmc/tree/e2c9d90a37ef1d018fd225722fb59e318aa90fee/pkg/xb_api) is included in `vendor/` with `xb_math`. No engine checkout or Rust toolchain is required.

## Interoperability Notice

This is an independent Blood implementation for BeichenMC. No third-party plugin source is bundled. Command and protocol names identify compatibility only; no affiliation or endorsement is implied.
