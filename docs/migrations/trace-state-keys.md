# Trace specs require their state keys

A trace spec under `models/<Name>/<Name>Trace.tla` lists the `args` and `state` keys of each event. Until now
only the `args` keys were required. A line could leave out a `state` key, and then TLC compared nothing: a
`Claim` without `status` was accepted whatever the code had stored. Now every key in `state` is required, and
a line without one is `invalid at line N: missing state keys {...}`.

You have to act when your product has its own `<Name>Trace.tla`. The new `BaukitTrace.tla` comes with the CLI.

## Find the keys your code leaves out

Run the paired tests with the new CLI:

```sh
baukit models verify
```

Each `missing state keys` line names an event and a key. First check whether the code can log the key. Take
the value from the row the statement returned, as for the other keys.

A device that records `ClientSync` itself logs `pending`. The [model's README](../../models/ClientSync/README.md#what-pending-means-for-a-products-own-recorder)
says which edits belong to it.

## Declare the keys that cannot always be there

Some lines have no value to log. A write that hit no row returns none. Move such a key from `state` to
`optional`:

```tla
TraceSchema ==
    [Claim |-> [args |-> {"attempt", "worker"}, state |-> {"attempt", "status"}],
     Complete |-> [args |-> {"attempt", "owned", "worker"}, state |-> {}, optional |-> {"attempt", "status"}]]
```

`optional` may be missing when the event has no such key. Then say in the action which lines need the key. The
operator `HasKeys` is new in `BaukitTrace.tla`:

```tla
/\ logline.args.owned => HasKeys(logline.state, {"attempt", "status"})
```

A line that breaks this condition is rejected, not invalid.

`Begin` of baukit's `SyncPull` spec has such a condition: every pull that is not a resync needs `hi`. A product
that builds its `TraceRecord` itself adds `.state("hi", window.hi)`. Without it the first `Begin` is rejected. From
0.53.0 the verdict names the key: `missing keys {"hi"}`.

## Update the golden traces

`models/<Name>/traces/*.ndjson` need every required key too. Write the value the model has after that line. Run
`baukit models trace` until each file gives the result its name states. A golden may now fail at an earlier
line, because a value it left out was the wrong one. Rename it to that line.

## Name every row a pull read

`SyncTrace::table_read` needs all rows the query returned, in its order, which is by revision and then by id. The
SyncPull spec now rejects a trace that leaves out a row, names one twice or has them in another order. A product
that passes its query result through unchanged has nothing to do.
