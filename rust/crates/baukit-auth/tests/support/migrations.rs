use std::path::Path;

use baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL;

/// The migrations of this crate after the data key table, as a product applies them.
pub fn migrations() -> std::io::Result<tempfile::TempDir> {
    let merged = tempfile::tempdir()?;
    let path = merged.path();
    std::fs::write(
        path.join("0000_baukit_data_keys.sql"),
        DATA_KEYS_MIGRATION_SQL,
    )?;
    for entry in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations"))? {
        let entry = entry?;
        std::fs::copy(entry.path(), path.join(entry.file_name()))?;
    }
    Ok(merged)
}
