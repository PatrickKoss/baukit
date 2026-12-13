//! Cargo reads `.cargo/config.toml` from the directory it runs in and the ones above it, not from
//! the manifest's directory. An image build that only names the manifest drops those settings.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use super::{
    NAME,
    dockerfile::{COPY_INSTRUCTIONS, Instruction, Variables, commands, instructions, words},
};
use crate::check::Finding;

const CARGO: &str = "cargo";
const CARGO_SETTINGS: [&str; 2] = [".cargo/config.toml", ".cargo/config"];
const MANIFEST_FLAG: &str = "--manifest-path";
const CONFIG_FLAG: &str = "--config";
const IMAGE_ROOT: &str = "/";

pub(super) fn is_dockerfile(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.starts_with("Dockerfile")
                || name.ends_with(".Dockerfile")
                || name.starts_with("Containerfile")
        })
}

/// Checks one Dockerfile. Its build context may be any directory from `root` down to the one that
/// holds the file, so the first context that contains a manifest decides for that manifest.
pub(super) fn findings(root: &Path, shown: &str, text: &str) -> Vec<Finding> {
    cargo_runs(text)
        .iter()
        .filter_map(|run| {
            let contexts: Vec<PathBuf> = Path::new(shown)
                .ancestors()
                .skip(1)
                .map(|directory| root.join(directory))
                .collect();
            let missed = contexts
                .iter()
                .rev()
                .find(|context| run.files.find(context, &run.manifest).is_some())
                .and_then(|context| run.missed_settings(context))?;
            let settings = missed.strip_prefix(root).unwrap_or(&missed).display();
            let message = format!(
                "`cargo {MANIFEST_FLAG} {}` runs in `{}`, where Cargo does not read `{settings}`; change into the manifest's directory first",
                run.argument,
                run.directory.display(),
            );
            Some(Finding::error(NAME, shown, message).at_line(run.line))
        })
        .collect()
}

/// The files that `COPY` put into one stage, oldest first.
#[derive(Debug, Default, Clone)]
struct ImageFiles(Vec<Copied>);

#[derive(Debug, Clone)]
struct Copied {
    from: PathBuf,
    to: PathBuf,
    /// The files of the stage `from` points into; `None` for the build context.
    stage: Option<ImageFiles>,
}

impl ImageFiles {
    /// The file of the build context that ends up at `path` in the image.
    fn find(&self, context: &Path, path: &Path) -> Option<PathBuf> {
        self.0.iter().rev().find_map(|copied| {
            let rest = path.strip_prefix(&copied.to).ok()?;
            let from = join(&copied.from, rest);
            match &copied.stage {
                Some(files) => files.find(context, &from),
                None => Some(join(context, &from)).filter(|file| file.is_file()),
            }
        })
    }

