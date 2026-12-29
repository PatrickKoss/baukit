#![cfg(test)]

#[path = "../build/embedded_dirs.rs"]
mod embedded_dirs;
#[path = "support/snapshot_compliance.rs"]
mod snapshot_compliance;
#[path = "support/snapshot_flavors.rs"]
mod snapshot_flavors;
#[path = "support/snapshot_tree.rs"]
mod snapshot_tree;
#[path = "support/snapshot_wiring.rs"]
mod snapshot_wiring;

mod accessibility_statement;
mod agent_skills;
mod architecture;
mod backend_licenses;
mod changelog_layout;
mod check;
mod check_compliance;
mod check_continuity;
mod check_maintenance;
mod check_models;
mod check_mutants;
mod check_observability;
mod check_operability;
mod check_output;
mod check_proofs;
mod check_runbooks;
mod check_security;
mod check_security_txt;
mod check_snapshots;
mod check_template_files;
mod check_trace_build;
mod check_walk_outer_repo;
mod clerk_scheme;
mod client_trees;
mod data_inventory;
mod data_inventory_parties;
mod data_inventory_reports;
mod dev_ports;
mod docs_reference;
mod doctor_mcp_mount;
mod doctor_waivers;
mod doctor_work_folders;
mod embedded_files;
mod evidence;
#[cfg(unix)]
mod extension_points;
mod external_release;
#[cfg(unix)]
mod gate_step_handlers;
mod generator;
mod generator_hooks;
#[cfg(unix)]
mod local_packages;
mod mobile_template;
mod models_check;
mod models_coverage;
mod models_trace;
#[cfg(unix)]
mod models_verify;
mod new_dry_run;
mod node_pins;
mod openapi_waivers;
mod oscal_schema;
#[cfg(unix)]
mod playwright_browsers;
mod release_check;
#[cfg(unix)]
mod strict_gate_scripts;
mod template_migrations;
mod trace_profile;
mod wiring_snapshots;
