use std::process::Command;

use anyhow::{Context, Result};

#[derive(Debug)]
pub struct ToolOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs the pinned `helm`, `kustomize` and `kyverno` binaries.
pub trait Tools {
    /// # Errors
    ///
    /// Fails when the program cannot start.
    fn run(&self, program: &str, args: &[String]) -> Result<ToolOutput>;
}

/// Runs each tool from `PATH`; the product gate puts the pinned `.tools/bin` first.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessTools;

impl Tools for ProcessTools {
    fn run(&self, program: &str, args: &[String]) -> Result<ToolOutput> {
        let output = Command::new(program).args(args).output().with_context(|| {
            format!("running {program}; install it with scripts/install-deploy-tools.sh --only helm,kustomize,kyverno")
        })?;
        Ok(ToolOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// Runs a tool and returns its stdout, or fails with its stderr.
pub fn stdout_of(tools: &impl Tools, program: &str, args: &[String]) -> Result<String> {
    let output = tools.run(program, args)?;
    if !output.success {
        anyhow::bail!(
            "{program} {} failed:\n{}",
            args.first().map_or("", String::as_str),
            output.stderr.trim()
        );
    }
    Ok(output.stdout)
}
