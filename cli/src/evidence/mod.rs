//! `baukit evidence`: one signed archive of the audit evidence of a release.

mod checkout;
mod ports;
mod tar;

use std::{
    collections::BTreeMap,
    fmt, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use ports::{ASSET_PATTERNS, CosignSigner, GhReleaseAssets, ReleaseAssets, Signer};

use crate::{
    architecture::ARCHITECTURE_PATH,
    compliance::{documents, oscal, render_catalog},
};

pub const MANIFEST_SCHEMA: &str = "baukit.evidence-bundle/v1";
pub const CONTINUITY_SCHEMA: &str = "baukit.continuity-result/v1";
pub const BUNDLE_SUFFIX: &str = ".sigstore.json";
const ARCHITECTURE_FILE: &str = "architecture.md";

/// A category of evidence the bundle must hold.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Sbom,
    Vex,
    Provenance,
    GateSummary,
    PolicyReport,
    RestoreDrill,
    ControlMatrix,
}

impl Kind {
    const ALL: [Self; 7] = [
        Self::Sbom,
        Self::Vex,
        Self::Provenance,
        Self::GateSummary,
        Self::PolicyReport,
        Self::RestoreDrill,
        Self::ControlMatrix,
    ];

    const fn directory(self) -> &'static str {
        match self {
            Self::Sbom => "sbom",
            Self::Vex => "vex",
            Self::Provenance => "provenance",
            Self::GateSummary => "gate",
            Self::PolicyReport => "policy-reports",
            Self::RestoreDrill => "restore-drills",
            Self::ControlMatrix => "controls",
        }
    }

    fn of_attestation(name: &str) -> Option<Self> {
        let suffix = |suffixes: &[&str]| suffixes.iter().any(|suffix| name.ends_with(suffix));
        if suffix(&[".cdx.json", ".spdx.json"]) {
            Some(Self::Sbom)
        } else if suffix(&[".openvex.json", ".vex.json"]) {
            Some(Self::Vex)
        } else if suffix(&[".slsa.json", ".provenance.json", ".intoto.jsonl"]) {
            Some(Self::Provenance)
        } else {
            None
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.directory())
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Source {
    ReleaseAsset,
    Local,
    Rendered,
}

#[derive(Debug)]
pub struct EvidenceRequest {
    /// Repository root; relative paths below resolve against it.
    pub root: PathBuf,
    pub release: String,
    pub out: PathBuf,
    /// Extra directories holding SBOM, VEX or provenance files.
    pub attestations: Vec<PathBuf>,
    /// Gate log directory with `timings.txt`.
    pub gate_dir: PathBuf,
    /// Directory of `*.json` policy reports.
    pub policy_reports: PathBuf,
    /// Directory of signed continuity records from the restore drills.
    pub restore_drills: PathBuf,
    /// Categories the bundle may lack; each is listed under `missing` in the manifest.
    pub allow_missing: Vec<Kind>,
}

#[derive(Debug)]
pub struct EvidenceReport {
    pub archive: PathBuf,
    pub signature: PathBuf,
    pub lines: Vec<String>,
}

struct Entry {
    path: String,
    kind: Kind,
    source: Source,
    contents: Vec<u8>,
}

#[derive(Serialize)]
struct ManifestFile<'a> {
    path: &'a str,
    kind: Kind,
    source: Source,
    sha256: String,
}

#[derive(Serialize)]
struct BundleManifest<'a> {
    schema: &'a str,
    release: &'a str,
    files: Vec<ManifestFile<'a>>,
    missing: Vec<Kind>,
}

