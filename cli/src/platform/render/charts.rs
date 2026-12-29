//! Chart archives in a cache folder. The names are those of `deploy/platform/validate.sh`, so the
//! map and the validation of a GitOps repository share one cache.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use super::step::{Step, gap};
use crate::policy::Tools;

const ARCHIVE_EXTENSION: &str = "tgz";
const OCI_SCHEME: &str = "oci://";

/// Whether a chart that is missing from the cache is downloaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ChartAccess {
    /// Nothing reaches the network. A missing chart is a gap.
    Cached,
    /// `helm pull` fetches a missing chart into the cache.
    Fetch,
}

/// One version of a chart in a registry or a chart repository.
#[derive(Debug)]
pub struct RemoteChart<'a> {
    pub name: &'a str,
    /// `None` for a chart that only its digest names.
    pub version: Option<&'a str>,
    /// The repository, or with a digest the chart itself.
    pub url: &'a str,
    pub digest: Option<&'a str>,
}

impl RemoteChart<'_> {
    fn revision(&self) -> &str {
        self.version.or(self.digest).unwrap_or_default()
    }

    fn file_name(&self) -> String {
        let origin = self.digest.map_or_else(
            || self.url.to_owned(),
            |digest| format!("{}@{digest}", self.url),
        );
        let key: String = format!(
            "{}-{}-{}",
            self.name,
            self.revision(),
            cksum(origin.as_bytes())
        )
        .chars()
        .map(|char| match char {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '.' | '_' | '-' => char,
            _ => '_',
        })
        .collect();
        format!("{key}.{ARCHIVE_EXTENSION}")
    }

    fn pull_arguments(&self, destination: &Path) -> Vec<String> {
        let mut arguments = vec!["pull".to_owned()];
        if let Some(digest) = self.digest {
            arguments.push(match self.version {
                Some(_) => self.url.to_owned(),
                None => format!("{}@{digest}", self.url),
            });
        } else if self.url.starts_with(OCI_SCHEME) {
            arguments.push(format!("{}/{}", self.url.trim_end_matches('/'), self.name));
        } else {
            arguments.extend([
                self.name.to_owned(),
                "--repo".to_owned(),
                self.url.to_owned(),
            ]);
        }
        if let Some(version) = self.version {
            arguments.extend(["--version".to_owned(), version.to_owned()]);
        }
        arguments.extend([
            "--destination".to_owned(),
            destination.display().to_string(),
        ]);
        arguments
    }
}

