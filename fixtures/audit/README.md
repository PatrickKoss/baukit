# Audit chain vectors

`chain-v1.json` holds three chained `baukit-audit` entries for tenant `tenant-a`: each event as JSON,
its canonical payload bytes and digest, its canonical entry bytes, `prev_hash` and `hash`, all hex.
A Python reference encoder written from the crate README produced the file, separately from the
Rust code. `rust/crates/baukit-audit/tests/vectors.rs` replays it. Edit the vectors only together
with a change to the encoding, which also bumps the `v1` domain tags.
