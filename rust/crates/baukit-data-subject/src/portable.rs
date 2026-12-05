//! The versioned JSON document a product returns when an account exports its data.

use std::{collections::BTreeSet, fmt};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The `format` field of every export document.
pub const EXPORT_FORMAT: &str = "baukit.data-subject.export";

/// The `formatVersion` this crate writes and reads.
pub const EXPORT_FORMAT_VERSION: &str = "1";

/// JSON Schema (draft 2020-12) of format version 1.
pub const EXPORT_SCHEMA: &str = include_str!("../schema/export-v1.schema.json");

const MAX_CATEGORY_NAME: usize = 128;

/// Why an export document could not be built or read.
#[derive(Debug, thiserror::Error)]
pub enum PortableExportError {
    /// A category name is empty, too long, or not lowercase ASCII.
    #[error(
        "export category names are 1 to 128 characters of a-z, 0-9, `_`, `.` and `-`, starting with a letter"
    )]
    InvalidCategory,
    /// Two categories share a name.
    #[error("export category names must be unique")]
    DuplicateCategory,
    /// A record is not a JSON object.
    #[error("export records must be JSON objects")]
    RecordNotObject,
    /// The document names another format or version.
    #[error("unsupported export format or version")]
    UnsupportedFormat,
    /// The bytes are not an export document.
    #[error("malformed export document: {0}")]
    Malformed(#[from] serde_json::Error),
}

/// The records of one category. Debug output omits record content.
#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PortableCategory {
    category: String,
    records: Vec<Value>,
}

impl PortableCategory {
    /// A category named after the product's data inventory, with records in a stable order.
    ///
    /// # Errors
    /// Returns an error when the name breaks the schema's pattern or a record is not an object.
    pub fn new(category: &str, records: Vec<Value>) -> Result<Self, PortableExportError> {
        if !valid_category(category) {
            return Err(PortableExportError::InvalidCategory);
        }
        if !records.iter().all(Value::is_object) {
            return Err(PortableExportError::RecordNotObject);
        }
        Ok(Self {
            category: category.to_owned(),
            records,
        })
    }

    /// Serializes each record with serde, then builds the category.
    ///
    /// # Errors
    /// Returns an error when a record does not serialize to a JSON object.
    pub fn from_records<T: Serialize>(
        category: &str,
        records: impl IntoIterator<Item = T>,
    ) -> Result<Self, PortableExportError> {
        let values = records
            .into_iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()?;
        Self::new(category, values)
    }

    /// The category name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.category
    }

    /// The records in product order.
    #[must_use]
    pub fn records(&self) -> &[Value] {
        &self.records
    }
}

impl fmt::Debug for PortableCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PortableCategory")
            .field("category", &self.category)
            .field("records", &self.records.len())
            .finish()
    }
}

/// An export document in format version 1. It always matches [`EXPORT_SCHEMA`].
#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableExport {
    format: &'static str,
    format_version: &'static str,
    exported_at: Timestamp,
    categories: Vec<PortableCategory>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireExport {
    format: String,
    format_version: String,
    exported_at: Timestamp,
    categories: Vec<PortableCategory>,
}

impl PortableExport {
    /// The document for records read at `exported_at`.
    ///
    /// # Errors
    /// Returns [`PortableExportError::DuplicateCategory`] when two categories share a name.
    pub fn new(
        exported_at: Timestamp,
        categories: Vec<PortableCategory>,
    ) -> Result<Self, PortableExportError> {
        let mut seen = BTreeSet::new();
        if !categories.iter().all(|entry| seen.insert(entry.name())) {
            return Err(PortableExportError::DuplicateCategory);
        }
        Ok(Self {
            format: EXPORT_FORMAT,
            format_version: EXPORT_FORMAT_VERSION,
            exported_at,
            categories,
        })
    }

    /// Reads a document another service exported, for example while switching providers.
    ///
    /// # Errors
    /// Returns an error for malformed JSON, another format or version, or a document that
    /// breaks the category rules.
    pub fn parse(bytes: &[u8]) -> Result<Self, PortableExportError> {
        let wire: WireExport = serde_json::from_slice(bytes)?;
        if wire.format != EXPORT_FORMAT || wire.format_version != EXPORT_FORMAT_VERSION {
            return Err(PortableExportError::UnsupportedFormat);
        }
        let categories = wire
            .categories
            .into_iter()
            .map(|entry| PortableCategory::new(&entry.category, entry.records))
            .collect::<Result<Vec<_>, _>>()?;
        Self::new(wire.exported_at, categories)
    }

    /// When the product read the records.
    #[must_use]
    pub fn exported_at(&self) -> Timestamp {
        self.exported_at
    }

    /// The categories in document order.
    #[must_use]
    pub fn categories(&self) -> &[PortableCategory] {
        &self.categories
    }
}

impl fmt::Debug for PortableExport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PortableExport")
            .field("format_version", &self.format_version)
            .field("exported_at", &self.exported_at)
            .field("categories", &self.categories)
            .finish()
    }
}

fn valid_category(name: &str) -> bool {
    let mut chars = name.chars();
    let starts_with_letter = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    starts_with_letter
        && name.len() <= MAX_CATEGORY_NAME
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_.-".contains(c))
}
