#!/bin/sh
# Sourced by the scripts that remove containers, clusters or compose projects when they end.

# Runs a command in a session of its own, out of reach of a signal to the caller's process group,
# such as the next Ctrl-C at the terminal. A cleanup needs that for docker, k3d, helm and kubectl:
# Go programs install a SIGTERM handler even when their parent ignores the signal, see
# https://pkg.go.dev/os/signal#hdr-Default_behavior_of_signals_in_Go_programs
in_own_session() {
  python3 -c 'import os, sys; os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])' "$@"
}
