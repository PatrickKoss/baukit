//! The offline render of the platform map and the calls read from it, with the pinned flux, helm and kustomize from
//! `scripts/install-deploy-tools.sh`, on the invented platform in `fixtures/platform-map/tree`.
#![cfg(test)]
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use baukit_cli::{
    platform::{
        architecture::{JSON_PATH, MapRequest, Mode, OBSERVED_PATH, PAGE_PATH, draw, run},
        edges::{MapConfig, custom_resources, direct_calls},
        graph::{Edge, EdgeKind, EvidenceType, Graph},
        lock::Lock,
        observe::{ObserveRequest, observe},
        render::{ChartAccess, RenderRequest, Rendered, RenderedObject, Revisions, render},
    },
    policy::{ProcessTools, ToolOutput, Tools},
};
use serde_json::{Value, json};

const PINNED_TOOLS: [&str; 3] = ["flux", "helm", "kustomize"];
const MARKER: &str = "marker-value-from-a-secret";
/// Ends in the `cksum` of `https://charts.example/stable`, the URL of the repository.
const CHART_ARCHIVE: &str = "edge-proxy-1.2.3-1855650962.tgz";
const MISSING_CHART: &str = "HelmRelease edge-proxy/metrics: chart metrics 4.5.6 of \
                             oci://registry.example/charts/metrics is not in the chart cache (in \
                             platform/metrics.yaml)";

/// Runs every program in a network namespace of its own, which has no way out.
struct OfflineTools {
    bin: PathBuf,
}

impl OfflineTools {
    fn new() -> Result<Self> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let tools =
            env::var_os("BAUKIT_TOOLS_DIR").map_or_else(|| root.join(".tools"), PathBuf::from);
        let bin = tools.join("bin");
        for tool in PINNED_TOOLS {
            ensure!(
                bin.join(tool).is_file(),
                "{} has no {tool}; run scripts/install-deploy-tools.sh --only {}",
                bin.display(),
                PINNED_TOOLS.join(",")
            );
        }
        Ok(Self { bin })
    }
}

impl Tools for OfflineTools {
    fn run(&self, program: &str, args: &[String]) -> Result<ToolOutput> {
        let program = if PINNED_TOOLS.contains(&program) {
            self.bin.join(program).display().to_string()
        } else {
            program.to_owned()
        };
        let mut all = vec!["--map-root-user".to_owned(), "--net".to_owned(), program];
        all.extend_from_slice(args);
        ProcessTools.run("unshare", &all)
    }
}

struct Platform {
    folder: tempfile::TempDir,
}