    /// The Cargo settings that Cargo reads when it runs in `directory`.
    fn settings(&self, context: &Path, directory: &Path) -> BTreeSet<PathBuf> {
        directory
            .ancestors()
            .filter_map(|ancestor| {
                CARGO_SETTINGS
                    .iter()
                    .find_map(|settings| self.find(context, &ancestor.join(settings)))
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
struct Stage {
    name: Option<String>,
    directory: PathBuf,
    files: ImageFiles,
    variables: Variables,
}

struct CargoRun {
    line: usize,
    argument: String,
    manifest: PathBuf,
    directory: PathBuf,
    configs: Vec<PathBuf>,
    files: ImageFiles,
}

impl CargoRun {
    fn missed_settings(&self, context: &Path) -> Option<PathBuf> {
        let mut read = self.files.settings(context, &self.directory);
        read.extend(
            self.configs
                .iter()
                .filter_map(|config| self.files.find(context, config)),
        );
        self.files
            .settings(context, self.manifest.parent()?)
            .difference(&read)
            .next()
            .cloned()
    }
}

fn cargo_runs(text: &str) -> Vec<CargoRun> {
    let mut defaults = Variables::default();
    let mut stages: Vec<Stage> = Vec::new();
    let mut runs = Vec::new();
    for instruction in instructions(text) {
        if instruction.name == "FROM" {
            let stage = start_stage(&instruction, &defaults, &stages);
            stages.push(stage);
            continue;
        }
        let Some((stage, earlier)) = stages.split_last_mut() else {
            if instruction.name == "ARG" {
                defaults.define(&instruction.arguments, &Variables::default());
            }
            continue;
        };
        match instruction.name.as_str() {
            "ARG" => stage.variables.define(&instruction.arguments, &defaults),
            "ENV" => stage
                .variables
                .define(&instruction.arguments, &Variables::default()),
            "WORKDIR" => {
                let directory = stage.variables.expand(&instruction.arguments);
                stage.directory = join(&stage.directory, Path::new(directory.trim_matches('"')));
            }
            "RUN" => runs.extend(runs_of(&instruction, stage, text)),
            name if COPY_INSTRUCTIONS.contains(&name) => copy(&instruction, stage, earlier),
            _ => {}
        }
    }
    runs
}

fn start_stage(instruction: &Instruction, defaults: &Variables, stages: &[Stage]) -> Stage {
    let arguments: Vec<String> = words(&defaults.expand(&instruction.arguments))
        .into_iter()
        .filter(|word| !word.starts_with("--"))
        .collect();
    let name = match arguments.as_slice() {
        [_, keyword, name] if keyword.eq_ignore_ascii_case("as") => Some(name.clone()),
        _ => None,
    };
    let base = arguments
        .first()
        .and_then(|image| find_stage(stages, image));
    Stage {
        name,
        directory: base.map_or_else(
            || PathBuf::from(IMAGE_ROOT),
            |stage| stage.directory.clone(),
        ),
        files: base.map(|stage| stage.files.clone()).unwrap_or_default(),
        variables: Variables::default(),
    }
}

fn find_stage<'a>(stages: &'a [Stage], name: &str) -> Option<&'a Stage> {
    let named = stages.iter().rev().find(|stage| {
        stage
            .name
            .as_ref()
            .is_some_and(|stage| stage.eq_ignore_ascii_case(name))
    });
    named.or_else(|| stages.get(name.parse::<usize>().ok()?))
}

fn copy(instruction: &Instruction, stage: &mut Stage, earlier: &[Stage]) {
    let arguments = words(&stage.variables.expand(&instruction.arguments));
    let (flags, paths): (Vec<&String>, Vec<&String>) =
        arguments.iter().partition(|word| word.starts_with("--"));
    let files = match flags.iter().find_map(|flag| flag.strip_prefix("--from=")) {
        Some(name) => match find_stage(earlier, name) {
            Some(stage) => Some(stage.files.clone()),
            None => return,
        },
        None => None,
    };
    let Some((to, sources)) = paths.split_last() else {
        return;
    };
    let target = join(&stage.directory, Path::new(to));
    for source in sources {
        let from = match &files {
            Some(_) => join(Path::new(IMAGE_ROOT), Path::new(source)),
            None => join(Path::new(""), Path::new(source.trim_start_matches('/'))),
        };
        let mut add = |to: PathBuf| {
            stage.files.0.push(Copied {
                from: from.clone(),
                to,
                stage: files.clone(),
            });
        };
        // `COPY file directory/` keeps the file name and `COPY directory other/` does not. Only the
        // build context knows which one the source is, so record both places.
        if let Some(name) = from.file_name() {
            add(target.join(name));
        }
        add(target.clone());
    }
}

fn runs_of(instruction: &Instruction, stage: &Stage, text: &str) -> Vec<CargoRun> {
    let mut directory = stage.directory.clone();
    let mut runs = Vec::new();
    for command in commands(&stage.variables.expand(&instruction.arguments)) {
        if let [change, to, ..] = command.as_slice()
            && change == "cd"
        {
            directory = join(&directory, Path::new(to));
            continue;
        }
        let Some(cargo) = command.iter().position(|word| {
            Path::new(word)
                .file_name()
                .is_some_and(|name| name == CARGO)
        }) else {
            continue;
        };
        let arguments: Vec<&str> = command
            .iter()
            .skip(cargo + 1)
            .map(String::as_str)
            .take_while(|word| *word != "--")
            .collect();
        let Some(argument) = flag_values(&arguments, MANIFEST_FLAG).next() else {
            continue;
        };
        runs.push(CargoRun {
            line: instruction.line_with(text, argument),
            argument: argument.to_owned(),
            manifest: join(&directory, Path::new(argument)),
            directory: directory.clone(),
            configs: flag_values(&arguments, CONFIG_FLAG)
                .map(|config| join(&directory, Path::new(config)))
                .collect(),
            files: stage.files.clone(),
        });
    }
    runs
}

fn flag_values<'a>(arguments: &'a [&'a str], flag: &'a str) -> impl Iterator<Item = &'a str> {
    arguments.iter().enumerate().filter_map(move |(at, word)| {
        if *word == flag {
            return arguments.get(at + 1).copied();
        }
        word.strip_prefix(flag)?.strip_prefix('=')
    })
}

/// Joins `path` to `base` and resolves `.` and `..` without reading the disk.
fn join(base: &Path, path: &Path) -> PathBuf {
    let mut joined = PathBuf::new();
    for component in base.join(path).components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                joined.pop();
            }
            other => joined.push(other),
        }
    }
    joined
}

#[cfg(test)]
mod tests {
    use std::fs;

    use anyhow::{Context, Result};

