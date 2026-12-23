#![cfg(test)]
//! Renewals against a provider that accepts a refresh token once and revokes the grant when it sees
//! an old one.

mod differential;
mod memory;
mod postgres;
mod support;
#[cfg(feature = "trace-validation")]
mod trace;
