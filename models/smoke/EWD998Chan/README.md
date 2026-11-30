# EWD998Chan trace smoke test

`models/trace-check.sh` runs this directory to prove the pinned TLC and CommunityModules jars can do
trace validation at all. It is not a baukit model, so `models/check.sh` skips `smoke/`.

Vendored without changes from [tlaplus/Examples](https://github.com/tlaplus/Examples) at commit
`1648ea477542bb347cb80d6eca323a26a91433a4`, `specifications/ewd998/` (MIT License, see `LICENSE.md`):
`EWD998.tla`, `EWD998Chan.tla`, `EWD998ChanTrace.tla`, `EWD998ChanTrace.cfg`, `Utils.tla`,
`AsyncTerminationDetection.tla` and `traces/EWD998ChanTrace.ndjson`.

`TLAPS.tla` comes from [tlaplus/tlapm](https://github.com/tlaplus/tlapm) at commit
`f2f4cf73d47ca3d9c7f53982314d15640b71f630`, `library/TLAPS.tla` (BSD 2-clause, see `LICENSE-TLAPS`).
`EWD998.tla` extends it, and neither jar ships it.

`traces/EWD998ChanTrace_rejected.ndjson` is the same trace with one changed line: line 3 delivers a
payload message to node 3 instead of node 4, and TLC must reject it.