impl Platform {
    fn new(tools: &OfflineTools) -> Result<Self> {
        let folder = tempfile::tempdir()?;
        let platform = Self { folder };
        let tree = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/platform-map/tree");
        for repository in ["platform", "orders", "billing", "suite-hub"] {
            copy_dir(&tree.join(repository), &platform.path(repository))?;
            platform.git(repository, &["init", "--quiet", "--initial-branch=main"])?;
            platform.commit(repository)?;
        }
        let packaged = tools.run(
            "helm",
            &[
                "package".to_owned(),
                tree.join("charts/edge-proxy").display().to_string(),
                "--destination".to_owned(),
                platform.path("cache").display().to_string(),
            ],
        )?;
        ensure!(packaged.success, "{}", packaged.stderr);
        fs::rename(
            platform.path("cache/edge-proxy-1.2.3.tgz"),
            platform.path("cache").join(CHART_ARCHIVE),
        )?;
        Ok(platform)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn git(&self, repository: &str, arguments: &[&str]) -> Result<String> {
        let output = Command::new("git")
            .args(["-c", "user.name=map", "-c", "user.email=map@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(arguments)
            .current_dir(self.path(repository))
            .output()
            .context("running git")?;
        ensure!(
            output.status.success(),
            "git {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    /// Commits every change and moves `origin/main` to it, as a fetch would.
    fn commit(&self, repository: &str) -> Result<String> {
        self.git(repository, &["add", "--all"])?;
        self.git(repository, &["commit", "--quiet", "--message", "change"])?;
        self.git(
            repository,
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        )?;
        self.git(repository, &["rev-parse", "HEAD"])
    }

    fn render(&self, tools: &impl Tools, lock: &Lock, revisions: Revisions) -> Result<Rendered> {
        let request = RenderRequest {
            root: self.path("platform"),
            cluster: "clusters/example".to_owned(),
            checkouts: self.folder.path().to_owned(),
            chart_cache: self.path("cache"),
            charts: ChartAccess::Cached,
            lock: lock.clone(),
            revisions,
        };
        render(&request, tools)
    }
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn find<'a>(
    rendered: &'a Rendered,
    kind: &str,
    namespace: &str,
    name: &str,
) -> Result<&'a RenderedObject> {
    rendered
        .objects
        .iter()
        .find(|found| {
            let field = |pointer: &str| found.object.pointer(pointer).and_then(Value::as_str);
            field("/kind") == Some(kind)
                && field("/metadata/namespace") == Some(namespace)
                && field("/metadata/name") == Some(name)
        })
        .with_context(|| format!("{kind} {namespace}/{name} is not rendered"))
}

fn replace(path: &Path, from: &str, to: &str) -> Result<()> {
    let text = fs::read_to_string(path)?;
    ensure!(text.contains(from), "{} has no {from}", path.display());
    fs::write(path, text.replace(from, to))?;
    Ok(())
}

#[test]
fn renders_flux_kustomize_and_helm_without_a_network() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let rendered = platform.render(&tools, &Lock::default(), Revisions::AddMissing)?;
    assert_eq!(rendered.gaps, BTreeSet::from([MISSING_CHART.to_owned()]));

    let proxy = find(&rendered, "Deployment", "edge-proxy", "edge-proxy")?;
    assert_eq!(
        proxy
            .object
            .pointer("/spec/template/spec/containers/0/args"),
        Some(&json!(["--port=8443", "--level=info"]))
    );
    assert_eq!(
        proxy.object.pointer("/spec/template/metadata/labels/tier"),
        Some(&json!("edge"))
    );
    assert_eq!(
        proxy
            .object
            .pointer("/spec/template/spec/containers/0/resources/limits"),
        Some(&json!({"memory": "64Mi"}))
    );
    assert_eq!(proxy.origin.repository, None);
    assert_eq!(proxy.origin.path, "platform");
    assert_eq!(
        proxy.origin.release.as_deref(),
        Some("edge-proxy/edge-proxy")
    );

    let orders = find(&rendered, "Deployment", "orders-testing", "orders")?;
    assert_eq!(
        orders
            .object
            .pointer("/spec/template/spec/containers/0/env/1/value"),
        Some(&json!("https://api.mail.example/v1"))
    );
    assert_eq!(
        orders.origin.repository.as_deref(),
        Some("git.example/acme/orders")
    );
    assert_eq!(orders.origin.path, "deploy/gitops/testing");

    let billing = find(&rendered, "Deployment", "billing-testing", "billing")?;
    assert_eq!(
        billing
            .object
            .pointer("/spec/template/spec/containers/0/env/0/value"),
        Some(&json!("http://suite-hub.suite-hub-testing.svc:8080"))
    );
    find(&rendered, "Service", "suite-hub-testing", "suite-hub")?;
    find(&rendered, "ConfigMap", "suite-hub-testing", "currencies")?;
    Ok(())
}

#[test]
fn a_secret_value_appears_nowhere() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let rendered = platform.render(&tools, &Lock::default(), Revisions::AddMissing)?;
    for name in ["orders-runtime", "orders-webhook", "orders-mail"] {
        find(&rendered, "Secret", "orders-testing", name)?;
    }
    let output = format!("{rendered:?}{}", rendered.lock.to_toml()?);
    assert!(!output.contains(MARKER));
    assert!(!output.contains("ENC["));

    let secret = platform.path("orders/deploy/gitops/testing/runtime-secret.yaml");
    replace(&secret, "stringData:\n", "stringData: ")?;
    platform.commit("orders")?;
    let broken = platform.render(&tools, &Lock::default(), Revisions::AddMissing)?;
    let gap = "flux build failed for Kustomization flux-system/orders (in \
               apps/testing/orders.yaml)";
    assert!(broken.gaps.contains(gap), "{:?}", broken.gaps);
    assert!(!format!("{broken:?}").contains(MARKER));
    Ok(())
}

#[test]
fn a_push_to_an_app_changes_nothing_until_the_lock_moves() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let unlocked = platform.render(&tools, &Lock::default(), Revisions::Locked)?;
    assert!(
        unlocked.gaps.contains(
            "Kustomization flux-system/orders: git.example/acme/orders at refs/heads/main is not \
             locked (in apps/testing/orders.yaml)"
        ),
        "{:?}",
        unlocked.gaps
    );

    let first = platform.render(&tools, &Lock::default(), Revisions::AddMissing)?;
    let lock = Lock::from_toml(&first.lock.to_toml()?)?;
    let manifest = platform.path("billing/deploy/gitops/testing/app.yaml");
    replace(&manifest, "BILLING__HUB__URL", "BILLING__PEER__URL")?;
    let pushed = platform.commit("billing")?;
    for revisions in [Revisions::Locked, Revisions::AddMissing] {
        let again = platform.render(&tools, &lock, revisions)?;
        assert_eq!(again.objects, first.objects);
        assert_eq!(again.gaps, first.gaps);
        assert_eq!(again.lock, first.lock);
    }

    let moved = platform.render(&tools, &lock, Revisions::Newest)?;
    let billing = find(&moved, "Deployment", "billing-testing", "billing")?;
    assert_eq!(
        billing
            .object
            .pointer("/spec/template/spec/containers/0/env/0/name"),
        Some(&json!("BILLING__PEER__URL"))
    );
    assert_eq!(
        moved
            .lock
            .revision("git.example/acme/billing", "refs/heads/main"),
        Some(pushed.as_str())
    );
    Ok(())
}

#[test]
fn a_missing_checkout_is_a_gap_and_keeps_its_revision() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let first = platform.render(&tools, &Lock::default(), Revisions::AddMissing)?;
    fs::remove_dir_all(platform.path("billing"))?;
    let rendered = platform.render(&tools, &first.lock, Revisions::Newest)?;
    assert!(
        rendered.gaps.contains(
            "Kustomization flux-system/billing: git.example/acme/billing has no local checkout \
             (in apps/testing/billing.yaml)"
        ),
        "{:?}",
        rendered.gaps
    );
    assert_eq!(rendered.lock, first.lock);
    find(&rendered, "Deployment", "orders-testing", "orders")?;
    Ok(())
}

