# ADR 0001: Enforce hexagonal backend boundaries with Cargo crates

## Status

Accepted

## Context

Framework code in the domain makes rules hard to test and ties them to one transport and one
database. A module boundary inside one crate does not stop an import.

## Decision

The backend separates domain, ports, services, HTTP, PostgreSQL, and process composition into
workspace crates. Domain code has no framework dependency, services depend on ports, adapters
implement ports, and the binary crate alone chooses concrete adapters and owns process lifecycle.

## Enforced by

- The Cargo dependency graph. `backend/crates/{{ context.app_name }}-domain/Cargo.toml` lists no
  framework crate, so an import of axum, sqlx or tokio in the domain does not compile.
- `baukit check operability` fails when the domain crate depends on `tracing`
  (`ob-domain-tracing`).

## Consequences

Domain and service tests run without a database or a server. Adding an adapter means adding a
crate and wiring it in the binary crate.

## History

The template generated this decision with the product.
