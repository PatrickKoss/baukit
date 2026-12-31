//! `baukit platform observe`: reads from the Prometheus of a cluster which calls were seen, writes
//! them in the format of the platform map and compares them with the calls that the map declares.

mod compare;
mod declared;
mod prometheus;
mod seen;

use std::{fs, path::PathBuf};

use anyhow::{Context, Result, ensure};

use super::{
    architecture::{JSON_PATH, OBSERVED_PATH, write},
    graph::Graph,
};
use crate::policy::Tools;
use declared::Declared;
use prometheus::{ClusterPrometheus, Traffic};

#[derive(Debug, Clone)]
pub struct ObserveRequest {
    /// The checkout of the GitOps repository.
    pub root: PathBuf,
    /// The kubeconfig of the cluster. There is no default, because the current context of a shell
    /// can point at another cluster.
    pub kubeconfig: PathBuf,
}

/// Writes `observed.json` and returns the comparison with the declared calls as report lines.
///
/// # Errors
///
/// Fails when the map or the kubeconfig is missing, Prometheus does not answer, its cluster runs no
/// app of the map, or its rules do not remember calls.
pub fn observe(request: &ObserveRequest, tools: &impl Tools) -> Result<Vec<String>> {
    ensure!(
        request.kubeconfig.is_file(),
        "there is no kubeconfig at {}",
        request.kubeconfig.display()
    );
    let path = request.root.join(JSON_PATH);
    let text = fs::read_to_string(&path).with_context(|| {
        format!(
            "reading {}; run `baukit platform architecture --write` first",
            path.display()
        )
    })?;
    let map = Graph::from_json(&text).with_context(|| format!("in {}", path.display()))?;
    let declared = Declared::of(&map);
    let traffic = Traffic::read(&ClusterPrometheus {
        kubeconfig: &request.kubeconfig,
        tools,
    })?;
    let observed = seen::graph(&declared, &traffic)?;
    let mut lines = compare::lines(&declared, &observed);
    lines.push(write(&request.root, OBSERVED_PATH, &observed.to_json()?)?);
    Ok(lines)
}

#[cfg(test)]
mod tests;