#[test]
fn a_cluster_that_flux_bootstrap_has_not_touched_renders() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let cluster = platform.path("platform/clusters/example");
    fs::remove_dir_all(cluster.join("flux-system"))?;
    replace(&cluster.join("apps.yaml"), "${environment}", "testing")?;
    let rendered = platform.render(&tools, &Lock::default(), Revisions::AddMissing)?;
    assert_eq!(rendered.gaps, BTreeSet::from([MISSING_CHART.to_owned()]));
    find(&rendered, "Deployment", "orders-testing", "orders")?;
    Ok(())
}

fn calls(rendered: &Rendered) -> Result<Graph> {
    direct_calls(rendered, &MapConfig::built_in()?, "example")
}

fn requests(rendered: &Rendered) -> Result<Graph> {
    custom_resources(rendered, &MapConfig::built_in()?, "example")
}

/// Every pair of nodes with a call that the configuration states.
fn configured(graph: &Graph) -> BTreeSet<(String, String)> {
    let is_address = |edge: &&Edge| {
        edge.evidence
            .iter()
            .any(|evidence| evidence.kind == EvidenceType::Address)
    };
    graph
        .edges()
        .filter(is_address)
        .map(|edge| (edge.from.to_string(), edge.to.to_string()))
        .collect()
}

fn pair(from: &str, to: &str) -> (String, String) {
    (from.to_owned(), to.to_owned())
}

#[test]
fn a_changed_address_is_one_new_arrow_and_a_redirect_is_none() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let before = calls(&platform.render(&tools, &Lock::default(), Revisions::AddMissing)?)?;
    assert_eq!(
        configured(&before),
        BTreeSet::from([
            pair("app/billing", "app/suite-hub"),
            pair("app/orders", "app/suite-hub"),
            pair("app/orders", "external/example-mail"),
        ])
    );

    let release = platform.path("orders/deploy/gitops/testing/release.yaml");
    replace(
        &release,
        "https://billing.example/return",
        "https://billing.example/elsewhere",
    )?;
    platform.commit("orders")?;
    let redirected = calls(&platform.render(&tools, &Lock::default(), Revisions::Newest)?)?;
    assert_eq!(redirected.to_json()?, before.to_json()?);

    replace(
        &release,
        "ORDERS__HUB__URL: http://suite-hub.suite-hub-testing.svc:8080",
        "ORDERS__HUB__URL: http://billing.billing-testing.svc:8080",
    )?;
    platform.commit("orders")?;
    let after = calls(&platform.render(&tools, &Lock::default(), Revisions::Newest)?)?;
    let (before, after) = (configured(&before), configured(&after));
    let new: Vec<_> = after.difference(&before).collect();
    assert_eq!(new, [&pair("app/orders", "app/billing")]);
    Ok(())
}

