//! `baukit release check`: asks the registry for every digest the overlays pin, and compares the
//! baukit version label of each product image with the version of the chart that deploys it.

mod registry;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use anyhow::{Result, ensure};
use serde_json::Value;

use crate::{
    dockerfile::VERSION_LABEL,
    policy::{
        OVERLAYS, RELEASE_DIGEST, RenderedOverlay, TimeLimitedTools, Tools, rendered_overlays,
    },
    read_manifest,
};
pub use registry::{BuildxRegistry, Lookup, Registry, RegistryAddress};

const DIGEST_MARK: &str = "@sha256:";
const DIGEST_LENGTH: usize = 64;
const REBUILD: &str = "run `baukit generate dockerfile` and release the product again";

#[derive(Debug, Clone)]
pub struct ReleaseCheckRequest {
    pub root: PathBuf,
    pub baukit_root: Option<PathBuf>,
    /// One directory under `deploy/gitops`. Default: all of them.
    pub overlay: Option<String>,
    pub moment: Moment,
    pub registry_addresses: Vec<RegistryAddress>,
}

/// When the check runs, which decides what may stay open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    /// The overlay is about to be committed for Flux, so everything has to hold.
    Release,
    /// Hosted CI on a commit that is no release. Its runner may not reach the registry, and a new
    /// chart version waits for the images that the next release builds. Both are reported only.
    BetweenReleases,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReleaseCheckReport {
    pub lines: Vec<String>,
    pub failed: bool,
}

impl ReleaseCheckReport {
    fn note(&mut self, text: &str) {
        self.lines.push(format!("release check: note: {text}"));
    }

    fn finding(&mut self, text: &str) {
        self.lines.push(format!("release check: {text}"));
        self.failed = true;
    }

    /// Something only a release has to settle.
    fn open(&mut self, moment: Moment, text: &str) {
        match moment {
            Moment::Release => self.finding(text),
            Moment::BetweenReleases => self.note(text),
        }
    }
}

/// Checks the images of the rendered overlays against the registry.
///
/// # Errors
///
/// Fails when the manifest does not parse, an overlay does not render or a lookup cannot run.
pub fn run_release_check(
    request: &ReleaseCheckRequest,
    tools: &impl Tools,
    registry: &impl Registry,
) -> Result<ReleaseCheckReport> {
    let product = read_manifest(&request.root)?.app.name;
    let overlays = rendered_overlays(
        &request.root,
        request.baukit_root.as_deref(),
        request.overlay.as_deref(),
        tools,
    )?;
    ensure!(
        !overlays.is_empty(),
        "there is no overlay under {OVERLAYS}, so there is no release to check"
    );
    let mut report = ReleaseCheckReport::default();
    let mut answers = Answers {
        registry,
        known: BTreeMap::new(),
        silent: BTreeSet::new(),
    };
    for overlay in &overlays {
        check_overlay(request, &product, overlay, &mut answers, &mut report)?;
    }
    report.lines.push(
        if report.failed {
            "release check: failed"
        } else {
            "release check: pass"
        }
        .to_owned(),
    );
    Ok(report)
}

/// Asks the registry once per reference, because overlays often pin the same images, and a host that
/// gave no answer in time not again.
struct Answers<'a, R> {
    registry: &'a R,
    known: BTreeMap<String, Lookup>,
    silent: BTreeSet<String>,
}

impl<R: Registry> Answers<'_, R> {
    fn look_up(&mut self, reference: &str) -> Result<Lookup> {
        if let Some(known) = self.known.get(reference) {
            return Ok(known.clone());
        }
        let host = reference.split('/').next().unwrap_or_default();
        if self.silent.contains(host) {
            return Ok(Lookup::Silent);
        }
        let answer = self.registry.look_up(reference)?;
        if answer == Lookup::Silent {
            self.silent.insert(host.to_owned());
        }
        self.known.insert(reference.to_owned(), answer.clone());
        Ok(answer)
    }
}

