//! The maintenance `CronJob` of the chart runs a program of the API image, so the image has to hold it.

use std::{fs, path::Path};

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_yaml_ng::Value as Yaml;

use crate::{
    check::{
        Finding, relative,
        security::dockerfile::{COPY_INSTRUCTIONS, Instruction, instructions, words},
        walk,
    },
    dockerfile,
    manifest::read_manifest,
};

use super::NAME;

const DEPLOY: &str = "deploy";
/// `maintenance.command` in the values of the baukit-app chart.
const DEFAULT_PROGRAM: &str = "/app/purge";
const API_STAGE: &str = "api";
const MANIFEST_NAME: &str = "baukit.toml";

pub(super) fn findings(root: &Path) -> Result<Vec<Finding>> {
    let runs = maintenance_runs(root)?;
    if runs.is_empty() || !root.join(MANIFEST_NAME).is_file() {
        return Ok(Vec::new());
    }
    let manifest = read_manifest(root)?;
    if !manifest.capabilities.components.backend() {
        return Ok(Vec::new());
    }
    let path = dockerfile::output_path(root, &manifest)?;
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    let instructions = instructions(&text);
    let image = api_stage(&instructions);
    let shown = relative(root, &path);
    Ok(runs
        .into_iter()
        .filter(|run| run.program.starts_with('/') && !ships(&image, &run.program))
        .map(|run| {
            let program = run.program;
            let name = program.rsplit('/').next().unwrap_or(&program);
            Finding::error(
                NAME,
                run.file,
                format!(
                    "sets `maintenance.enabled`, and the `{API_STAGE}` image of {shown} has no `{program}`, so every run fails; add `{{ stage = \"{API_STAGE}\", binary = \"{name}\" }}` to `runtime_binaries` under [backend.image] in {MANIFEST_NAME} and run `baukit generate dockerfile`, or turn it off when the worker runs the purges"
                ),
            )
        })
        .collect())
}

struct Run {
    file: String,
    program: String,
}

/// The programs that enabled maintenance runs start, from chart values and from `HelmRelease` values.
fn maintenance_runs(root: &Path) -> Result<Vec<Run>> {
    let mut enabled = Vec::new();
    let mut configured = None;
    let files = walk::files_under(root, &root.join(DEPLOY), |path| {
        matches!(
            path.extension().and_then(|extension| extension.to_str()),
            Some("yaml" | "yml")
        )
    })?;
    for path in files {
        let Some(text) = walk::read_text(&path)? else {
            continue;
        };
        for document in serde_yaml_ng::Deserializer::from_str(&text) {
            let Ok(document) = Yaml::deserialize(document) else {
                break;
            };
            let values = document
                .get("spec")
                .and_then(|spec| spec.get("values"))
                .unwrap_or(&document);
            let Some(maintenance) = values.get("maintenance") else {
                continue;
            };
            let program = maintenance
                .get("command")
                .and_then(|command| command.get(0))
                .and_then(Yaml::as_str)
                .map(str::to_owned);
            if maintenance.get("enabled").and_then(Yaml::as_bool) == Some(true) {
                enabled.push((relative(root, &path), program.clone()));
            }
            configured = configured.or(program);
        }
    }
    let default = configured.unwrap_or_else(|| DEFAULT_PROGRAM.to_owned());
    Ok(enabled
        .into_iter()
        .map(|(file, program)| Run {
            file,
            program: program.unwrap_or_else(|| default.clone()),
        })
        .collect())
}

/// The instructions of the `api` stage and of the stages it builds on, or of the last stage when a
/// Dockerfile names none.
fn api_stage(instructions: &[Instruction]) -> Vec<&Instruction> {
    let mut stages: Vec<(Option<String>, Vec<&Instruction>)> = Vec::new();
    for instruction in instructions {
        if instruction.name != "FROM" {
            if let Some((_, stage)) = stages.last_mut() {
                stage.push(instruction);
            }
            continue;
        }
        let arguments = words(&instruction.arguments);
        let mut arguments = arguments.iter().filter(|word| !word.starts_with("--"));
        let base = arguments.next();
        let inherited = stages
            .iter()
            .find(|(name, _)| name.is_some() && name.as_ref() == base)
            .map(|(_, stage)| stage.clone())
            .unwrap_or_default();
        stages.push((arguments.nth(1).cloned(), inherited));
    }
    let api = stages
        .iter()
        .position(|(name, _)| name.as_deref() == Some(API_STAGE));
    match api {
        Some(index) => stages.swap_remove(index).1,
        None => stages.pop().map(|(_, stage)| stage).unwrap_or_default(),
    }
}

fn ships(image: &[&Instruction], program: &str) -> bool {
    image.iter().any(|instruction| {
        if instruction.name == "RUN" {
            return instruction.arguments.contains(program);
        }
        COPY_INSTRUCTIONS.contains(&instruction.name.as_str())
            && copies(&instruction.arguments, program)
    })
}

/// Whether `COPY` puts a file at `program`. A source that may be a directory or a pattern counts,
/// because only the build context knows what it holds.
fn copies(arguments: &str, program: &str) -> bool {
    let words = words(arguments);
    let paths: Vec<&String> = words
        .iter()
        .filter(|word| !word.starts_with("--"))
        .collect();
    let Some((target, sources)) = paths.split_last() else {
        return false;
    };
    let into_directory = target.ends_with('/');
    let target = target.trim_end_matches('/');
    let Some(rest) = program.strip_prefix(target) else {
        return false;
    };
    let Some(inside) = rest.strip_prefix('/') else {
        return rest.is_empty() && !into_directory;
    };
    sources.iter().any(|source| {
        let name = source.rsplit('/').next().unwrap_or(source);
        !into_directory || name.is_empty() || name == inside || name.contains(['*', '?', '['])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api_ships(dockerfile: &str, program: &str) -> bool {
        ships(&api_stage(&instructions(dockerfile)), program)
    }

    #[test]
    fn the_program_has_to_be_in_the_api_stage() {
        let purge = "COPY --from=builder /out/purge /app/purge\n";
        let api = "COPY --from=builder /out/api /app/api\n";
        for (dockerfile, ships) in [
            (
                format!("FROM r AS api\n{api}{purge}FROM r AS migrate\n"),
                true,
            ),
            (
                format!("FROM r AS api\n{api}FROM r AS purge\n{purge}"),
                false,
            ),
            (
                format!("FROM r AS base\n{purge}FROM base AS api\n{api}"),
                true,
            ),
            (format!("FROM r AS builder\nFROM r\n{purge}"), true),
            (
                "FROM r AS api\nCOPY out/api out/purge /app/\n".to_owned(),
                true,
            ),
            (
                "FROM r AS api\nCOPY out/api Cargo.toml /app/\n".to_owned(),
                false,
            ),
            (
                "FROM r AS api\nCOPY --from=b /out/ /app/\n".to_owned(),
                true,
            ),
            ("FROM r AS api\nCOPY --from=b /out /app\n".to_owned(), true),
            (
                "FROM r AS api\nRUN install /out/purge /app/purge\n".to_owned(),
                true,
            ),
        ] {
            assert_eq!(api_ships(&dockerfile, "/app/purge"), ships, "{dockerfile}");
        }
    }
}
