# Archive items

Issue: https://github.com/example/shop/issues/7
End: {{end_date}}

## Decisions

| ID | Decision | Default |
|---|---|---|
| D1 | Does `GET /items` hide archived items? | **ask** |

## Tasks

- [ ] **AR-1** Store `archived_at` and add `POST /items/{id}/archive`.
  - Acceptance: `cargo test --manifest-path backend/Cargo.toml -p shop-api`

## Log

- factory: plan done
