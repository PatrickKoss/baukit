# Audit chain vectors

`chain-v1.json` and `chain-v2.json` hold chained `baukit-audit` entries for tenant `tenant-a`, written with event
version 1 and 2. All entries of version 1 lie in the main chain. In version 2 each entry names its `chain`, `main`,
`consent` or `billing`, and each chain counts its own `seq`. A version keeps its file when a later one follows,
because old entries must still verify. Each entry has its event as JSON, its canonical payload bytes and digest,
its canonical entry bytes, `prev_hash` and `hash`, all hex. A Python reference encoder written from the crate
README produced the files, separately from the Rust code. `rust/crates/baukit-audit/tests/vectors.rs` replays them.
Edit the vectors only together with a change to the encoding, which also bumps the `v1` domain tags or the event
version.
