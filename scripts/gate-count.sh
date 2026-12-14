#!/bin/sh
# Sourced by the test scripts. gate_count FILE COMMAND... writes a count for the gate into FILE
# with gate_counts.py, or does nothing when FILE is empty, as outside a gate step.
gate_count() {
  [ -n "$1" ] || return 0
  gate_count_file=$1
  shift
  PYTHONPATH=templates/common/scripts BAUKIT_GATE_COUNTS=$gate_count_file \
    python3 templates/common/__strict__/scripts/gate_counts.py "$@"
}
