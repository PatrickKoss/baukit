use std::{cell::RefCell, fs, time::Duration};

use anyhow::bail;

use super::*;
use crate::policy::ToolOutput;

const CHART_VERSION: &str = "0.46.0";
const DATABASE: &str = "ghcr.io/example/postgres:18@sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const TUNNEL: &str = "tunnel.example.com:8443/";
const MANIFEST: &str = r#"
schema_version = 1
template_version = "0.46.0"
[app]
name = "shop"
[capabilities]
backend = true
mobile = false
web = false
[dependencies.baukit]
source = "registry"
version = "0.46.0"
[openapi]
schema = "backend/openapi.json"
"#;
const OVERLAY: &str = r"
kind: GitRepository
metadata: {name: baukit, namespace: shop}
spec: {url: 'https://github.com/PatrickKoss/baukit.git', ref: {tag: v0.46.0}}
---
kind: HelmRelease
metadata: {name: shop, namespace: shop}
spec:
  chart: {spec: {chart: ./deploy/chart/baukit-app, sourceRef: {kind: GitRepository, name: baukit}}}
  values: {api: {image: {tag: 'abc@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'}}}
---
kind: Cluster
metadata: {name: db, namespace: shop}
spec: {imageName: 'ghcr.io/example/postgres:18@sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd'}
";

/// `kustomize build` prints `overlay`, and `helm template` prints one Deployment per image.
struct Renders {
    overlay: String,
    images: Vec<String>,
}

impl Tools for Renders {
    fn run(&self, program: &str, _: &[String]) -> Result<ToolOutput> {
        let stdout = match program {
            "kustomize" => self.overlay.clone(),
            "helm" => self
                .images
                .iter()
                .map(|image| {
                    format!("---\nkind: Deployment\nmetadata: {{name: x}}\nspec: {{template: {{spec: {{containers: [{{image: '{image}'}}]}}}}}}\n")
                })
                .collect(),
            other => bail!("unexpected {other}"),
        };
        Ok(ToolOutput {
            success: true,
            stdout,
            stderr: String::new(),
        })
    }
}

/// Knows every image, but only behind the tunnel.
impl TimeLimitedTools for Renders {
    fn run_within(&self, _: &str, args: &[String], _: Duration) -> Result<Option<ToolOutput>> {
        let success = args.iter().any(|argument| argument.starts_with(TUNNEL));
        Ok(Some(ToolOutput {
            success,
            stdout: format!(
                r#"{{"architecture":"amd64","config":{{"Labels":{{"{VERSION_LABEL}":"{CHART_VERSION}"}}}}}}"#
            ),
            stderr: "ERROR: image: not found".to_owned(),
        }))
    }
}

#[derive(Default)]
struct InMemoryRegistry {
    images: BTreeMap<String, Option<String>>,
    unreachable: bool,
    silent_host: Option<&'static str>,
    lookups: RefCell<Vec<String>>,
}

impl InMemoryRegistry {
    fn with(mut self, image: &str, label: Option<&str>) -> Self {
        self.images
            .insert(image.to_owned(), label.map(str::to_owned));
        self
    }
}

impl Registry for InMemoryRegistry {
    fn look_up(&self, reference: &str) -> Result<Lookup> {
        self.lookups.borrow_mut().push(reference.to_owned());
        if self
            .silent_host
            .is_some_and(|host| reference.starts_with(host))
        {
            return Ok(Lookup::Silent);
        }
        if self.unreachable {
            return Ok(Lookup::Unreachable("no such host".to_owned()));
        }
        Ok(self.images.get(reference).map_or(Lookup::Missing, |label| {
            Lookup::Found([label.clone()].into())
        }))
    }
}

fn api() -> String {
    format!("ghcr.io/example/shop-api:abc@sha256:{}", "a".repeat(64))
}

struct Case {
    overlays: Vec<&'static str>,
    overlay: String,
    images: Vec<String>,
    moment: Moment,
    only: Option<&'static str>,
}

impl Default for Case {
    fn default() -> Self {
        Self {
            overlays: vec!["testing"],
            overlay: OVERLAY.to_owned(),
            images: vec![api()],
            moment: Moment::Release,
            only: None,
        }
    }
}

impl Case {
    fn run(self, registry: &InMemoryRegistry) -> Result<ReleaseCheckReport> {
        self.check(|request, tools| run_release_check(request, tools, registry))
    }

