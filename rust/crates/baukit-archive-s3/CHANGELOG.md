# Changelog

All notable changes to `baukit-archive-s3` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

### Added

- First release. `S3ArchiveStore` implements `ArchiveStore` for S3-compatible object stores and sends every request through `baukit-egress` (`ARCHIVE_DESTINATION`).
- `S3ArchiveConfig` and `S3Credentials` configure the store, and `S3Fault` injects faults in tests.
- `RequestTimeTooSkewed` and an error inside a 2xx answer are treated as retryable failures instead of a refused key or a stored object.
