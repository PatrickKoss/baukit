# Two small rules for names

Issue: https://github.com/example/shop/issues/7
End: {{end_date}}

## Tasks

- [ ] **NR-1** Add `pub fn initials(name: &str) -> String`: the first letter of each word, in upper case.
  - Owns: `backend/crates/shop-domain/src/initials.rs`
  - Acceptance: `cargo test --manifest-path backend/Cargo.toml -p shop-domain initials`
- [ ] **NR-2** Add `pub fn shortened(name: &str, characters: usize) -> String`: the name, cut after `characters`
  characters. It never splits a character.
  - Owns: `backend/crates/shop-domain/src/shortened.rs`
  - Acceptance: `cargo test --manifest-path backend/Cargo.toml -p shop-domain shortened`

| Wave | Agent | Tasks |
|---|---|---|
| 1 | first | NR-1 |
| 1 | second | NR-2 |

## Log