    fn check<T>(
        self,
        check: impl FnOnce(&ReleaseCheckRequest, &Renders) -> Result<T>,
    ) -> Result<T> {
        let product = tempfile::tempdir()?;
        let root = product.path();
        fs::write(root.join("baukit.toml"), MANIFEST)?;
        for name in &self.overlays {
            let directory = root.join(OVERLAYS).join(name);
            fs::create_dir_all(&directory)?;
            fs::write(directory.join("kustomization.yaml"), "resources: []\n")?;
        }
        let chart = root.join("baukit/deploy/chart/baukit-app");
        fs::create_dir_all(&chart)?;
        fs::write(chart.join("Chart.yaml"), "name: baukit-app\n")?;
        check(
            &ReleaseCheckRequest {
                root: root.to_owned(),
                baukit_root: Some(root.join("baukit")),
                overlay: self.only.map(str::to_owned),
                moment: self.moment,
                registry_addresses: Vec::new(),
            },
            &Renders {
                overlay: self.overlay,
                images: self.images,
            },
        )
    }
}

fn labelled(label: Option<&str>) -> InMemoryRegistry {
    InMemoryRegistry::default()
        .with(&api(), label)
        .with(DATABASE, None)
}

fn assert_line(report: &ReleaseCheckReport, expected: &str) {
    assert!(
        report.lines.iter().any(|line| line.contains(expected)),
        "no line with {expected:?} in {:#?}",
        report.lines
    );
}

#[test]
fn docker_answers_for_the_registry_at_the_requested_address() -> Result<()> {
    for (registry_addresses, expected, failed) in [
        (vec!["ghcr.io=tunnel.example.com:8443".parse()?], 2, false),
        (Vec::new(), 0, true),
    ] {
        let (lines, has_failed) = Case::default().check(|request, tools| {
            let request = ReleaseCheckRequest {
                registry_addresses,
                ..request.clone()
            };
            check_release(&request, tools)
        })?;
        let report = ReleaseCheckReport {
            lines,
            failed: has_failed,
        };
        assert_eq!(report.failed, failed, "{:#?}", report.lines);
        assert_line(&report, &format!("the registry has {expected} of 2 images"));
    }
    Ok(())
}

#[test]
fn images_of_the_chart_version_pass() -> Result<()> {
    let registry = labelled(Some(CHART_VERSION));
    let report = Case::default().run(&registry)?;
    assert!(!report.failed, "{:#?}", report.lines);
    assert_line(
        &report,
        "deploy/gitops/testing: the registry has 2 of 2 images",
    );
    assert_eq!(registry.lookups.into_inner(), [DATABASE.to_owned(), api()]);
    Ok(())
}

#[test]
fn an_older_label_fails_a_release_and_is_a_note_between_releases() -> Result<()> {
    let expected = "shop-api:abc@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa was built with baukit 0.45.0, but the overlay installs the chart 0.46.0";
    for (moment, failed) in [(Moment::Release, true), (Moment::BetweenReleases, false)] {
        let case = Case {
            moment,
            ..Case::default()
        };
        let report = case.run(&labelled(Some("0.45.0")))?;
        assert_eq!(report.failed, failed, "{moment:?}: {:#?}", report.lines);
        assert_line(&report, expected);
    }
    Ok(())
}

#[test]
fn a_product_image_without_the_label_fails_a_release() -> Result<()> {
    let report = Case::default().run(&labelled(None))?;
    assert!(report.failed);
    assert_line(&report, "has no label dev.baukit.version");
    assert!(
        !report
            .lines
            .iter()
            .any(|line| line.contains("postgres") && line.contains("label")),
        "another project's image needs no label: {:#?}",
        report.lines
    );
    Ok(())
}

#[test]
fn a_missing_digest_fails_at_any_moment() -> Result<()> {
    for moment in [Moment::Release, Moment::BetweenReleases] {
        let registry = InMemoryRegistry::default().with(&api(), Some(CHART_VERSION));
        let case = Case {
            moment,
            ..Case::default()
        };
        let report = case.run(&registry)?;
        assert!(report.failed, "{moment:?}");
        assert_line(&report, &format!("the registry has no {DATABASE}"));
    }
    Ok(())
}

#[test]
fn an_unreachable_registry_fails_a_release_and_is_printed_between_releases() -> Result<()> {
    for (moment, failed) in [(Moment::Release, true), (Moment::BetweenReleases, false)] {
        let registry = InMemoryRegistry {
            unreachable: true,
            ..InMemoryRegistry::default()
        };
        let case = Case {
            moment,
            ..Case::default()
        };
        let report = case.run(&registry)?;
        assert_eq!(report.failed, failed, "{moment:?}: {:#?}", report.lines);
        assert_line(
            &report,
            &format!(
                "skipped {}, the registry gave no answer: no such host",
                api()
            ),
        );
        assert_line(&report, "the registry has 0 of 2 images");
    }
    Ok(())
}

#[test]
fn an_image_without_a_digest_fails_a_release_without_asking_the_registry() -> Result<()> {
    for (moment, failed) in [(Moment::Release, true), (Moment::BetweenReleases, false)] {
        let registry = labelled(None);
        let case = Case {
            images: vec!["ghcr.io/example/shop-api:000000000000".to_owned()],
            moment,
            ..Case::default()
        };
        let report = case.run(&registry)?;
        assert_eq!(report.failed, failed, "{moment:?}: {:#?}", report.lines);
        assert_line(&report, "shop-api:000000000000 has no digest");
        assert_eq!(registry.lookups.into_inner(), [DATABASE]);
    }
    Ok(())
}

