//! `twin-diff [--seed N] [--cases N]`: replays the regression fixtures, then runs seeded random
//! cases through each Rust kernel and its TypeScript twin. Needs the built `@baukit/sync-client`
//! and `@baukit/api-runtime` packages.

use std::{io::Write, path::Path, process::ExitCode};

use baukit_twin_diff::{
    Twin, TwinDiffError, check_random, check_regressions, erasure::ErasureReceipt, hlc::Hlc,
    pull::PullWindow, repository_root,
};

const DEFAULT_SEED: u64 = 0x7a1_d1ff_2026_1211;
const DEFAULT_CASES: usize = 10_000;

struct Options {
    seed: u64,
    cases: usize,
}

fn options() -> Result<Options, String> {
    let mut options = Options {
        seed: DEFAULT_SEED,
        cases: DEFAULT_CASES,
    };
    let mut arguments = std::env::args().skip(1);
    while let Some(flag) = arguments.next() {
        let value = arguments.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--seed" => options.seed = value.parse().map_err(|_| "--seed takes a u64")?,
            "--cases" => options.cases = value.parse().map_err(|_| "--cases takes a count")?,
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    Ok(options)
}

fn check<T: Twin>(
    root: &Path,
    options: &Options,
    log: &mut impl Write,
) -> Result<(), TwinDiffError> {
    let regressions = check_regressions::<T>(root)?;
    check_random::<T>(root, options.seed, options.cases)?;
    let _ = writeln!(
        log,
        "twin-diff: {} matched {} random cases (seed {}) and {regressions} regression cases",
        T::NAME,
        options.cases,
        options.seed
    );
    Ok(())
}

fn run(options: &Options, log: &mut impl Write) -> Result<(), TwinDiffError> {
    let root = repository_root();
    check::<Hlc>(&root, options, log)?;
    check::<PullWindow>(&root, options, log)?;
    check::<ErasureReceipt>(&root, options, log)?;
    report_count(3 * options.cases).map_err(TwinDiffError::Io)
}

/// Tells the gate step how many cases ran. Outside a gate step it does nothing.
fn report_count(cases: usize) -> Result<(), String> {
    let Some(path) = std::env::var_os("BAUKIT_GATE_COUNTS") else {
        return Ok(());
    };
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| writeln!(file, "checked {cases} random cases"))
        .map_err(|error| format!("cannot write the count: {error}"))
}

fn main() -> ExitCode {
    let mut log = std::io::stderr();
    let result = options()
        .map_err(TwinDiffError::Io)
        .and_then(|options| run(&options, &mut log));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(log, "{error}");
            ExitCode::FAILURE
        }
    }
}