/// Collects the evidence of `request.release` into `<out>/baukit-evidence-<release>.tar`, signs
/// it into `<archive>.sigstore.json` and verifies that signature.
///
/// # Errors
///
/// Fails on an invalid release name, a checkout whose HEAD is not the tagged commit, a category that is missing and not allowed to be, a restore
/// drill record without a valid signature, or a download, signing or write failure.
pub fn collect(
    request: &EvidenceRequest,
    assets: &impl ReleaseAssets,
    signer: &impl Signer,
) -> Result<EvidenceReport> {
    validate_release(&request.release)?;
    checkout::require_release(&request.root, &request.release)?;
    let work = tempfile::tempdir().context("creating the evidence work directory")?;
    let downloaded = work.path().join("assets");
    fs::create_dir_all(&downloaded)?;
    assets.download(&request.release, &downloaded)?;

    let mut entries = attestations(&downloaded, Source::ReleaseAsset)?;
    for directory in &request.attestations {
        entries.extend(attestations(&request.root.join(directory), Source::Local)?);
    }
    entries.extend(gate_summary(&request.root.join(&request.gate_dir))?);
    entries.extend(policy_reports(&request.root.join(&request.policy_reports))?);
    entries.extend(restore_drills(
        &request.root.join(&request.restore_drills),
        signer,
    )?);
    entries.extend(control_matrix(&request.root)?);

    let missing = missing_kinds(&entries);
    let refused: Vec<String> = missing
        .iter()
        .filter(|kind| !request.allow_missing.contains(kind))
        .map(ToString::to_string)
        .collect();
    if !refused.is_empty() {
        bail!(
            "evidence for {} lacks: {}; produce it or pass --allow-missing for each",
            request.release,
            refused.join(", ")
        );
    }

    let name = format!("baukit-evidence-{}", request.release);
    let archived = archive_entries(&name, &request.release, entries, missing.clone())?;
    fs::create_dir_all(&request.out)
        .with_context(|| format!("creating {}", request.out.display()))?;
    let archive = request.out.join(format!("{name}.tar"));
    let mut bytes = Vec::new();
    tar::write(&mut bytes, &archived)?;
    fs::write(&archive, &bytes).with_context(|| format!("writing {}", archive.display()))?;
    let signature = request.out.join(format!("{name}.tar{BUNDLE_SUFFIX}"));
    signer.sign(&archive, &signature)?;
    signer.verify(&archive, &signature)?;

    let mut lines = vec![format!(
        "evidence: {} files for {}",
        archived.len(),
        request.release
    )];
    lines.extend(
        missing
            .iter()
            .map(|kind| format!("evidence: allowed missing {kind}")),
    );
    lines.push(format!("evidence: wrote {}", archive.display()));
    lines.push(format!("evidence: signed {}", signature.display()));
    Ok(EvidenceReport {
        archive,
        signature,
        lines,
    })
}

fn validate_release(release: &str) -> Result<()> {
    let valid = !release.is_empty()
        && !release.starts_with('.')
        && release
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
    if !valid {
        bail!("release `{release}` must be a tag of letters, digits, `.`, `-` and `_`");
    }
    Ok(())
}

fn files_in(directory: &Path) -> Result<Vec<(String, PathBuf)>> {
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in
        fs::read_dir(directory).with_context(|| format!("reading {}", directory.display()))?
    {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if path.is_file() {
            files.push((name.to_owned(), path.clone()));
        }
    }
    files.sort();
    Ok(files)
}

fn entry(kind: Kind, source: Source, name: &str, path: &Path) -> Result<Entry> {
    Ok(Entry {
        path: format!("{}/{name}", kind.directory()),
        kind,
        source,
        contents: fs::read(path).with_context(|| format!("reading {}", path.display()))?,
    })
}

fn attestations(directory: &Path, source: Source) -> Result<Vec<Entry>> {
    files_in(directory)?
        .into_iter()
        .filter_map(|(name, path)| Kind::of_attestation(&name).map(|kind| (kind, name, path)))
        .map(|(kind, name, path)| entry(kind, source, &name, &path))
        .collect()
}

fn gate_summary(gate_dir: &Path) -> Result<Vec<Entry>> {
    let timings = gate_dir.join("timings.txt");
    if !timings.is_file() {
        return Ok(Vec::new());
    }
    Ok(vec![entry(
        Kind::GateSummary,
        Source::Local,
        "timings.txt",
        &timings,
    )?])
}

fn policy_reports(directory: &Path) -> Result<Vec<Entry>> {
    files_in(directory)?
        .into_iter()
        .filter(|(name, _)| name.ends_with(".json"))
        .map(|(name, path)| entry(Kind::PolicyReport, Source::Local, &name, &path))
        .collect()
}

