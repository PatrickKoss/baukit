use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;

use super::{CheckContext, Finding, Rule, maintenance::production_code, relative};
use crate::{compliance::inventory::product::rust_sources, doctor_layout::symbols};

const NAME: &str = "job-write-fence";
const BACKEND: &str = "backend";
static HANDLER: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\bJobHandler\s+for\s+(?P<handler>\w+)"));
static FENCED_WRITE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\b(?:try_)?begin_fenced_write\s*\("));
static SYSTEM_WRITES: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\b(?:SystemWrites\s*::\s*new|with_system_writes)\s*\("));

/// A backend that opens writes with `begin_fenced_write` and has a job handler of its own opens the
/// scope for writes of jobs somewhere. Without it, each such write of a job fails at run time with
/// `ErasureError::NoWriteFence`.
pub struct JobWriteFence;

impl Rule for JobWriteFence {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let sources: Vec<(String, String)> = rust_sources(&context.root.join(BACKEND))?
            .into_iter()
            .map(|(path, text)| {
                let code = symbols(&production_code(&text)?, true);
                Ok((relative(context.root, &path), code))
            })
            .collect::<Result<_>>()?;
        Ok(missing_scope(&sources)?.into_iter().collect())
    }
}

fn missing_scope(sources: &[(String, String)]) -> Result<Option<Finding>> {
    let fenced_write = FENCED_WRITE.as_ref().map_err(Clone::clone)?;
    let system_writes = SYSTEM_WRITES.as_ref().map_err(Clone::clone)?;
    let handler = HANDLER.as_ref().map_err(Clone::clone)?;
    let any = |pattern: &Regex| sources.iter().any(|(_, code)| pattern.is_match(code));
    if !any(fenced_write) || any(system_writes) {
        return Ok(None);
    }
    Ok(sources.iter().find_map(|(path, code)| {
        let name = handler.captures(code)?.name("handler")?;
        let line = code.get(..name.start())?.matches('\n').count() + 1;
        let message = format!(
            "`{}` runs jobs outside every write fence, so a write that opens with `begin_fenced_write` fails in them with `NoWriteFence`; give the `WorkerRunner` `baukit_erasure::SystemWrites::new(handler)`",
            name.as_str()
        );
        Some(Finding::error(NAME, path, message).at_line(line))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPOSITORY: &str =
        "async fn save(pool: &PgPool) { let write = begin_fenced_write(pool).await?; }";
    const HANDLER: &str = "struct Jobs;\nimpl JobHandler for Jobs {}";

    fn finding(files: &[&str]) -> Result<Option<String>> {
        let sources: Vec<(String, String)> = files
            .iter()
            .enumerate()
            .map(|(index, text)| {
                Ok((
                    format!("file-{index}.rs"),
                    symbols(&production_code(text)?, true),
                ))
            })
            .collect::<Result<_>>()?;
        Ok(missing_scope(&sources)?.map(|finding| finding.to_string()))
    }

    #[test]
    fn a_worker_whose_writes_have_no_scope_is_reported_at_its_handler() -> Result<()> {
        let found = finding(&[REPOSITORY, HANDLER])?.unwrap_or_default();
        assert!(
            found.starts_with("job-write-fence: file-1.rs:2: `Jobs` "),
            "{found}"
        );
        Ok(())
    }

    #[test]
    fn a_scope_in_a_comment_or_a_test_does_not_count() -> Result<()> {
        for text in [
            "// with_system_writes(job)",
            "#[cfg(test)]\nmod tests { fn t() { with_system_writes(job); } }",
            "use baukit_erasure::with_system_writes;",
        ] {
            assert!(finding(&[REPOSITORY, HANDLER, text])?.is_some(), "{text}");
        }
        Ok(())
    }

    #[test]
    fn a_scope_around_the_handler_or_one_job_is_enough() -> Result<()> {
        for text in [
            "fn runner() { Arc::new(SystemWrites::new(handler)) }",
            "async fn run() { with_system_writes(items.create(item)).await }",
            "async fn run() { baukit_erasure::with_system_writes(items.create(item)).await }",
        ] {
            assert_eq!(finding(&[REPOSITORY, HANDLER, text])?, None, "{text}");
        }
        Ok(())
    }

    #[test]
    fn a_product_without_jobs_or_without_fenced_writes_has_no_finding() -> Result<()> {
        assert_eq!(finding(&[REPOSITORY])?, None);
        assert_eq!(finding(&[HANDLER])?, None);
        Ok(())
    }
}
