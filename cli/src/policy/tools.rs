use std::{
    io::Read,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::Duration,
};

use anyhow::{Context, Result};

/// What `scripts/install-deploy-tools.sh` installs for the CLI.
const DEPLOY_TOOLS: [&str; 3] = ["helm", "kustomize", "kyverno"];

#[derive(Debug)]
pub struct ToolOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs the pinned `helm`, `kustomize` and `kyverno` binaries, and `docker` of the host.
pub trait Tools {
    /// # Errors
    ///
    /// Fails when the program cannot start.
    fn run(&self, program: &str, args: &[String]) -> Result<ToolOutput>;
}

/// Runs a program that may wait on a host that never answers.
pub trait TimeLimitedTools {
    /// Returns `None` when the program was stopped because it ran longer than `limit`.
    ///
    /// # Errors
    ///
    /// Fails when the program cannot start.
    fn run_within(
        &self,
        program: &str,
        args: &[String],
        limit: Duration,
    ) -> Result<Option<ToolOutput>>;
}

/// Runs each tool from `PATH`; the product gate puts the pinned `.tools/bin` first.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessTools;

impl Tools for ProcessTools {
    fn run(&self, program: &str, args: &[String]) -> Result<ToolOutput> {
        let output = Command::new(program).args(args).output().with_context(|| {
            if DEPLOY_TOOLS.contains(&program) {
                format!(
                    "running {program}; install it with scripts/install-deploy-tools.sh --only {}",
                    DEPLOY_TOOLS.join(",")
                )
            } else {
                format!("running {program}")
            }
        })?;
        Ok(ToolOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

impl TimeLimitedTools for ProcessTools {
    fn run_within(
        &self,
        program: &str,
        args: &[String],
        limit: Duration,
    ) -> Result<Option<ToolOutput>> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("running {program}"))?;
        let output = read_in_background(child.stdout.take(), child.stderr.take());
        let (stdout, stderr) = match output.recv_timeout(limit) {
            Ok(streams) => streams?,
            Err(RecvTimeoutError::Timeout) => {
                child.kill()?;
                child.wait()?;
                return Ok(None);
            }
            Err(error) => return Err(error).with_context(|| format!("reading from {program}")),
        };
        Ok(Some(ToolOutput {
            success: child.wait()?.success(),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        }))
    }
}

type Streams = std::io::Result<(Vec<u8>, Vec<u8>)>;

/// Sends what the program wrote once it has closed both streams, which it does at its end.
fn read_in_background(
    stdout: Option<impl Read + Send + 'static>,
    stderr: Option<impl Read + Send + 'static>,
) -> Receiver<Streams> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let errors = thread::spawn(move || read_all(stderr));
        let output = read_all(stdout);
        let streams = errors
            .join()
            .unwrap_or_else(|_| Err(std::io::Error::other("the reader of stderr panicked")))
            .and_then(|errors| Ok((output?, errors)));
        sender.send(streams)
    });
    receiver
}

fn read_all(stream: Option<impl Read>) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(mut stream) = stream {
        stream.read_to_end(&mut bytes)?;
    }
    Ok(bytes)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str, limit: Duration) -> Result<Option<ToolOutput>> {
        ProcessTools.run_within("sh", &["-c".to_owned(), script.to_owned()], limit)
    }

    #[test]
    fn a_program_that_ends_in_time_returns_its_output() -> Result<()> {
        let output = shell("echo out; echo err >&2; exit 3", Duration::from_secs(60))?
            .context("the shell ended in time")?;
        assert!(!output.success);
        assert_eq!(
            (output.stdout.as_str(), output.stderr.as_str()),
            ("out\n", "err\n")
        );
        Ok(())
    }

    #[test]
    fn a_program_that_never_ends_is_stopped_at_the_limit() -> Result<()> {
        let output = shell("exec sleep 300", Duration::from_millis(200))?;
        assert!(output.is_none());
        Ok(())
    }
}
