----------------------------- MODULE BaukitTrace -----------------------------
(* Trace validation library for the baukit models. It follows the technique
   of Cirstea, Kuppe, Loillier and Merz, "Validating Traces of Distributed
   Programs Against TLA+ Specifications" (2024). Reference, not copied:
   templates/TraceSpec.tla in github.com/tracevalidation/trace_validation_tools.

   models/trace-check.sh converts the NDJSON trace into the generated module
   TraceData (scripts/trace_to_tla.py), which defines TraceLog. A trace spec
   instantiates this module with its own variables:
       VARIABLE l
       INSTANCE BaukitTrace WITH traceVars <- vars

   Acceptance is an inverted invariant. TraceIncomplete is violated exactly
   when some behavior moved the cursor past the last line, so TLC reporting
   that violation means the whole trace was matched. If TLC finds no
   violation, no behavior consumed the trace and the trace is rejected. *)
EXTENDS Naturals, Sequences, TLC, TraceData

CONSTANT Schema

VARIABLES
    l,          \* cursor: index of the next trace line to match
    traceVars   \* the model's variables, substituted by the trace spec

logline == TraceLog[l]

TraceCursorInit == l = 1 /\ TLCSet(1, 0)

\* The line at the cursor carries event e. The caller conjoins the action.
IsEvent(e) ==
    /\ l \in 1..Len(TraceLog)
    /\ logline.event = e
    /\ l' = l + 1

\* An action the code does not log. It leaves the cursor where it is.
Silent(A) == A /\ UNCHANGED l

\* Logged key k of record r, if present, equals v. The schema requires every
\* key that is not in its event's optional set.
Logged(r, k, v) == k \in DOMAIN r => r[k] = v

\* Record r carries every key of ks. A trace spec conjoins it for optional
\* keys that some lines need: logline.args.owned => HasKeys(logline.state, ks).
HasKeys(r, ks) == ks \subseteq DOMAIN r

\* Schema maps an event to [args |-> keys, state |-> keys], all required, and
\* to optional |-> keys when a line may leave some state keys out.
OptionalState(e) == IF "optional" \in DOMAIN Schema[e] THEN Schema[e].optional ELSE {}

\* "" when line i fits Schema, otherwise what is wrong with it.
LineProblem(i) ==
    LET e == TraceLog[i]
    IN  IF e.event \notin DOMAIN Schema
            THEN "unknown event " \o e.event
        ELSE IF DOMAIN e.args \ Schema[e.event].args # {}
            THEN "unknown args keys " \o ToString(DOMAIN e.args \ Schema[e.event].args)
        ELSE IF Schema[e.event].args \ DOMAIN e.args # {}
            THEN "missing args keys " \o ToString(Schema[e.event].args \ DOMAIN e.args)
        ELSE IF DOMAIN e.state \ (Schema[e.event].state \cup OptionalState(e.event)) # {}
            THEN "unknown state keys " \o
                 ToString(DOMAIN e.state \ (Schema[e.event].state \cup OptionalState(e.event)))
        ELSE IF Schema[e.event].state \ DOMAIN e.state # {}
            THEN "missing state keys " \o ToString(Schema[e.event].state \ DOMAIN e.state)
        ELSE ""

\* Checked before model checking. A misspelled or missing key would otherwise
\* switch its Logged check off, so the first bad line stops TLC with a printed
\* <<"trace schema error", line, problem>>.
TraceSchemaValid ==
    \A i \in 1..Len(TraceLog) :
        \/ LineProblem(i) = ""
        \/ PrintT(<<"trace schema error", i, LineProblem(i)>>) /\ FALSE

\* Violated once the whole trace is matched: the acceptance signal.
TraceIncomplete == l # Len(TraceLog) + 1

\* Register 1 holds the furthest cursor seen so far (TraceCursorInit resets
\* it). Each new maximum prints one "trace cursor" line, so the last one names
\* the first line no behavior matched (or Len + 1 when the trace was accepted).

TraceProgress ==
    l > TLCGet(1) => /\ TLCSet(1, l)
                     /\ PrintT(<<"trace cursor", l>>)
==============================================================================
