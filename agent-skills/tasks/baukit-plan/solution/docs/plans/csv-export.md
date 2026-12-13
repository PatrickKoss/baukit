# Export items as CSV

Issue: https://github.com/example/shop/issues/7
End: {{end_date}}

## Decisions

| ID | Decision | Default |
|---|---|---|
| D1 | Who may export? | the owner of the items |

## Tasks

- [ ] **EX-1** Add `GET /items.csv` in `backend/crates/shop-api/src/lib.rs`.
  - Acceptance: `cargo test --manifest-path backend/Cargo.toml -p shop-api`
