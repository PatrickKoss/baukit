------------------------------- MODULE Counter -------------------------------
(* Smoke model for models/trace-check.sh. Inc is logged, Reset is not. *)
EXTENDS Naturals

CONSTANT Max

VARIABLE x

Init == x = 0

Inc == x < Max /\ x' = x + 1

Reset == x' = 0

Next == Inc \/ Reset
==============================================================================