/// The archive of the chart in the cache.
pub fn archive(
    tools: &impl Tools,
    cache: &Path,
    access: ChartAccess,
    chart: &RemoteChart<'_>,
) -> Step<PathBuf> {
    let path = cache.join(chart.file_name());
    if fs::metadata(&path).is_ok_and(|file| file.len() > 0) {
        return Ok(path);
    }
    let label = format!("chart {} {} of {}", chart.name, chart.revision(), chart.url);
    if access == ChartAccess::Cached {
        return gap(format!("{label} is not in the chart cache"));
    }
    fs::create_dir_all(cache).with_context(|| format!("creating {}", cache.display()))?;
    let pulled = tempfile::tempdir_in(cache).context("creating a folder for a chart")?;
    let output = tools.run("helm", &chart.pull_arguments(pulled.path()))?;
    if !output.success {
        return gap(format!("{label} cannot be downloaded"));
    }
    if let Some(digest) = chart.digest {
        let line = format!("Digest: {digest}");
        if !output
            .stdout
            .lines()
            .chain(output.stderr.lines())
            .any(|found| found == line)
        {
            return gap(format!("{label} does not have the pinned digest"));
        }
    }
    let Some(found) = archive_in(pulled.path())? else {
        return gap(format!("{label} was downloaded without an archive"));
    };
    fs::rename(found, &path).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

fn archive_in(folder: &Path) -> Result<Option<PathBuf>> {
    for entry in fs::read_dir(folder).context("reading a downloaded chart")? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|found| found == ARCHIVE_EXTENSION)
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// The checksum of the POSIX `cksum` command.
fn cksum(bytes: &[u8]) -> u32 {
    const POLYNOMIAL: u32 = 0x04C1_1DB7;
    let mut length = Vec::new();
    let mut rest = bytes.len();
    while rest > 0 {
        length.push(rest.to_le_bytes()[0]);
        rest >>= 8;
    }
    let sum = bytes.iter().chain(&length).fold(0_u32, |sum, byte| {
        (0..8).fold(sum ^ (u32::from(*byte) << 24), |sum, _| {
            if sum & 0x8000_0000 == 0 {
                sum << 1
            } else {
                (sum << 1) ^ POLYNOMIAL
            }
        })
    });
    !sum
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::{platform::render::step::Stop, policy::ToolOutput};

    const DIGEST: &str = "sha256:4a8b7ae11cb1b1f847b0dba298bec32a044d91a02343e2ab4294a53100c57336";
    const PINNED: RemoteChart<'_> = RemoteChart {
        name: "kured",
        version: Some("6.1.0"),
        url: "oci://ghcr.io/kubereboot/charts/kured",
        digest: Some(DIGEST),
    };

    struct FakeHelm {
        digest: &'static str,
        calls: RefCell<Vec<String>>,
    }

    impl Tools for FakeHelm {
        fn run(&self, program: &str, args: &[String]) -> Result<ToolOutput> {
            self.calls
                .borrow_mut()
                .push(format!("{program} {}", args.join(" ")));
            let folder = args.last().context("a destination")?;
            fs::write(Path::new(folder).join("kured-6.1.0.tgz"), "chart")?;
            Ok(ToolOutput {
                success: true,
                stdout: String::new(),
                stderr: format!("Pulled: kured\nDigest: {}\n", self.digest),
            })
        }
    }

    fn helm(digest: &'static str) -> FakeHelm {
        FakeHelm {
            digest,
            calls: RefCell::default(),
        }
    }

    #[test]
    fn names_a_cached_chart_as_the_platform_validation_does() {
        assert_eq!(PINNED.file_name(), "kured-6.1.0-818174863.tgz");
    }

    #[test]
    fn a_digest_alone_names_a_chart() {
        let chart = RemoteChart {
            version: None,
            ..PINNED
        };
        assert_eq!(
            chart.pull_arguments(Path::new("/cache")),
            [
                "pull",
                &format!("{}@{DIGEST}", PINNED.url),
                "--destination",
                "/cache"
            ]
        );
        assert_ne!(chart.file_name(), PINNED.file_name());
    }

    #[test]
    fn a_missing_chart_is_downloaded_only_on_request() -> Result<()> {
        let cache = tempfile::tempdir()?;
        let tools = helm(DIGEST);
        let missing = archive(&tools, cache.path(), ChartAccess::Cached, &PINNED);
        assert!(matches!(missing, Err(Stop::Gap(text)) if text.contains("not in the chart cache")));
        assert!(tools.calls.borrow().is_empty());
        for access in [ChartAccess::Fetch, ChartAccess::Cached] {
            let found = archive(&tools, cache.path(), access, &PINNED);
            assert!(matches!(found, Ok(path) if path.ends_with("kured-6.1.0-818174863.tgz")));
        }
        assert_eq!(tools.calls.borrow().len(), 1);
        Ok(())
    }

    #[test]
    fn a_chart_with_another_digest_never_reaches_the_cache() -> Result<()> {
        let cache = tempfile::tempdir()?;
        let found = archive(
            &helm("sha256:00"),
            cache.path(),
            ChartAccess::Fetch,
            &PINNED,
        );
        assert!(matches!(found, Err(Stop::Gap(text)) if text.contains("pinned digest")));
        assert_eq!(fs::read_dir(cache.path())?.count(), 0);
        Ok(())
    }
}
