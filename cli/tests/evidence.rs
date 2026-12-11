use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use baukit_cli::evidence::{
    BUNDLE_SUFFIX, EvidenceRequest, Kind, MANIFEST_SCHEMA, ReleaseAssets, Signer, collect,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

const RELEASE: &str = "v1.4.0";
const RECORD: &str =
    r#"{"schema": "baukit.continuity-result/v1", "suite": "restore-test-cronjob", "passed": true}"#;

struct FakeAssets {
    files: Vec<(&'static str, &'static str)>,
    asked: RefCell<Vec<String>>,
}

impl ReleaseAssets for FakeAssets {
    fn download(&self, release: &str, into: &Path) -> Result<()> {
        self.asked.borrow_mut().push(release.to_owned());
        for (name, text) in &self.files {
            fs::write(into.join(name), text)?;
        }
        Ok(())
    }
}

/// Signs by writing the SHA-256 of the file, so a changed file or bundle fails verification.
struct FakeSigner;

fn digest(path: &Path) -> Result<String> {
    Ok(Sha256::digest(fs::read(path)?)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

impl Signer for FakeSigner {
    fn sign(&self, file: &Path, bundle: &Path) -> Result<()> {
        fs::write(bundle, digest(file)?)?;
        Ok(())
    }

    fn verify(&self, file: &Path, bundle: &Path) -> Result<()> {
        if fs::read_to_string(bundle)? != digest(file)? {
            bail!("signature mismatch for {}", file.display());
        }
        Ok(())
    }
}

fn release_assets() -> FakeAssets {
    FakeAssets {
        files: vec![
            ("api.cdx.json", r#"{"bomFormat": "CycloneDX"}"#),
            ("api.openvex.json", r#"{"statements": []}"#),
            ("api.slsa.json", r#"{"buildDefinition": {}}"#),
        ],
        asked: RefCell::new(Vec::new()),
    }
}

struct Product {
    directory: tempfile::TempDir,
}

impl Product {
    fn new() -> Result<Self> {
        let product = Self {
            directory: tempfile::tempdir()?,
        };
        product.write(".ci-gate/timings.txt", "rust-fmt 1\n")?;
        product.write(".ci-gate/policy-reports/backend.json", r#"{"results": []}"#)?;
        product.write_signed_record("restore-test-cronjob.json", RECORD)?;
        product.git(&["init", "-q"])?;
        product.commit("release")?;
        product.git(&["tag", "-a", "-m", "release", RELEASE])?;
        Ok(product)
    }

    fn git(&self, args: &[&str]) -> Result<()> {
        let status = Command::new("git")
            .arg("-C")
            .arg(self.root())
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args(["-c", "commit.gpgSign=false", "-c", "tag.gpgSign=false"])
            .args(args)
            .status()?;
        if !status.success() {
            bail!("git {args:?} failed");
        }
        Ok(())
    }

    fn commit(&self, message: &str) -> Result<()> {
        self.git(&["commit", "-q", "--allow-empty", "-m", message])
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn write(&self, relative: &str, text: &str) -> Result<PathBuf> {
        let path = self.root().join(relative);
        fs::create_dir_all(path.parent().context("no parent")?)?;
        fs::write(&path, text)?;
        Ok(path)
    }

    fn write_signed_record(&self, name: &str, text: &str) -> Result<()> {
        let record = self.write(&format!(".ci-gate/platform-e2e/continuity/{name}"), text)?;
        let bundle = PathBuf::from(format!("{}{BUNDLE_SUFFIX}", record.display()));
        FakeSigner.sign(&record, &bundle)
    }

    fn request(&self) -> EvidenceRequest {
        EvidenceRequest {
            root: self.root().to_path_buf(),
            release: RELEASE.to_owned(),
            out: self.root().join("out"),
            attestations: Vec::new(),
            gate_dir: ".ci-gate".into(),
            policy_reports: ".ci-gate/policy-reports".into(),
            restore_drills: ".ci-gate/platform-e2e/continuity".into(),
            allow_missing: Vec::new(),
        }
    }
}

fn extract(archive: &Path) -> Result<PathBuf> {
    let into = archive.with_extension("extracted");
    fs::create_dir_all(&into)?;
    let status = Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(&into)
        .status()?;
    if !status.success() {
        bail!("tar could not extract {}", archive.display());
    }
    Ok(into.join(format!("baukit-evidence-{RELEASE}")))
}

#[test]
fn a_complete_release_becomes_one_signed_archive_with_a_manifest() -> Result<()> {
    let product = Product::new()?;
    let assets = release_assets();
    let report = collect(&product.request(), &assets, &FakeSigner)?;

    assert_eq!(*assets.asked.borrow(), vec![RELEASE.to_owned()]);
    FakeSigner.verify(&report.archive, &report.signature)?;
    let bundle = extract(&report.archive)?;
    let manifest: Value = serde_json::from_str(&fs::read_to_string(bundle.join("manifest.json"))?)?;
    assert_eq!(manifest["schema"], MANIFEST_SCHEMA);
    assert_eq!(manifest["release"], RELEASE);
    assert_eq!(manifest["missing"], Value::Array(Vec::new()));

    let files = manifest["files"].as_array().context("files")?;
    let mut paths = Vec::new();
    for file in files {
        let path = file["path"].as_str().context("path")?;
        assert_eq!(file["sha256"], digest(&bundle.join(path))?, "{path}");
        paths.push(path);
    }
    assert_eq!(
        paths,
        [
            "controls/component-definition.json",
            "controls/control-matrix.md",
            "gate/timings.txt",
            "policy-reports/backend.json",
            "provenance/api.slsa.json",
            "restore-drills/restore-test-cronjob.json",
            "restore-drills/restore-test-cronjob.json.sigstore.json",
            "sbom/api.cdx.json",
            "vex/api.openvex.json",
        ]
    );
    assert_eq!(
        fs::read_to_string(bundle.join("restore-drills/restore-test-cronjob.json"))?,
        RECORD
    );
    assert!(fs::read_to_string(bundle.join("controls/control-matrix.md"))?.contains("SOC 2"));
    let kinds: Vec<&str> = files
        .iter()
        .filter_map(|file| file["kind"].as_str())
        .collect();
    for kind in [
        "sbom",
        "vex",
        "provenance",
        "gate-summary",
        "policy-report",
        "restore-drill",
        "control-matrix",
    ] {
        assert!(kinds.contains(&kind), "{kind}");
    }
    Ok(())
}

#[test]
fn the_committed_architecture_description_joins_the_controls() -> Result<()> {
    let product = Product::new()?;
    product.write("docs/architecture.md", "# Architecture of shop\n")?;
    let report = collect(&product.request(), &release_assets(), &FakeSigner)?;
    let bundle = extract(&report.archive)?;
    assert_eq!(
        fs::read_to_string(bundle.join("controls/architecture.md"))?,
        "# Architecture of shop\n"
    );
    Ok(())
}

#[test]
fn local_attestations_join_the_release_assets() -> Result<()> {
    let product = Product::new()?;
    product.write("attest/web.cdx.json", "{}")?;
    product.write("attest/README.md", "not evidence")?;
    let mut request = product.request();
    request.attestations = vec!["attest".into()];
    let report = collect(&request, &release_assets(), &FakeSigner)?;
    let bundle = extract(&report.archive)?;
    assert!(bundle.join("sbom/web.cdx.json").is_file());
    assert!(!bundle.join("sbom/README.md").exists());
    Ok(())
}

#[test]
fn a_missing_category_fails_unless_allowed_and_is_then_recorded() -> Result<()> {
    let product = Product::new()?;
    fs::remove_dir_all(product.root().join(".ci-gate/policy-reports"))?;
    let error = collect(&product.request(), &release_assets(), &FakeSigner)
        .err()
        .context("a missing policy report must fail")?;
    assert!(error.to_string().contains("policy-reports"), "{error}");

    let mut request = product.request();
    request.allow_missing = vec![Kind::PolicyReport];
    let report = collect(&request, &release_assets(), &FakeSigner)?;
    let manifest: Value = serde_json::from_str(&fs::read_to_string(
        extract(&report.archive)?.join("manifest.json"),
    )?)?;
    assert_eq!(manifest["missing"], serde_json::json!(["policy-report"]));
    Ok(())
}

#[test]
fn release_assets_without_attestations_leave_sbom_vex_and_provenance_missing() -> Result<()> {
    let product = Product::new()?;
    let assets = FakeAssets {
        files: Vec::new(),
        asked: RefCell::new(Vec::new()),
    };
    let error = collect(&product.request(), &assets, &FakeSigner)
        .err()
        .context("no attestations must fail")?;
    assert!(
        error.to_string().contains("sbom, vex, provenance"),
        "{error}"
    );
    Ok(())
}

#[test]
fn an_unsigned_restore_drill_record_fails() -> Result<()> {
    let product = Product::new()?;
    product.write(
        ".ci-gate/platform-e2e/continuity/backup-restore.json",
        RECORD,
    )?;
    let error = collect(&product.request(), &release_assets(), &FakeSigner)
        .err()
        .context("an unsigned record must fail")?;
    assert!(error.to_string().contains("has no signature"), "{error}");
    Ok(())
}

#[test]
fn a_record_changed_after_signing_fails() -> Result<()> {
    let product = Product::new()?;
    product.write(
        ".ci-gate/platform-e2e/continuity/restore-test-cronjob.json",
        &RECORD.replace("true", "false"),
    )?;
    let error = collect(&product.request(), &release_assets(), &FakeSigner)
        .err()
        .context("a changed record must fail")?;
    assert!(
        format!("{error:#}").contains("signature mismatch"),
        "{error:#}"
    );
    Ok(())
}

#[test]
fn a_record_of_another_schema_fails() -> Result<()> {
    let product = Product::new()?;
    product.write_signed_record("other.json", r#"{"schema": "something/v1"}"#)?;
    let error = collect(&product.request(), &release_assets(), &FakeSigner)
        .err()
        .context("a foreign record must fail")?;
    assert!(
        error.to_string().contains("baukit.continuity-result/v1"),
        "{error}"
    );
    Ok(())
}

#[test]
fn a_release_name_with_a_path_separator_fails_before_any_download() -> Result<()> {
    let product = Product::new()?;
    let assets = release_assets();
    let mut request = product.request();
    request.release = "../v1".to_owned();
    assert!(collect(&request, &assets, &FakeSigner).is_err());
    assert!(assets.asked.borrow().is_empty());
    Ok(())
}

fn refusal(product: &Product) -> Result<String> {
    let assets = release_assets();
    let error = collect(&product.request(), &assets, &FakeSigner)
        .err()
        .context("the checkout must be refused")?;
    assert!(assets.asked.borrow().is_empty());
    assert!(!product.root().join("out").exists());
    Ok(format!("{error:#}"))
}

#[test]
fn a_checkout_past_the_tagged_commit_fails_until_the_tag_is_checked_out() -> Result<()> {
    let product = Product::new()?;
    product.commit("after the release")?;
    let error = refusal(&product)?;
    assert!(error.contains("git checkout v1.4.0"), "{error}");

    product.git(&["checkout", "-q", RELEASE])?;
    collect(&product.request(), &release_assets(), &FakeSigner)?;
    Ok(())
}

#[test]
fn a_tag_missing_from_the_checkout_fails_and_names_the_fetch_command() -> Result<()> {
    let product = Product::new()?;
    product.git(&["tag", "-d", RELEASE])?;
    product.git(&["branch", RELEASE])?;
    let error = refusal(&product)?;
    assert!(error.contains("git fetch origin tag v1.4.0"), "{error}");
    Ok(())
}