fn restore_drills(directory: &Path, signer: &impl Signer) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for (name, path) in files_in(directory)? {
        if !name.ends_with(".json") || name.ends_with(BUNDLE_SUFFIX) {
            continue;
        }
        check_record(&path)?;
        let bundle_name = format!("{name}{BUNDLE_SUFFIX}");
        let bundle = directory.join(&bundle_name);
        if !bundle.is_file() {
            bail!(
                "restore drill record {} has no signature {bundle_name}",
                path.display()
            );
        }
        signer
            .verify(&path, &bundle)
            .with_context(|| format!("verifying restore drill record {}", path.display()))?;
        entries.push(entry(Kind::RestoreDrill, Source::Local, &name, &path)?);
        entries.push(entry(
            Kind::RestoreDrill,
            Source::Local,
            &bundle_name,
            &bundle,
        )?);
    }
    Ok(entries)
}

fn check_record(path: &Path) -> Result<()> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let record: Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    if record.get("schema").and_then(Value::as_str) != Some(CONTINUITY_SCHEMA) {
        bail!("{} is not a {CONTINUITY_SCHEMA} record", path.display());
    }
    Ok(())
}

fn control_matrix(root: &Path) -> Result<Vec<Entry>> {
    let catalog = render_catalog(root)?;
    let rendered = |name: &str, text: String| Entry {
        path: format!("{}/{name}", Kind::ControlMatrix.directory()),
        kind: Kind::ControlMatrix,
        source: Source::Rendered,
        contents: text.into_bytes(),
    };
    let mut entries = vec![
        rendered("control-matrix.md", documents::control_matrix(&catalog)?),
        rendered("component-definition.json", oscal::render(&catalog)?),
    ];
    let architecture = root.join(ARCHITECTURE_PATH);
    if architecture.is_file() {
        entries.push(entry(
            Kind::ControlMatrix,
            Source::Local,
            ARCHITECTURE_FILE,
            &architecture,
        )?);
    }
    Ok(entries)
}

fn missing_kinds(entries: &[Entry]) -> Vec<Kind> {
    Kind::ALL
        .into_iter()
        .filter(|kind| !entries.iter().any(|entry| entry.kind == *kind))
        .collect()
}

fn archive_entries(
    name: &str,
    release: &str,
    entries: Vec<Entry>,
    missing: Vec<Kind>,
) -> Result<Vec<(String, Vec<u8>)>> {
    let mut by_path = BTreeMap::new();
    for entry in entries {
        if by_path.contains_key(&entry.path) {
            bail!(
                "two evidence files would land at {}; rename one of them",
                entry.path
            );
        }
        by_path.insert(entry.path.clone(), entry);
    }
    let manifest = BundleManifest {
        schema: MANIFEST_SCHEMA,
        release,
        files: by_path
            .values()
            .map(|entry| ManifestFile {
                path: &entry.path,
                kind: entry.kind,
                source: entry.source,
                sha256: hex(&Sha256::digest(&entry.contents)),
            })
            .collect(),
        missing,
    };
    let mut manifest_text = serde_json::to_string_pretty(&manifest)?;
    manifest_text.push('\n');
    let mut archived = vec![(format!("{name}/manifest.json"), manifest_text.into_bytes())];
    archived.extend(
        by_path
            .into_values()
            .map(|entry| (format!("{name}/{}", entry.path), entry.contents)),
    );
    Ok(archived)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attestation_kinds_follow_the_file_suffix() {
        assert_eq!(Kind::of_attestation("api.cdx.json"), Some(Kind::Sbom));
        assert_eq!(Kind::of_attestation("api.openvex.json"), Some(Kind::Vex));
        assert_eq!(
            Kind::of_attestation("api.intoto.jsonl"),
            Some(Kind::Provenance)
        );
        assert_eq!(Kind::of_attestation("notes.json"), None);
    }

    #[test]
    fn release_names_that_could_escape_the_output_are_rejected() {
        for release in ["", "../v1", "v1/2", ".hidden", "v 1"] {
            assert!(validate_release(release).is_err(), "{release}");
        }
        assert!(validate_release("v0.38.0").is_ok());
    }
}
