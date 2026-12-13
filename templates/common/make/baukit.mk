# Baukit's make targets. Baukit owns this file and replaces it on upgrade, so product targets
# belong in the Makefile that includes it. Point BAUKIT at another binary to override it, for
# example `make architecture BAUKIT="cargo run --manifest-path ../baukit/cli/Cargo.toml --bin baukit --"`.
BAUKIT ?= baukit
{% if context.backend %}
# Runs cargo with the Rust version that mise.toml pins, also in a shell without mise.
CARGO := sh scripts/rust-builder.sh
{% endif %}
.PHONY: architecture{% if context.web %} ui-explore{% endif %}

architecture: ; $(BAUKIT) architecture
{% if context.web %}
# Clicks and types at random in the web app and checks the properties in web/e2e/explore/spec.ts.
UI_EXPLORE_TIME ?= 60s
ui-explore: ; node web/scripts/ui-explore.mjs --time-limit $(UI_EXPLORE_TIME)
{% endif %}