#[test]
fn an_inventory_adds_what_no_manifest_says_and_never_guesses() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let graph = calls(&platform.render(&tools, &Lock::default(), Revisions::AddMissing)?)?;
    let events: Vec<_> = graph
        .edges()
        .filter(|edge| edge.kind == EdgeKind::Event)
        .map(|edge| (edge.from.to_string(), edge.to.to_string()))
        .collect();
    assert_eq!(
        events,
        [
            pair("app/suite-hub", "app/billing"),
            pair("app/suite-hub", "app/orders")
        ]
    );
    let gaps: Vec<&str> = graph.gaps().collect();
    for part in [
        "app/billing: [egress.hub] names no `apps`",
        "app/billing: a process outside the chart of the app calls [egress.reports]",
    ] {
        assert!(
            gaps.iter().any(|gap| gap.contains(part)),
            "{part}: {gaps:?}"
        );
    }
    let mail: Vec<_> = graph
        .edges()
        .filter(|edge| edge.external.is_some())
        .map(|edge| (edge.from.to_string(), edge.to.to_string(), edge.port))
        .collect();
    assert_eq!(
        mail,
        [
            (
                "app/orders".to_owned(),
                "external/example-mail".to_owned(),
                Some(443)
            ),
            (
                "external/example-mail".to_owned(),
                "app/orders".to_owned(),
                None
            ),
        ]
    );
    Ok(())
}

#[test]
fn the_name_of_a_job_and_a_secret_value_never_reach_the_graph() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let mut rendered = platform.render(&tools, &Lock::default(), Revisions::AddMissing)?;
    let both = |rendered: &Rendered| -> Result<String> {
        Ok(calls(rendered)?.to_json()? + &requests(rendered)?.to_json()?)
    };
    let first = both(&rendered)?;
    assert!(first.contains("--source"));
    assert!(!first.contains(MARKER));
    assert!(!first.contains("ENC["));

    let job = rendered
        .objects
        .iter_mut()
        .find(|found| found.object.pointer("/kind") == Some(&json!("Job")))
        .and_then(|found| found.object.pointer_mut("/metadata/name"))
        .context("no Job is rendered")?;
    *job = json!("orders-import-1700000000");
    assert_eq!(both(&rendered)?, first);
    Ok(())
}

#[test]
fn a_certificate_leads_to_its_authority_and_a_self_signed_one_to_nobody() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let mut rendered = platform.render(&tools, &Lock::default(), Revisions::AddMissing)?;
    let graph = requests(&rendered)?;
    let certificates = "cert-manager.io/Certificate";
    let askers: Vec<_> = graph
        .edges()
        .filter(|edge| edge.via.contains(certificates))
        .map(|edge| (edge.from.to_string(), edge.to.to_string()))
        .collect();
    assert_eq!(
        askers,
        [
            pair("app/orders", "platform/cert-manager"),
            pair("app/suite-hub", "platform/cert-manager"),
            pair("platform/edge-proxy", "platform/cert-manager"),
        ]
    );
    let mut outside: Vec<_> = graph
        .edges()
        .filter(|edge| edge.from.to_string() == "platform/cert-manager")
        .map(|edge| {
            let hosts = edge.external.iter().flat_map(|call| call.hosts.clone());
            let owners = edge.on_behalf_of.iter().map(ToString::to_string);
            (hosts.collect::<Vec<_>>(), owners.collect::<Vec<_>>())
        })
        .collect();
    outside.sort();
    let owners = ["app/orders".to_owned(), "platform/edge-proxy".to_owned()];
    assert_eq!(
        outside,
        ["acme.ca.example", "api.cloudflare.com"]
            .map(|host| (vec![host.to_owned()], owners.to_vec()))
    );

    rendered.objects.reverse();
    assert_eq!(requests(&rendered)?.to_json()?, graph.to_json()?);
    Ok(())
}