fn check_overlay<R: Registry>(
    request: &ReleaseCheckRequest,
    product: &str,
    overlay: &RenderedOverlay,
    answers: &mut Answers<'_, R>,
    report: &mut ReleaseCheckReport,
) -> Result<()> {
    let label = &overlay.label;
    for note in &overlay.notes {
        report.note(note);
    }
    let images = pinned_images(&overlay.objects);
    let own = |image: &&String| is_product_image(image, product);
    let installs_product = request.overlay.is_some() || !overlay.chart_versions.is_empty();
    if installs_product && !images.iter().any(|image| own(&image)) {
        report.finding(&format!(
            "{label} pins no image named {product}-<process>, so there is nothing to compare"
        ));
    }
    let chart = match overlay.chart_versions.iter().collect::<Vec<_>>().as_slice() {
        [Some(version)] => Some(version.as_str()),
        _ if !installs_product => None,
        versions => {
            let named = versions
                .iter()
                .map(|version| version.as_deref().unwrap_or("none"))
                .collect::<Vec<_>>();
            report.finding(&format!(
                "{label} has to name one version of the baukit-app chart, but it names [{}]; set ref.tag of its source",
                named.join(", ")
            ));
            None
        }
    };
    let mut resolved = 0;
    for image in &images {
        if image.ends_with(RELEASE_DIGEST) {
            let name = image.trim_end_matches(RELEASE_DIGEST);
            report.open(
                request.moment,
                &format!("{label}: {name} has no digest, because no release has pinned it yet"),
            );
            continue;
        }
        match answers.look_up(image)? {
            Lookup::Missing => {
                report.finding(&format!("{label}: the registry has no {image}"));
            }
            Lookup::Unreachable(error) => report.open(
                request.moment,
                &format!("{label}: skipped {image}, the registry gave no answer: {error}"),
            ),
            Lookup::Silent => report.open(
                request.moment,
                &format!(
                    "{label}: skipped {image}, the registry gave no answer within {} s",
                    registry::ANSWER_LIMIT.as_secs()
                ),
            ),
            Lookup::Found(labels) => {
                resolved += 1;
                let Some(chart) = chart.filter(|_| own(&image)) else {
                    continue;
                };
                for text in mismatches(&labels, chart) {
                    report.open(request.moment, &format!("{label}: {image} {text}"));
                }
            }
        }
    }
    report.lines.push(format!(
        "release check: {label}: the registry has {resolved} of {} images",
        images.len()
    ));
    Ok(())
}

fn mismatches(labels: &BTreeSet<Option<String>>, chart: &str) -> Vec<String> {
    labels
        .iter()
        .filter(|label| label.as_deref() != Some(chart))
        .map(|label| match label {
            Some(version) => format!(
                "was built with baukit {version}, but the overlay installs the chart {chart}; {REBUILD}"
            ),
            None => format!(
                "has no label {VERSION_LABEL}, so nothing says that it fits the chart {chart}; {REBUILD}"
            ),
        })
        .collect()
}

fn is_product_image(image: &str, product: &str) -> bool {
    let repository = image.split('@').next().unwrap_or_default();
    repository
        .rsplit('/')
        .next()
        .and_then(|name| name.strip_prefix(product))
        .is_some_and(|process| process.starts_with('-'))
}

/// Every image reference with a digest in the objects, in containers or in fields of a custom
/// resource. The values of a `HelmRelease` hold only parts of references, so they do not count.
fn pinned_images(objects: &[Value]) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for object in objects {
        if object.get("kind").and_then(Value::as_str) != Some("HelmRelease") {
            collect_images(object, &mut found);
        }
    }
    found
}

fn collect_images(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::String(text) if is_pinned_image(text) => {
            found.insert(text.clone());
        }
        Value::Array(items) => items.iter().for_each(|item| collect_images(item, found)),
        Value::Object(fields) => fields.values().for_each(|item| collect_images(item, found)),
        _ => {}
    }
}

fn is_pinned_image(text: &str) -> bool {
    text.split_once(DIGEST_MARK).is_some_and(|(name, digest)| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-/:".contains(&byte))
            && digest.len() == DIGEST_LENGTH
            && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

/// Runs the check with `docker buildx imagetools` as the registry client. Returns the lines and
/// whether the check failed.
///
/// # Errors
///
/// Fails as [`run_release_check`] does.
pub fn check_release(
    request: &ReleaseCheckRequest,
    tools: &(impl Tools + TimeLimitedTools),
) -> Result<(Vec<String>, bool)> {
    let registry = BuildxRegistry {
        tools,
        addresses: &request.registry_addresses,
    };
    run_release_check(request, tools, &registry).map(|report| (report.lines, report.failed))
}

#[cfg(test)]
mod tests;
