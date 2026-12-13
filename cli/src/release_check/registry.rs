use std::{collections::BTreeSet, time::Duration};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::{
    dockerfile::VERSION_LABEL,
    policy::{TimeLimitedTools, ToolOutput},
};

/// How buildx ends the error for a digest or repository the registry answered that it lacks.
const MISSING_SUFFIX: &str = ": not found";
/// buildx retries for minutes when the packets to a registry are dropped.
pub(super) const ANSWER_LIMIT: Duration = Duration::from_secs(60);

/// What a registry says about one image reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// The image exists. Holds the baukit version label of each of its platforms.
    Found(BTreeSet<Option<String>>),
    /// The registry answered that it has no such digest.
    Missing,
    /// No answer about the digest: no connection, no permission or a server error.
    Unreachable(String),
    /// Nothing came back within the time limit, so the host will not answer for other images either.
    Silent,
}

/// Looks images up by digest.
pub trait Registry {
    /// # Errors
    ///
    /// Fails when the lookup cannot run or its answer does not parse.
    fn look_up(&self, reference: &str) -> Result<Lookup>;
}

/// Asks with `docker buildx imagetools`, which reads the credentials of `docker login` and
/// `cosign login` and pulls no layer.
#[derive(Debug)]
pub struct BuildxRegistry<'a, T> {
    pub tools: &'a T,
}

impl<T: TimeLimitedTools> Registry for BuildxRegistry<'_, T> {
    fn look_up(&self, reference: &str) -> Result<Lookup> {
        let args = [
            "buildx",
            "imagetools",
            "inspect",
            reference,
            "--format",
            "{{json .Image}}",
        ]
        .map(str::to_owned);
        let output = self
            .tools
            .run_within("docker", &args, ANSWER_LIMIT)
            .context("baukit release check asks the registry with docker buildx imagetools")?;
        let Some(output) = output else {
            return Ok(Lookup::Silent);
        };
        if output.success {
            return labels(&output.stdout)
                .map(Lookup::Found)
                .with_context(|| format!("reading the image configuration of {reference}"));
        }
        refusal(&output)
    }
}

fn refusal(output: &ToolOutput) -> Result<Lookup> {
    let error = output.stderr.trim();
    let error = error.strip_prefix("ERROR: ").unwrap_or(error);
    if error.contains("is not a docker command") || error.contains("unknown command: docker") {
        bail!("baukit release check needs the buildx plugin of docker: {error}");
    }
    if error.ends_with(MISSING_SUFFIX) {
        return Ok(Lookup::Missing);
    }
    Ok(Lookup::Unreachable(error.to_owned()))
}

/// buildx prints one image, or a map from platform to image when the index has several.
fn labels(json: &str) -> Result<BTreeSet<Option<String>>> {
    let image: Value = serde_json::from_str(json).context("buildx printed no JSON")?;
    let images: Vec<&Value> = if image.get("architecture").is_some() {
        vec![&image]
    } else {
        image
            .as_object()
            .map(|platforms| platforms.values().collect())
            .unwrap_or_default()
    };
    if images.is_empty() {
        bail!("buildx printed no image");
    }
    Ok(images
        .into_iter()
        .map(|image| {
            image
                .pointer("/config/Labels")
                .and_then(|labels| labels.get(VERSION_LABEL))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const REFERENCE: &str = "ghcr.io/example/shop-api@sha256:ab";

    struct Docker {
        success: bool,
        output: String,
        answers: bool,
        calls: RefCell<Vec<String>>,
    }

    impl TimeLimitedTools for Docker {
        fn run_within(
            &self,
            program: &str,
            args: &[String],
            _: Duration,
        ) -> Result<Option<ToolOutput>> {
            if !self.answers {
                return Ok(None);
            }
            self.calls
                .borrow_mut()
                .push(format!("{program} {}", args.join(" ")));
            let (stdout, stderr) = if self.success {
                (self.output.clone(), String::new())
            } else {
                (String::new(), self.output.clone())
            };
            Ok(Some(ToolOutput {
                success: self.success,
                stdout,
                stderr,
            }))
        }
    }

    fn look_up(success: bool, output: &str) -> Result<(Lookup, Vec<String>)> {
        let docker = Docker {
            success,
            output: output.to_owned(),
            answers: true,
            calls: RefCell::default(),
        };
        let found = BuildxRegistry { tools: &docker }.look_up(REFERENCE)?;
        Ok((found, docker.calls.into_inner()))
    }

    #[test]
    fn reads_the_label_of_a_single_image() -> Result<()> {
        let (found, calls) = look_up(
            true,
            r#"{"architecture":"amd64","config":{"Labels":{"dev.baukit.version":"0.46.0"}}}"#,
        )?;
        assert_eq!(found, Lookup::Found([Some("0.46.0".to_owned())].into()));
        assert_eq!(
            calls,
            [format!(
                "docker buildx imagetools inspect {REFERENCE} --format {{{{json .Image}}}}"
            )]
        );
        Ok(())
    }

    #[test]
    fn reads_the_label_of_every_platform() -> Result<()> {
        let (found, _) = look_up(
            true,
            r#"{"linux/amd64":{"architecture":"amd64","config":{"Labels":{"dev.baukit.version":"0.46.0"}}},"linux/arm64":{"architecture":"arm64","config":{"Cmd":["x"]}}}"#,
        )?;
        assert_eq!(
            found,
            Lookup::Found([None, Some("0.46.0".to_owned())].into())
        );
        Ok(())
    }

    #[test]
    fn tells_a_missing_digest_from_an_unreachable_registry() -> Result<()> {
        let (missing, _) = look_up(false, &format!("ERROR: {REFERENCE}: not found\n"))?;
        assert_eq!(missing, Lookup::Missing);
        for error in [
            "failed to do request: Head \"https://ghcr.io/v2/\": dial tcp: lookup ghcr.io: no such host",
            "failed to authorize: failed to fetch anonymous token: unexpected status from GET request to https://ghcr.io/token: 403 Forbidden",
        ] {
            let (unreachable, _) = look_up(false, &format!("ERROR: {error}\n"))?;
            assert_eq!(unreachable, Lookup::Unreachable(error.to_owned()));
        }
        Ok(())
    }

    #[test]
    fn a_lookup_over_the_time_limit_is_a_silent_registry() -> Result<()> {
        let docker = Docker {
            success: true,
            output: String::new(),
            answers: false,
            calls: RefCell::default(),
        };
        let found = BuildxRegistry { tools: &docker }.look_up(REFERENCE)?;
        assert_eq!(found, Lookup::Silent);
        Ok(())
    }

    #[test]
    fn a_docker_without_buildx_is_an_error_and_not_an_unreachable_registry() {
        let error = look_up(false, "docker: 'buildx' is not a docker command.")
            .expect_err("buildx is missing");
        assert!(error.to_string().contains("buildx plugin"), "{error}");
    }

    #[test]
    fn output_without_an_image_is_an_error() {
        for output in ["", "{}", "null"] {
            look_up(true, output).expect_err(output);
        }
    }
}