#[test]
fn an_unknown_kind_fails_and_names_its_file() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    fs::write(
        platform.path("platform/platform/widget.yaml"),
        format!(
            "apiVersion: widgets.example/v1\nkind: Widget\nmetadata: {{name: main, namespace: \
             edge-proxy}}\nspec: {{token: {MARKER}}}\n"
        ),
    )?;
    let rendered = platform.render(&tools, &Lock::default(), Revisions::AddMissing)?;
    let error = requests(&rendered)
        .err()
        .context("the kind counts as known")?;
    let text = format!("{error:?}");
    assert!(
        text.contains("widgets.example/Widget: Widget/edge-proxy/main in platform/widget.yaml"),
        "{text}"
    );
    assert!(!text.contains(MARKER));

    let known = MapConfig::from_toml(
        "[kinds.\"widgets.example/Widget\"]\nreaders = [\"cert-manager/widgets\"]\nrole = \
         \"request\"\n",
    )?;
    let graph = custom_resources(&rendered, &known, "example")?;
    assert!(
        graph
            .edges()
            .any(|edge| edge.via.contains("widgets.example/Widget"))
    );
    Ok(())
}

/// Runs the command on the platform and returns its report and whether the check failed.
fn architecture(
    platform: &Platform,
    tools: &OfflineTools,
    mode: Mode,
) -> Result<(Vec<String>, bool)> {
    let root = platform.path("platform");
    let request = MapRequest {
        root: root.clone(),
        cluster: None,
        checkouts: None,
        chart_cache: platform.path("cache"),
        charts: ChartAccess::Cached,
        mode,
    };
    run(&draw(&request, tools)?, &root, mode)
}

#[test]
fn a_changed_peer_address_fails_the_check_and_names_one_new_arrow() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let (lines, failed) = architecture(&platform, &tools, Mode::Check)?;
    assert!(failed);
    assert!(
        lines.contains(&format!("{PAGE_PATH} is missing")),
        "{lines:?}"
    );

    architecture(&platform, &tools, Mode::Write)?;
    let current = (vec![format!("{PAGE_PATH} is current")], false);
    assert_eq!(architecture(&platform, &tools, Mode::Check)?, current);

    let release = platform.path("orders/deploy/gitops/testing/release.yaml");
    replace(
        &release,
        "ORDERS__HUB__URL: http://suite-hub.suite-hub-testing.svc:8080",
        "ORDERS__HUB__URL: http://billing.billing-testing.svc:8080",
    )?;
    let revision = platform.commit("orders")?;
    assert_eq!(architecture(&platform, &tools, Mode::Check)?, current);

    let lock = platform.path("platform/platform-map.lock");
    let text = fs::read_to_string(&lock)?;
    let old = platform.git("orders", &["rev-parse", "HEAD~1"])?;
    fs::write(&lock, text.replace(&old, &revision))?;
    let (lines, failed) = architecture(&platform, &tools, Mode::Check)?;
    assert!(failed);
    let moved: Vec<_> = lines
        .iter()
        .filter(|line| line.starts_with("new arrow") || line.starts_with("arrow gone"))
        .collect();
    assert_eq!(moved, ["new arrow: app/orders -> app/billing (http)"]);

    architecture(&platform, &tools, Mode::Update)?;
    assert_eq!(architecture(&platform, &tools, Mode::Check)?, current);
    Ok(())
}

#[test]
fn the_page_lists_gaps_with_files_and_holds_no_secret_value() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let (lines, _) = architecture(&platform, &tools, Mode::Write)?;
    let page = fs::read_to_string(platform.path("platform").join(PAGE_PATH))?;
    let json = fs::read_to_string(platform.path("platform").join(JSON_PATH))?;
    assert!(page.contains(MISSING_CHART), "{page}");
    assert!(page.contains("```mermaid"));
    for text in [&page, &json, &lines.join("\n")] {
        assert!(!text.contains(MARKER));
        assert!(!text.contains("ENC["));
    }
    Ok(())
}

#[test]
fn a_job_with_the_time_in_its_name_leaves_the_map_current() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let job = |time: &str| {
        fs::write(
            platform.path("platform/platform/job.yaml"),
            format!(
                "apiVersion: batch/v1\nkind: Job\nmetadata: {{name: warm-up-{time}, namespace: \
                 edge-proxy}}\nspec: {{template: {{spec: {{containers: [{{name: warm-up, image: \
                 registry.example/warm-up, env: [{{name: TARGET_URL, value: \
                 \"http://suite-hub.suite-hub-testing.svc:8080\"}}]}}]}}}}}}\n"
            ),
        )
    };
    job("1700000000")?;
    architecture(&platform, &tools, Mode::Write)?;
    let json = fs::read_to_string(platform.path("platform").join(JSON_PATH))?;
    assert!(json.contains("TARGET_URL") && !json.contains("1700000000"));
    job("1700003600")?;
    let (lines, failed) = architecture(&platform, &tools, Mode::Check)?;
    assert!(!failed, "{lines:?}");
    Ok(())
}

