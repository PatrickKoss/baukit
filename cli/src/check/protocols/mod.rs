//! Every table and browser channel that several processes or tabs coordinate through is a protocol.
//! This check finds them and wants each in `models/protocols.toml` with a model and a test.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::Path,
};

use anyhow::Result;
use serde::Deserialize;

use self::{
    register::{REGISTER, Register},
    sql::Shape,
    typescript::{BROADCAST, WEB_LOCK},
    writers::{Function, TableWrite, Writers},
};
use super::{
    CheckConfig, CheckContext, Finding, Rule,
    exceptions::{Place, Problem, Section, Settings},
};
use crate::models::embedded_register;

mod limit;
mod register;
mod rust_source;
mod sql;
mod typescript;
mod writers;

const NAME: &str = "protocols";
const LEASE: &str = "proto-sql-lease";
const CLAIM: &str = "proto-sql-claim";
const MONOTONIC: &str = "proto-sql-monotonic";
const FOREIGN_LEASE: &str = "proto-sql-foreign-lease";
const REGISTER_RULE: &str = "proto-register";
/// A product has this file; baukit itself does not.
const PRODUCT_MANIFEST: &str = "baukit.toml";
/// The order in which a table with several shapes gets its one finding.
const TABLE_RULES: [(&str, Shape, &str); 3] = [
    (LEASE, Shape::Lease, "sets a lease column"),
    (
        CLAIM,
        Shape::Claim,
        "claims rows with `SKIP LOCKED` and moves their due time or attempt count",
    ),
    (
        MONOTONIC,
        Shape::Monotonic,
        "keeps a row only when its revision is higher",
    ),
];

/// The own keys of `[protocols]`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ProtocolsSection {
    /// Lease columns with names the check does not know.
    #[serde(default)]
    pub lease_columns: Vec<String>,
    /// How many entries of `models/protocols.toml` may have no model.
    #[serde(default)]
    pub max_without_model: usize,
    /// Why `max_without_model` is above 0.
    pub max_without_model_reason: Option<String>,
}

impl Section for ProtocolsSection {
    const CHECK: &'static str = NAME;
    const RULES: &'static [&'static str] = &[
        LEASE,
        CLAIM,
        MONOTONIC,
        FOREIGN_LEASE,
        WEB_LOCK,
        BROADCAST,
        REGISTER_RULE,
    ];
    const KEYS: &'static [&'static str] = &[
        "lease-columns",
        "max-without-model",
        "max-without-model-reason",
    ];
    type Target = ProtocolTarget;
}

/// What a waiver names: `table = "exports"`, `function = "path#name"`, or for `proto-register`
/// `protocol = "name"`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProtocolTarget {
    Table(String),
    Function(String),
    Protocol(String),
}

impl fmt::Display for ProtocolTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Table(name) => write!(formatter, "table `{name}`"),
            Self::Function(name) => write!(formatter, "function `{name}`"),
            Self::Protocol(name) => write!(formatter, "protocol `{name}`"),
        }
    }
}

type ProtocolProblem = Problem<ProtocolTarget>;

pub struct Protocols;

impl Rule for Protocols {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let settings = &context.config.protocols;
        if ProtocolsSection::RULES
            .iter()
            .all(|rule| !settings.runs(rule))
        {
            let mut findings = settings.findings(Vec::new());
            findings.extend(limit::raise(&settings.own));
            return Ok(findings);
        }
        let register = Register::load(context.root)?;
        let writers = writers::find(context.root, &settings.own.lease_columns)?;
        let mut problems = table_problems(settings, &register, &writers, &foreign(context.root)?);
        if settings.runs(WEB_LOCK) || settings.runs(BROADCAST) {
            problems.extend(browser_problems(context.root, &register)?);
        }
        if settings.runs(REGISTER_RULE) {
            problems.extend(register_problems(context.root, &register, &writers)?);
        }
        let mut findings = settings.findings(problems);
        findings.extend(limit::raise(&settings.own));
        findings.extend(limit::compare(settings, &register));
        if context.options.verbose {
            findings.extend(registered_notes(&register, &writers));
        }
        Ok(findings)
    }

    fn exceptions(&self, config: &CheckConfig, unused_waivers: usize) -> Option<String> {
        config.protocols.summary(unused_waivers)
    }
}

/// The protocols of baukit's own crates, whose tables a product must not write by itself.
fn foreign(root: &Path) -> Result<Register> {
    if !root.join(PRODUCT_MANIFEST).is_file() {
        return Ok(Register::default());
    }
    Register::parse(embedded_register())
}

