//! Clause lists of the frameworks the generated documents cover row by row, so a clause no
//! control maps to shows as open instead of disappearing.

use anyhow::{Context, Result};
use serde::Deserialize;

use super::catalog::Catalog;

const ISO27001: &str = include_str!("../../../compliance/frameworks/iso27001-2022.toml");
const SOC2: &str = include_str!("../../../compliance/frameworks/soc2-tsc-2017.toml");
const ASVS: &str = include_str!("../../../compliance/frameworks/asvs-5.0.0.toml");
const TISAX: &str = include_str!("../../../compliance/frameworks/tisax-isa6.toml");

pub const ISO27001_KEY: &str = "iso27001";
pub const SOC2_KEY: &str = "soc2";
pub const ASVS_KEY: &str = "asvs";

/// A framework whose clauses come in named groups.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClauseList {
    pub source: String,
    #[serde(rename = "group")]
    pub groups: Vec<ClauseGroup>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClauseGroup {
    pub name: String,
    /// `[id, short name]` pairs.
    pub clauses: Vec<(String, String)>,
}

/// ASVS chapters with the level 1 and level 2 requirement ids of each section.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asvs {
    pub source: String,
    #[serde(rename = "chapter")]
    pub chapters: Vec<AsvsChapter>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsvsChapter {
    pub id: String,
    pub name: String,
    #[serde(rename = "section")]
    pub sections: Vec<AsvsSection>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsvsSection {
    pub id: String,
    pub name: String,
    pub level1: Vec<String>,
    pub level2: Vec<String>,
}

/// VDA ISA chapters, each with the ISO 27001 Annex A controls the workbook refers to.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tisax {
    pub source: String,
    #[serde(rename = "chapter")]
    pub chapters: Vec<TisaxChapter>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TisaxChapter {
    pub id: String,
    pub name: String,
    pub iso27001: Vec<String>,
}

impl ClauseList {
    fn contains(&self, clause: &str) -> bool {
        self.groups
            .iter()
            .any(|group| group.clauses.iter().any(|(id, _)| id == clause))
    }
}

impl Asvs {
    fn contains(&self, requirement: &str) -> bool {
        self.chapters.iter().any(|chapter| {
            chapter.sections.iter().any(|section| {
                section
                    .level1
                    .iter()
                    .chain(&section.level2)
                    .any(|id| id == requirement)
            })
        })
    }
}

/// The ISO/IEC 27001:2022 Annex A list.
///
/// # Errors
///
/// Returns an error if the embedded list does not parse.
pub fn iso27001() -> Result<ClauseList> {
    toml::from_str(ISO27001).context("embedded ISO 27001 clause list")
}

/// The SOC 2 Trust Services Criteria list.
///
/// # Errors
///
/// Returns an error if the embedded list does not parse.
pub fn soc2() -> Result<ClauseList> {
    toml::from_str(SOC2).context("embedded SOC 2 criteria list")
}

/// The ASVS 5.0.0 level 1 and 2 requirement list.
///
/// # Errors
///
/// Returns an error if the embedded list does not parse.
pub fn asvs() -> Result<Asvs> {
    toml::from_str(ASVS).context("embedded ASVS requirement list")
}

/// The VDA ISA (TISAX) chapters mapped to ISO 27001.
///
/// # Errors
///
/// Returns an error if the embedded list does not parse.
pub fn tisax() -> Result<Tisax> {
    toml::from_str(TISAX).context("embedded TISAX chapter list")
}

/// Catalog mappings that cite an ISO 27001, SOC 2 or ASVS level 1 or 2 clause the lists lack.
///
/// # Errors
///
/// Returns an error if an embedded list does not parse.
pub fn unknown_clauses(catalog: &Catalog) -> Result<Vec<String>> {
    let iso = iso27001()?;
    let soc = soc2()?;
    let asvs = asvs()?;
    let mut problems = Vec::new();
    for control in &catalog.controls {
        for (framework, clauses) in &control.mappings {
            for clause in clauses {
                let known = match framework.as_str() {
                    ISO27001_KEY => iso.contains(clause),
                    SOC2_KEY => soc.contains(clause),
                    ASVS_KEY => asvs.contains(clause),
                    _ => true,
                };
                if !known {
                    problems.push(format!(
                        "{} maps to {framework} `{clause}`, which the {framework} clause list does not contain",
                        control.id
                    ));
                }
            }
        }
    }
    Ok(problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lists_have_the_published_sizes() -> Result<()> {
        let count = |list: &ClauseList| {
            list.groups
                .iter()
                .map(|group| group.clauses.len())
                .sum::<usize>()
        };
        assert_eq!(count(&iso27001()?), 93);
        assert_eq!(count(&soc2()?), 61);
        let asvs = asvs()?;
        assert_eq!(asvs.chapters.len(), 17);
        let ids: Vec<_> = tisax()?
            .chapters
            .into_iter()
            .map(|chapter| chapter.id)
            .collect();
        assert_eq!(ids, ["1", "2", "3", "4", "5", "6", "7", "8", "9"]);
        Ok(())
    }

    #[test]
    fn tisax_chapters_cite_only_listed_iso_clauses() -> Result<()> {
        let iso = iso27001()?;
        let tisax = tisax()?;
        let unlisted: Vec<_> = tisax
            .chapters
            .iter()
            .flat_map(|chapter| &chapter.iso27001)
            .filter(|clause| !iso.contains(clause))
            .collect();
        assert_eq!(unlisted, Vec::<&String>::new());
        Ok(())
    }

    #[test]
    fn the_baukit_catalog_cites_only_listed_clauses() -> Result<()> {
        let catalog: Catalog = toml::from_str(super::super::BAUKIT_CATALOG)?;
        assert_eq!(unknown_clauses(&catalog)?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn an_unlisted_clause_is_reported() -> Result<()> {
        let mut catalog: Catalog = toml::from_str(super::super::BAUKIT_CATALOG)?;
        if let Some(control) = catalog.controls.first_mut() {
            control
                .mappings
                .insert(ISO27001_KEY.to_owned(), vec!["A.99".to_owned()]);
        }
        let problems = unknown_clauses(&catalog)?;
        assert_eq!(problems.len(), 1);
        assert!(problems.iter().all(|problem| problem.contains("`A.99`")));
        Ok(())
    }
}
