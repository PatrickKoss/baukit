//! Reads the edges of a platform map out of its rendered objects. Nothing here asks a cluster, and
//! a value that the files don't hold becomes a gap instead of a guess.

mod addresses;
mod calls;
mod cluster;
mod config;
mod externals;
mod inventories;
mod kinds;
mod policies;
mod rbac;
mod resources;
mod workloads;

use anyhow::Result;

use super::{
    graph::{Graph, Source},
    render::Rendered,
};
use cluster::Cluster;
pub use config::{MAP_CONFIG_PATH, MapConfig, Member};
use externals::Externals;
use inventories::Inventories;
pub use kinds::{KindRole, KnownKind};
use rbac::Rights;

/// Who calls whom directly: addresses in the config, the routes that own a host, labels that open a
/// shared service, monitors, network policies and the data inventory of every app.
///
/// Several environments of an app in one cluster are one node, and the evidence names the
/// namespace. The gaps of the render are part of the result.
///
/// # Errors
///
/// Fails when a namespace or a host is no valid name.
pub fn direct_calls(rendered: &Rendered, config: &MapConfig, scope: &str) -> Result<Graph> {
    let cluster = Cluster::new(rendered, config)?;
    let mut graph = Graph::new(Source::Declared, scope);
    for gap in rendered.gaps.iter().chain(&cluster.gaps) {
        graph.add_gap(gap.as_str());
    }
    cluster.add_nodes(&mut graph)?;
    policies::add(&cluster, &mut graph)?;
    calls::add_routes(&cluster, &mut graph)?;
    calls::add_client_labels(&cluster, &mut graph)?;
    calls::add_monitors(&cluster, &mut graph)?;

    let mut inventories = Inventories::new(&cluster)?;
    let externals = Externals::new(inventories.all())?;
    inventories.find_recipients(&externals)?;
    let addresses = addresses::add(&cluster, &externals, &inventories, config, &mut graph)?;
    inventories.add(&cluster, &externals, &addresses, &mut graph)?;
    Ok(graph)
}

/// Who asks whom through an object: which controller acts on every custom resource, what that
/// controller calls outside the platform for the app, and what the accounts of apps may do.
///
/// # Errors
///
/// Fails when neither the table of kinds nor the account of an app says who acts on a kind, and
/// names the kind and its file.
pub fn custom_resources(rendered: &Rendered, config: &MapConfig, scope: &str) -> Result<Graph> {
    let cluster = Cluster::new(rendered, config)?;
    let mut graph = Graph::new(Source::CustomResource, scope);
    for gap in &rendered.gaps {
        graph.add_gap(gap.as_str());
    }
    let rights = Rights::new(&cluster, &mut graph)?;
    resources::ensure_known(&cluster, &rights)?;
    let inventories = Inventories::new(&cluster)?;
    let externals = Externals::new(inventories.all())?;
    resources::add(&cluster, &externals, &mut graph)?;
    rights.add(&cluster, &mut graph)?;
    Ok(graph)
}

#[cfg(test)]
mod tests;
