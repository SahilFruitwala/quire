# Quire

A from-scratch PDF engine in Rust, shipped to JS/TS as WASM. See `docs/DECISIONS.md`.

## Layout

| Path | What |
|---|---|
| `crates/core` | `quire-pdf`, the engine |
| `crates/wasm` | `quire-pdf-wasm`, the npm binding (`@sahilfruitwala/quire`); `js/` holds the hand-written entries |
| `fuzz` | `cargo fuzz` targets (nightly, outside the workspace) |
| `deny.toml` | license gate: permissive licences only |

## Commands

```sh
cargo test                      # unit tests
cargo clippy --workspace -- -D warnings
cargo deny check                # license / ban / advisory gate
./scripts/build-wasm.sh         # builds crates/wasm/pkg, fails above 2 MB
node scripts/smoke.mjs          # Node calls into the built package
(cd fuzz && cargo fuzz run header -- -max_total_time=60)
```

Tools: Rust 1.99.1 with `wasm32-unknown-unknown` (pinned in `rust-toolchain.toml`), nightly for fuzzing, `wasm-bindgen-cli` 0.2.130 (must match the crate pin), Binaryen `wasm-opt`, `cargo-deny`, `cargo-fuzz`.
