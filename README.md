# beichen-builder

Independent Rust/WASM region-editing plugin for BeichenMC with WorldEdit-compatible `//wand`, `//set`, `//copy`, `//paste`, `//undo`, `//schem` commands and Sponge `.schem` support.

Target runtime: **BeichenMC `v0.3.0-mc26.4`** (`beichenmc:plugin` WIT / `wasm32-wasip2`).

## Build

```bash
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
```

Output component: `target/wasm32-wasip2/release/builder.wasm`

## Interoperability Notice

This is an independent Rust implementation built for BeichenMC. No upstream source code is copied or bundled. Not affiliated with or endorsed by WorldEdit, EngineHub, or their authors.

## License

MIT License (see `LICENSE`).
