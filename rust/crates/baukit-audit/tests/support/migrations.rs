use std::path::Path;

/// They need the data keys of baukit-credential-vault, which a product with an audit log may not have.
const SEPARATE: [&str; 2] = [
    "0005_baukit_activity_archive.sql",
    "0006_baukit_activity_requests.sql",
];

/// The migrations that every product with the audit log and the activity feed applies.
pub fn migrations() -> std::io::Result<tempfile::TempDir> {
    let copied = tempfile::tempdir()?;
    for entry in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations"))? {
        let entry = entry?;
        if !SEPARATE.iter().any(|name| entry.file_name() == *name) {
            std::fs::copy(entry.path(), copied.path().join(entry.file_name()))?;
        }
    }
    Ok(copied)
}
