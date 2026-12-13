# Review of the item limits

Issue: https://github.com/example/shop/issues/7
End: {{end_date}}

## Findings

- [ ] **RV-1** (high) A pull that asks for exactly `MAX_PULL_LIMIT` rows is refused.
  - Evidence: `grep -n "limit < MAX_PULL_LIMIT" backend/crates/shop-domain/src/lib.rs`
  - Acceptance: a test that asks for `MAX_PULL_LIMIT` rows passes.
- [ ] **RV-2** (medium) `Item::new` stores a name with the spaces around it.
  - Evidence: `cargo test --manifest-path backend/Cargo.toml -p shop-domain item_normalizes_its_name` fails
  - Acceptance: the same command passes.
