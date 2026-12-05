# Trace event vectors

Trace validation checks that a run of the real code is a behavior of a TLA+ model. The code writes
one JSON object per line (NDJSON) and TLC reads the file through the `Json` community module.
`schema-v1.json` describes one line. `generated-v1.json` holds the vectors every emitter must
reproduce byte for byte: the Rust crate `baukit-trace` and the TypeScript package
`@baukit/trace-validation`. Both replay every vector in their tests.

`generate.py` writes `generated-v1.json` with its own encoder, so the vectors do not come from the
code they test. `make vectors-check` reruns it and fails when the committed file differs.

## Line format

```json
{"v":1,"model":"JobLease","seq":3,"clock":3,"node":"w1/s2","event":"Claim","args":{"job":"j-1"},"state":{"status":"running"}}
```

- Keys come in this order: `v`, `model`, `seq`, `clock`, `vc` (optional), `node`, `event`, `args`,
  `state`. Keys inside `vc`, `args`, `state` and every nested object are sorted by byte value.
- No whitespace outside strings.
- `v` is 1. `model` is the TLA+ module name and `event` the event name; both match
  `^[A-Za-z][A-Za-z0-9_]*$`. `node` is the emitter id, any non-empty string.
- `seq` counts lines per file from 1. `clock` is a Lamport clock. `vc` maps node ids to vector clock
  components and appears only in cross-process traces. All three fit in a signed 64-bit integer.
- Values are strings, signed 64-bit integers, booleans, arrays and objects. There is no null and
  no float: a value that is absent leaves its key out.
- Object keys are printable ASCII without space, `"` or `\`, so every language sorts them the same.
- Strings escape `"`, `\`, `\b`, `\f`, `\n`, `\r` and `\t` in their short form and every other
  character below U+0020 as `\u00xx` with lowercase hex. Nothing else is escaped: `/`, U+007F,
  U+2028 and non-ASCII text stay literal UTF-8. This is the output of `JSON.stringify`.

TLC stores integers in 32 bits. Values outside that range are valid lines but a trace spec cannot
compare them, so models should log small integers.

## Invalid vectors

Each `invalid` entry names the error class an emitter must report: `invalid_key`, `invalid_name`
or `out_of_range`. A Rust or TypeScript type that cannot hold null or a float rejects those at
compile time, so the vectors do not list them.