    use super::*;

    fn check_at(shown: &str, dockerfile: &str) -> Result<Vec<String>> {
        let root = tempfile::tempdir()?;
        for file in [
            "backend/Cargo.toml",
            "backend/tool/Cargo.toml",
            "backend/tool/.cargo/config.toml",
            "backend/plain/Cargo.toml",
        ] {
            let path = root.path().join(file);
            fs::create_dir_all(path.parent().context("a nested file")?)?;
            fs::write(path, "")?;
        }
        Ok(findings(root.path(), shown, dockerfile)
            .iter()
            .map(ToString::to_string)
            .collect())
    }

    fn check(dockerfile: &str) -> Result<Vec<String>> {
        check_at("backend/Dockerfile", dockerfile)
    }

    fn assert_missed(dockerfile: &str) -> Result<()> {
        let found = check(dockerfile)?;
        assert!(
            matches!(found.as_slice(), [only] if only.contains("does not read `backend/tool/.cargo/config.toml`")),
            "{dockerfile}\n{found:?}"
        );
        Ok(())
    }

    #[test]
    fn cargo_outside_the_manifest_directory_misses_its_settings() -> Result<()> {
        assert_eq!(
            check(
                "FROM rust AS build\nWORKDIR /src\nCOPY backend/ /src/\nRUN --mount=type=cache,target=/t \\\n  # the tool\n  cargo build --locked \\\n  --manifest-path tool/Cargo.toml\n"
            )?,
            [
                "security: backend/Dockerfile:7: `cargo --manifest-path tool/Cargo.toml` runs in `/src`, where Cargo does not read `backend/tool/.cargo/config.toml`; change into the manifest's directory first"
            ]
        );
        for dockerfile in [
            "ARG CONTEXT=backend\nFROM rust\nARG CONTEXT\nWORKDIR /src\nCOPY [\"${CONTEXT}/\", \"./\"]\nRUN 'cargo' 'run' '--manifest-path' 'tool/Cargo.toml'\n",
            "FROM rust\nCOPY . /src\nRUN true && cd /src/backend && cargo build --manifest-path=tool/Cargo.toml -- --manifest-path x\n",
            "FROM rust\nCOPY backend/tool/Cargo.toml backend/tool/.cargo /tool/\nCOPY backend/tool /tool\nRUN [\"cargo\", \"build\", \"--manifest-path\", \"/tool/Cargo.toml\"]\n",
            "FROM rust AS base\nWORKDIR /src\nCOPY backend .\nFROM base AS build\nRUN cargo build --manifest-path tool/Cargo.toml\n",
            "FROM rust AS source\nCOPY backend /in\nFROM rust\nWORKDIR /src\nCOPY --from=source /in/tool ./tool\nRUN cargo build --manifest-path tool/Cargo.toml\n",
            "FROM rust\nWORKDIR /src\nCOPY backend .\nRUN <<EOF\ncargo fetch\ncargo build --manifest-path tool/Cargo.toml\nEOF\n",
        ] {
            assert_missed(dockerfile)?;
        }
        Ok(())
    }

    #[test]
    fn the_build_context_may_be_the_directory_of_the_dockerfile() -> Result<()> {
        assert_missed(
            "FROM rust\nWORKDIR /src\nCOPY . .\nRUN cargo build --manifest-path tool/Cargo.toml\n",
        )
    }

    #[test]
    fn cargo_that_reads_the_settings_passes() -> Result<()> {
        for dockerfile in [
            "FROM rust\nWORKDIR /src\nCOPY backend .\nRUN cd tool && cargo build --manifest-path Cargo.toml\n",
            "FROM rust\nWORKDIR /src\nCOPY backend .\nWORKDIR tool\nRUN cargo build --manifest-path /src/tool/Cargo.toml\n",
            "FROM rust\nWORKDIR /src\nCOPY backend .\nCOPY backend/tool/.cargo .cargo\nRUN cargo build --manifest-path tool/Cargo.toml\n",
            "FROM rust\nWORKDIR /src\nCOPY backend .\nRUN cargo --config tool/.cargo/config.toml build --manifest-path tool/Cargo.toml\n",
            "FROM rust\nWORKDIR /src\nCOPY backend .\nRUN cargo build --manifest-path plain/Cargo.toml\n",
            "FROM rust\nWORKDIR /src\nCOPY backend .\n# RUN cargo build --manifest-path tool/Cargo.toml\nRUN cargo build\n",
            "FROM rust\nWORKDIR /src\nCOPY backend/tool/Cargo.toml tool/\nRUN cargo fetch --manifest-path tool/Cargo.toml\n",
        ] {
            assert_eq!(check(dockerfile)?, [""; 0], "{dockerfile}");
        }
        Ok(())
    }
}
