use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};

/// `[gate.remote.STEP]` in `baukit.toml`: a strict gate step that may run on another host while
/// this one is busy. The hosts are in a file outside the repository, and `scripts/gate_remote.py`
/// checks the step and variable names.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteStep {
    /// Memory limit of the step on that host.
    #[serde(rename = "memory-gib")]
    pub memory_gib: NonZeroU32,
    /// Hosts the step may spread over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shards: Option<NonZeroU32>,
    /// Steps that run on the host first; without it the steps this one starts after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepare: Option<Vec<String>>,
    /// Variables of this host that the step also gets there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environment: Vec<String>,
    /// Most workers the step gets on that host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers: Option<NonZeroU32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_survives_a_round_trip() {
        let source =
            "memory-gib = 9\nshards = 2\nprepare = []\nenvironment = [\"E2E_PORT\"]\nworkers = 3\n";
        let step: RemoteStep =
            toml::from_str(source).unwrap_or_else(|error| panic!("parse: {error}"));
        assert_eq!(step.memory_gib.get(), 9);
        assert_eq!(step.prepare, Some(Vec::new()));
        assert_eq!(toml::to_string(&step), Ok(source.to_owned()));
    }

    #[test]
    fn a_step_needs_a_memory_limit_and_names_no_host() {
        for source in [
            "shards = 2\n",
            "memory-gib = 0\n",
            "memory-gib = 8\nshards = 0\n",
            "memory-gib = 8\nworkers = 0\n",
            "memory-gib = 8\nhost = \"builder\"\n",
        ] {
            assert!(toml::from_str::<RemoteStep>(source).is_err(), "{source}");
        }
    }
}
