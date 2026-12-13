# Import items from a file

Issue: https://github.com/example/shop/issues/7
End: {{end_date}}

## Tasks

- [x] **IM-1** Read the file.
- [x] **IM-2** Read the header line.
- [ ] **IM-3** Show the result to the user.

## Log

- 2026-11-03: Sent back: reader, IM-1, `backend/crates/shop-services/src/import.rs:14` decodes the file with
  `String::from_utf8_lossy`, so a broken name is stored with replacement characters. Use `std::str::from_utf8` and
  refuse the file.
- 2026-11-05: Sent back: header, IM-2, `backend/crates/shop-services/src/import.rs:31` decodes the header with
  `String::from_utf8_lossy`. Same reason as IM-1.
- 2026-11-06: Sent back: header, IM-2, the response header is named `X-Count`. The API calls it `Total-Count`.