#[test]
fn an_overlay_without_an_image_of_the_product_fails() -> Result<()> {
    let image = api().replace("shop-api", "shopping-api");
    let registry = InMemoryRegistry::default()
        .with(&image, None)
        .with(DATABASE, None);
    let case = Case {
        images: vec![image],
        ..Case::default()
    };
    let report = case.run(&registry)?;
    assert!(report.failed);
    assert_line(&report, "pins no image named shop-<process>");
    Ok(())
}

#[test]
fn a_chart_source_without_a_version_fails() -> Result<()> {
    let case = Case {
        overlay: OVERLAY.replace("{tag: v0.46.0}", "{branch: main}"),
        ..Case::default()
    };
    let report = case.run(&labelled(Some(CHART_VERSION)))?;
    assert!(report.failed);
    assert_line(
        &report,
        "has to name one version of the baukit-app chart, but it names [none]",
    );
    Ok(())
}

#[test]
fn a_second_release_without_a_version_fails() -> Result<()> {
    let second = r"
---
kind: HelmRelease
metadata: {name: other, namespace: shop}
spec: {chart: {spec: {chart: baukit-app}}}
";
    let case = Case {
        overlay: format!("{OVERLAY}{second}"),
        ..Case::default()
    };
    let report = case.run(&labelled(Some(CHART_VERSION)))?;
    assert!(report.failed);
    assert_line(&report, "it names [none, 0.46.0]");
    Ok(())
}

#[test]
fn a_helm_repository_release_names_its_version_itself() -> Result<()> {
    let overlay = OVERLAY.replace(
        "chart: ./deploy/chart/baukit-app, sourceRef: {kind: GitRepository, name: baukit}",
        "chart: baukit-app, version: 0.46.0, sourceRef: {kind: HelmRepository, name: baukit}",
    );
    let case = Case {
        overlay,
        ..Case::default()
    };
    let report = case.run(&labelled(Some(CHART_VERSION)))?;
    assert!(!report.failed, "{:#?}", report.lines);
    Ok(())
}

#[test]
fn a_silent_registry_is_asked_once_and_the_others_still_answer() -> Result<()> {
    for (moment, failed) in [(Moment::Release, true), (Moment::BetweenReleases, false)] {
        let image = |process: &str| {
            format!(
                "registry.example/shop-{process}:abc@sha256:{}",
                "a".repeat(64)
            )
        };
        let registry = InMemoryRegistry {
            silent_host: Some("registry.example"),
            ..labelled(None)
        };
        let case = Case {
            images: vec![image("api"), image("worker")],
            moment,
            ..Case::default()
        };
        let report = case.run(&registry)?;
        assert_eq!(report.failed, failed, "{moment:?}: {:#?}", report.lines);
        for process in ["api", "worker"] {
            assert_line(
                &report,
                &format!(
                    "skipped {}, the registry gave no answer within",
                    image(process)
                ),
            );
        }
        assert_line(&report, "the registry has 1 of 3 images");
        assert_eq!(registry.lookups.into_inner(), [DATABASE, &image("api")]);
    }
    Ok(())
}

#[test]
fn overlays_that_share_an_image_ask_for_it_once() -> Result<()> {
    let registry = labelled(Some(CHART_VERSION));
    let case = Case {
        overlays: vec!["production", "testing"],
        ..Case::default()
    };
    let report = case.run(&registry)?;
    assert!(!report.failed, "{:#?}", report.lines);
    assert_line(&report, "deploy/gitops/production: ");
    assert_eq!(registry.lookups.into_inner().len(), 2);
    Ok(())
}

#[test]
fn a_named_overlay_is_checked_alone_and_has_to_exist() -> Result<()> {
    let case = || Case {
        overlays: vec!["production", "testing"],
        ..Case::default()
    };
    let registry = labelled(Some(CHART_VERSION));
    let report = Case {
        only: Some("testing"),
        ..case()
    }
    .run(&registry)?;
    assert!(
        !report.lines.iter().any(|line| line.contains("production")),
        "{:#?}",
        report.lines
    );
    let error = Case {
        only: Some("staging"),
        ..case()
    }
    .run(&registry)
    .expect_err("staging does not exist");
    assert!(
        error
            .to_string()
            .contains("there is no overlay deploy/gitops/staging"),
        "{error}"
    );
    Ok(())
}

#[test]
fn a_product_without_an_overlay_has_no_release_to_check() {
    let error = Case {
        overlays: Vec::new(),
        ..Case::default()
    }
    .run(&labelled(Some(CHART_VERSION)))
    .expect_err("no overlay");
    assert!(
        error.to_string().contains("there is no overlay"),
        "{error:#}"
    );
}
