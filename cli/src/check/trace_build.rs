use anyhow::Result;

use super::{CheckContext, Finding, Rule, relative, walk};

const NAME: &str = "trace-build";
const BUILD_ARG: &str = "BAUKIT_TRACE_VALIDATION";
const WORKFLOW_DIR: &str = ".github/workflows/";
const ENABLED: [&str; 2] = ["1", "true"];

/// A Dockerfile or GitHub workflow never turns on `BAUKIT_TRACE_VALIDATION`. The arg builds the
/// `trace-validation` feature, which belongs to local compose runs only; the binary refuses to
/// start in staging and production, so a release image built with it would never come up.
pub struct TraceBuild;

impl Rule for TraceBuild {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let files = walk::files(context.root, |path| {
            is_release_file(&relative(context.root, path))
        })?;
        let mut findings = Vec::new();
        for path in files {
            let Some(text) = walk::read_text(&path)? else {
                continue;
            };
            let shown = relative(context.root, &path);
            findings.extend(enabling_lines(&text).map(|line| {
                Finding::error(
                    NAME,
                    shown.as_str(),
                    format!(
                        "{BUILD_ARG} builds the trace-validation feature, which refuses staging and production; set it only in the local compose trace profile"
                    ),
                )
                .at_line(line)
            }));
        }
        Ok(findings)
    }
}

fn is_release_file(shown: &str) -> bool {
    let name = shown.rsplit('/').next().unwrap_or(shown);
    name.starts_with("Dockerfile")
        || (shown.starts_with(WORKFLOW_DIR) && (name.ends_with(".yml") || name.ends_with(".yaml")))
}

/// 1-based numbers of the lines that give the arg an enabling value, as `ARG X=1`,
/// `--build-arg X=1`, `X=1` in a list, or `X: "1"` in YAML.
fn enabling_lines(text: &str) -> impl Iterator<Item = usize> + '_ {
    text.lines()
        .enumerate()
        .filter(|(_, line)| enables(line))
        .map(|(index, _)| index + 1)
}

fn enables(line: &str) -> bool {
    line.match_indices(BUILD_ARG).any(|(start, _)| {
        let rest = line.get(start + BUILD_ARG.len()..).unwrap_or_default();
        let Some(value) = rest
            .trim_start()
            .strip_prefix('=')
            .or_else(|| rest.trim_start().strip_prefix(':'))
        else {
            return false;
        };
        let value = value
            .trim_start()
            .trim_start_matches(['"', '\''])
            .split(|c: char| c == '"' || c == '\'' || c.is_whitespace() || c == ',' || c == ']')
            .next()
            .unwrap_or_default();
        ENABLED.contains(&value)
    })
}

#[cfg(test)]
mod tests {
    use super::{enables, enabling_lines, is_release_file};

    #[test]
    fn enabling_values_are_found_in_each_syntax() {
        for line in [
            "ARG BAUKIT_TRACE_VALIDATION=1",
            "  build-args: BAUKIT_TRACE_VALIDATION=1",
            "      BAUKIT_TRACE_VALIDATION: \"1\"",
            "docker build --build-arg BAUKIT_TRACE_VALIDATION=true .",
            "build-args: [\"BAUKIT_TRACE_VALIDATION=1\"]",
        ] {
            assert!(enables(line), "{line}");
        }
    }

    #[test]
    fn declarations_and_references_pass() {
        for line in [
            "ARG BAUKIT_TRACE_VALIDATION=0",
            "ARG BAUKIT_TRACE_VALIDATION",
            "RUN if [ \"$BAUKIT_TRACE_VALIDATION\" = 1 ]; then echo; fi",
            "      BAUKIT_TRACE_VALIDATION: \"\"",
        ] {
            assert!(!enables(line), "{line}");
        }
    }

    #[test]
    fn only_dockerfiles_and_workflows_are_release_files() {
        assert!(is_release_file("backend/Dockerfile"));
        assert!(is_release_file("Dockerfile.worker"));
        assert!(is_release_file(".github/workflows/release.yml"));
        assert!(!is_release_file("compose.yaml"));
        assert!(!is_release_file("compose.trace.yaml"));
    }

    #[test]
    fn a_release_build_with_always_on_protocol_events_passes() {
        let dockerfile = "\
ARG BAUKIT_TRACE_VALIDATION=0
RUN cargo build --release --locked -p product-bin
ENV OTEL_EXPORTER_OTLP_ENDPOINT=http://collector:4317
ENV RUST_LOG=info,baukit::protocol=info
";
        let workflow = "\
      - run: docker build --build-arg BAUKIT_TRACE_VALIDATION=0 -t product .
        env:
          OTEL_TRACES_SAMPLER: parentbased_always_on
";
        assert_eq!(enabling_lines(dockerfile).count(), 0);
        assert_eq!(enabling_lines(workflow).count(), 0);
    }
}