fn table_problems(
    settings: &Settings<ProtocolsSection>,
    register: &Register,
    writers: &Writers,
    foreign: &Register,
) -> Vec<ProtocolProblem> {
    let mut problems = Vec::new();
    for (table, writes) in writers {
        if foreign.has_table(table) {
            problems.extend(foreign_problems(table, writes, register));
            continue;
        }
        if register.has_table(table) {
            continue;
        }
        let found = TABLE_RULES.iter().find(|(rule, shape, _)| {
            settings.runs(rule) && writes.iter().any(|write| write.shapes.contains(shape))
        });
        if let Some((rule, shape, what)) = found {
            problems.extend(table_problem(rule, *shape, what, table, writes));
        }
    }
    problems
}

fn table_problem(
    rule: &'static str,
    shape: Shape,
    what: &str,
    table: &str,
    writes: &[TableWrite],
) -> Option<ProtocolProblem> {
    let mut hits = writes.iter().filter(|write| write.shapes.contains(&shape));
    let first = hits.next()?;
    let shared_model = match shape {
        Shape::Lease | Shape::Claim => {
            ". For a lease, `model = \"baukit:Lease\"` and `baukit_test::protocol::lease_conformance` are ready to use"
        }
        Shape::Monotonic => "",
    };
    let message = format!(
        "{} {what}; these functions write the table: {}. Processes coordinate through it, so add it to {REGISTER} with a `model` and a `test`{shared_model}",
        first.function,
        functions(writes).join(", ")
    );
    let problem = Problem::new(
        rule,
        ProtocolTarget::Table(table.to_owned()),
        place(first),
        message,
    );
    Some(hits.fold(problem, |problem, write| problem.also_at(place(write))))
}

fn foreign_problems<'a>(
    table: &'a str,
    writes: &'a [TableWrite],
    register: &'a Register,
) -> impl Iterator<Item = ProtocolProblem> + 'a {
    let mut by_function: BTreeMap<&Function, Vec<&TableWrite>> = BTreeMap::new();
    for write in writes {
        if write.shapes.contains(&Shape::Lease) && !register.has_function(&write.function) {
            by_function.entry(&write.function).or_default().push(write);
        }
    }
    by_function.into_iter().filter_map(move |(function, writes)| {
        let (first, rest) = writes.split_first()?;
        let problem = Problem::new(
            FOREIGN_LEASE,
            ProtocolTarget::Function(function.to_string()),
            place(first),
            format!(
                "sets a lease column of `{table}`, a table of a baukit crate whose model does not know this step; call the crate's store instead, or add the function to {REGISTER} with a `model` and a `test`"
            ),
        );
        Some(
            rest.iter()
                .fold(problem, |problem, write| problem.also_at(place(write))),
        )
    })
}

fn browser_problems(root: &Path, register: &Register) -> Result<Vec<ProtocolProblem>> {
    let mut seen = BTreeSet::new();
    Ok(typescript::find(root)?
        .into_iter()
        .filter(|found| !register.has_function(&found.function))
        .filter(|found| seen.insert((found.rule, found.function.clone())))
        .map(|found| {
            let what = if found.rule == WEB_LOCK {
                "takes a web lock"
            } else {
                "opens a channel between tabs"
            };
            Problem::new(
                found.rule,
                ProtocolTarget::Function(found.function.to_string()),
                Place::line(&found.function.path, found.line),
                format!(
                    "{what}, so tabs coordinate through it; add the function to {REGISTER} under `functions`, with a `model` and a `test`"
                ),
            )
        })
        .collect())
}

fn register_problems(
    root: &Path,
    register: &Register,
    writers: &Writers,
) -> Result<Vec<ProtocolProblem>> {
    Ok(register
        .problems(root, writers)?
        .into_iter()
        .map(|(name, message)| {
            Problem::new(
                REGISTER_RULE,
                ProtocolTarget::Protocol(name),
                Place::file(REGISTER),
                message,
            )
        })
        .collect())
}

/// One note per registered table with every function that writes it.
fn registered_notes(register: &Register, writers: &Writers) -> Vec<Finding> {
    register
        .protocols
        .iter()
        .map(|protocol| {
            let mut writing = protocol
                .table
                .as_ref()
                .and_then(|table| writers.get(table))
                .map(|writes| functions(writes))
                .unwrap_or_default();
            writing.extend(protocol.functions.iter().cloned());
            Finding::note(
                NAME,
                REGISTER,
                format!("protocol `{}`: {}", protocol.name, writing.join(", ")),
            )
        })
        .collect()
}

fn functions(writes: &[TableWrite]) -> Vec<String> {
    writes
        .iter()
        .map(|write| &write.function)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(ToString::to_string)
        .collect()
}

fn place(write: &TableWrite) -> Place {
    Place::line(&write.path, write.line)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