/// Prometheus behind kubectl, with one proven call from orders to the hub.
struct RecordedPrometheus;

impl Tools for RecordedPrometheus {
    fn run(&self, _program: &str, args: &[String]) -> Result<ToolOutput> {
        let query = args.last().context("a query")?;
        let series = if query.contains("kube_namespace_labels") {
            json!([
                {"metric": {"namespace": "orders-testing"}},
                {"metric": {"namespace": "billing-testing"}},
                {"metric": {"namespace": "suite-hub-testing"}},
            ])
        } else if query.contains("service_graph_edge_last_seen") {
            json!([{"metric": {
                "client": "orders-testing/orders",
                "server": "suite-hub-testing/suite-hub",
            }}])
        } else {
            json!([])
        };
        Ok(ToolOutput {
            success: true,
            stdout: json!({"status": "success", "data": {"result": series}}).to_string(),
            stderr: String::new(),
        })
    }
}

#[test]
fn an_observed_call_turns_solid_and_the_others_stay_dotted() -> Result<()> {
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let root = platform.path("platform");
    architecture(&platform, &tools, Mode::Write)?;
    let before = fs::read_to_string(root.join(PAGE_PATH))?;
    assert!(!before.contains(" --> "), "{before}");

    let kubeconfig = platform.path("cluster.yaml");
    fs::write(&kubeconfig, "")?;
    let request = ObserveRequest {
        root: root.clone(),
        kubeconfig,
    };
    observe(&request, &RecordedPrometheus)?;
    let first = fs::read_to_string(root.join(OBSERVED_PATH))?;
    let (_, is_stale) = architecture(&platform, &tools, Mode::Check)?;
    assert!(is_stale);
    architecture(&platform, &tools, Mode::Write)?;
    let page = fs::read_to_string(root.join(PAGE_PATH))?;
    assert!(page.contains("app_orders --> app_suite_hub"), "{page}");
    assert!(page.contains("app_billing -.-> app_suite_hub"), "{page}");

    observe(&request, &RecordedPrometheus)?;
    assert_eq!(fs::read_to_string(root.join(OBSERVED_PATH))?, first);
    let (lines, is_stale) = architecture(&platform, &tools, Mode::Check)?;
    assert!(!is_stale, "{lines:?}");
    Ok(())
}

#[test]
fn the_check_names_a_destinations_rule_older_than_the_inventories() -> Result<()> {
    const RULE: &str = "platform/declared-destinations.yaml";
    let tools = OfflineTools::new()?;
    let platform = Platform::new(&tools)?;
    let root = platform.path("platform");
    architecture(&platform, &tools, Mode::Write)?;
    assert!(!root.join(RULE).exists());

    let config = root.join("platform-map.toml");
    fs::write(&config, format!("destinations_rule = \"{RULE}\"\n"))?;
    let (lines, failed) = architecture(&platform, &tools, Mode::Check)?;
    assert!(
        failed && lines.contains(&format!("{RULE} is missing")),
        "{lines:?}"
    );
    architecture(&platform, &tools, Mode::Write)?;
    let rule = fs::read_to_string(root.join(RULE))?;
    assert!(rule.contains("destination: mail"), "{rule}");
    let (lines, failed) = architecture(&platform, &tools, Mode::Check)?;
    assert!(!failed, "{lines:?}");

    let inventory = platform.path("orders/data-inventory.toml");
    replace(&inventory, "[egress.mail]", "[egress.receipts]")?;
    platform.commit("orders")?;
    architecture(&platform, &tools, Mode::Update)?;
    let fresh = fs::read_to_string(root.join(RULE))?;
    assert!(fresh.contains("destination: receipts") && !fresh.contains("destination: mail"));
    fs::write(root.join(RULE), rule)?;
    let (lines, failed) = architecture(&platform, &tools, Mode::Check)?;
    assert!(failed);
    assert_eq!(
        lines,
        [
            format!("{RULE} is stale"),
            "run `baukit platform architecture --write` and commit the files".to_owned(),
        ]
    );
    Ok(())
}
