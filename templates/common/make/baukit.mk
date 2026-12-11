# Baukit's make targets. Baukit owns this file and replaces it on upgrade, so product targets
# belong in the Makefile that includes it. Point BAUKIT at another binary to override it, for
# example `make architecture BAUKIT="cargo run --manifest-path ../baukit/cli/Cargo.toml --bin baukit --"`.
BAUKIT ?= baukit

.PHONY: architecture

architecture: ; $(BAUKIT) architecture
