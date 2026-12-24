use crate::Capabilities;

const BUILD_SECONDS: u16 = 900;
const FIRST_RUN_SECONDS: u16 = 300;
const LATER_SECONDS: u16 = 60;

/// The `[quality.mutants_budget_seconds]` table `scripts/mutants.py` reads, for strict backends.
pub(super) fn render_mutants_budget(capabilities: &Capabilities) -> String {
    if !capabilities.components.backend() {
        return String::new();
    }
    format!(
        "[quality.mutants_budget_seconds]\nbuild = {BUILD_SECONDS}\nfirst_run = {FIRST_RUN_SECONDS}\nlater = {LATER_SECONDS}\n\n"
    )
}
