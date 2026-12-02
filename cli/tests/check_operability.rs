use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use anyhow::{Context, Result, ensure};

const CLEAN_EXIT: i32 = 0;
const FINDINGS_EXIT: i32 = 1;

/// Runs `baukit check <rule>` and returns the exit code and the finding lines without the summary.
fn check(root: &Path, rule: &str) -> Result<(i32, Vec<String>)> {
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", rule, "--root"])
        .arg(root)
        .output()?;
    let code = status
        .code()
        .context("baukit check was killed by a signal")?;
    let stdout = String::from_utf8(stdout)?;
    ensure!(
        code == CLEAN_EXIT || code == FINDINGS_EXIT,
        "{stdout}{}",
        String::from_utf8_lossy(&stderr)
    );
    let summary = format!("{rule}: ");
    let findings = stdout
        .lines()
        .filter(|line| {
            !line.starts_with(&format!("{summary}ok"))
                && !line.ends_with(" finding")
                && !line.ends_with(" findings")
        })
        .map(|line| line.trim_start_matches(&summary).to_owned())
        .collect();
    Ok((code, findings))
}

/// `path:line: rule-id` for each operability finding.
fn located(findings: &[String]) -> Vec<String> {
    findings
        .iter()
        .filter_map(|line| {
            let mut parts = line.splitn(3, ": ");
            let location = parts.next()?;
            let id = parts.next()?;
            Some(format!("{location}: {id}"))
        })
        .collect()
}

fn write(root: &Path, path: &str, content: &str) -> Result<()> {
    let file = root.join(path);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(file, content)?;
    Ok(())
}

fn operability(files: &[(&str, &str)]) -> Result<(i32, Vec<String>)> {
    let root = tempfile::tempdir()?;
    for (path, content) in files {
        write(root.path(), path, content)?;
    }
    let (code, findings) = check(root.path(), "operability")?;
    Ok((code, located(&findings)))
}

#[test]
fn ob_l1_flags_interpolated_log_messages_and_passes_fields() -> Result<()> {
    let (code, findings) = operability(&[(
        "backend/src/log.rs",
        r#"fn log(id: u64, e: Error) {
    info!(%id, "item created");
    error!(error = %e, "store failed");
    info!("user {id}");
    tracing::warn!("user {} left", id);
}
"#,
    )])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/src/log.rs:4: ob-log-format",
            "backend/src/log.rs:5: ob-log-format",
        ]
    );
    Ok(())
}

#[test]
fn ob_l2_requires_spans_on_adapter_methods_in_adapter_paths() -> Result<()> {
    let adapter = r"impl ItemRepository for PgItems {
    async fn get(&self, id: Uuid) -> Result<Item, RepositoryError> { load(id).await }
    #[tracing::instrument(skip_all, err)]
    async fn list(&self) -> Result<Vec<Item>, RepositoryError> { load_all().await }
}
";
    let (code, findings) = operability(&[
        ("backend/crates/shop-postgres/src/items.rs", adapter),
        ("rust/crates/baukit-x/src/adapters/postgres/mod.rs", adapter),
        ("backend/src/adapters.rs", adapter),
        ("backend/crates/shop-api/src/items.rs", adapter),
    ])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/crates/shop-postgres/src/items.rs:2: ob-adapter-span",
            "backend/src/adapters.rs:2: ob-adapter-span",
            "rust/crates/baukit-x/src/adapters/postgres/mod.rs:2: ob-adapter-span",
        ]
    );
    Ok(())
}

#[test]
fn ob_l2_passes_instrumented_adapters_and_needs_err_only_for_results() -> Result<()> {
    let (code, findings) = operability(&[(
        "backend/crates/shop-postgres/src/lib.rs",
        r"impl ItemRepository for PgItems {
    #[tracing::instrument(skip_all, err)]
    async fn get(&self, id: Uuid) -> Result<Item, RepositoryError> { load(id).await }
    #[tracing::instrument(skip_all)]
    async fn touch(&self) {}
    fn name(&self) -> &str { NAME }
}
impl PgItems {
    async fn connection(&self) -> Result<Conn, RepositoryError> { acquire().await }
}
",
    )])?;
    ensure!(code == CLEAN_EXIT, "{findings:?}");
    Ok(())
}

#[test]
fn ob_l3_requires_method_named_spans_on_public_service_methods() -> Result<()> {
    let service = r#"impl<R: ItemRepository> ItemService<R> {
    pub fn new(repository: R) -> Self { Self { repository } }
    pub async fn list(&self) -> Result<Vec<Item>, ServiceError> { todo().await }
    #[tracing::instrument(skip_all, err)]
    pub async fn get(&self) -> Result<Item, ServiceError> { todo().await }
    #[tracing::instrument(skip_all, err, name = "items.create")]
    pub async fn create(&self) -> Result<Item, ServiceError> { todo().await }
    async fn helper(&self) -> Result<(), ServiceError> { Ok(()) }
}
"#;
    let (code, findings) = operability(&[
        ("backend/crates/shop-services/src/lib.rs", service),
        ("rust/crates/baukit-x/src/services/link.rs", service),
        ("backend/crates/shop-domain/src/lib.rs", service),
    ])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/crates/shop-services/src/lib.rs:3: ob-service-span",
            "backend/crates/shop-services/src/lib.rs:7: ob-service-span",
            "rust/crates/baukit-x/src/services/link.rs:3: ob-service-span",
            "rust/crates/baukit-x/src/services/link.rs:7: ob-service-span",
        ]
    );
    Ok(())
}

#[test]
fn ob_l4_requires_the_callers_span_on_spawned_futures() -> Result<()> {
    let (code, findings) = operability(&[(
        "backend/src/tasks.rs",
        r#"fn start(set: &mut JoinSet<()>) {
    tokio::spawn(async move { work().await });
    set.spawn(work());
    tokio::spawn(async move { work().await }.in_current_span());
    set.spawn(work().instrument(tracing::info_span!("work")));
    std::thread::spawn(move || block());
}
"#,
    )])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/src/tasks.rs:2: ob-spawn-span",
            "backend/src/tasks.rs:3: ob-spawn-span",
        ]
    );
    Ok(())
}

#[test]
fn ob_l5_flags_sleeping_loops_outside_baukit_crates() -> Result<()> {
    let looping = r"async fn poll() {
    loop {
        refresh().await;
        tokio::time::sleep(PERIOD).await;
    }
}
async fn supervised() {
    baukit_runtime::supervised_loop(LOOP, PERIOD, || async { refresh().await }).await;
}
";
    let (code, findings) = operability(&[
        ("backend/crates/shop-bin/src/poll.rs", looping),
        ("rust/crates/baukit-jobs/src/poll.rs", looping),
    ])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        ["backend/crates/shop-bin/src/poll.rs:2: ob-loop-heartbeat"]
    );
    Ok(())
}

#[test]
fn ob_l5_skips_loops_woken_by_events_and_load_test_crates() -> Result<()> {
    let actors = r"async fn game(mut commands: Receiver<Command>, mut clock: Interval) {
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => apply(command),
                None => break,
            },
            _ = clock.tick() => advance(),
        }
    }
}
async fn session(mut socket: WebSocket, mut ping: Interval) {
    loop {
        tokio::select! {
            frame = socket.next() => handle(frame),
            _ = ping.tick() => send_ping().await,
        }
    }
}
async fn reap(mut tasks: JoinSet<()>) {
    loop {
        tokio::select! {
            done = tasks.join_next() => record(done),
            _ = tokio::time::sleep(PERIOD) => report(),
        }
    }
}
";
    let timers_only = r"async fn twin(mut fast: Interval, mut slow: Interval, stop: CancellationToken) {
    loop {
        tokio::select! {
            _ = fast.tick() => quick().await,
            _ = slow.tick() => full().await,
        }
    }
    loop {
        tokio::select! {
            _ = fast.tick() => quick().await,
            _ = stop.cancelled() => break,
        }
    }
}
";
    let pacing = r"async fn pace() {
    loop {
        fire().await;
        tokio::time::sleep(PERIOD).await;
    }
}
";
    let (code, findings) = operability(&[
        ("backend/crates/shop-bin/src/actors.rs", actors),
        ("backend/crates/shop-bin/src/twin.rs", timers_only),
        ("backend/crates/shop-load/src/main.rs", pacing),
        ("tools/load/src/main.rs", pacing),
        ("xtask/src/main.rs", pacing),
    ])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/crates/shop-bin/src/twin.rs:2: ob-loop-heartbeat",
            "backend/crates/shop-bin/src/twin.rs:8: ob-loop-heartbeat",
        ]
    );
    Ok(())
}

#[test]
fn ob_l5_skips_bounded_waits_retries_and_try_recv_listeners() -> Result<()> {
    let bounded = r"async fn ready() {
    timeout(LIMIT, async {
        loop {
            if probe().await {
                return;
            }
            sleep(STEP).await;
        }
    })
    .await;
}
async fn connect() -> Conn {
    let conn = loop {
        match dial().await {
            Ok(conn) => break conn,
            Err(_) => sleep(BACKOFF).await,
        }
    };
    conn
}
async fn fetch() -> Result<Body> {
    loop {
        if let Ok(body) = get().await {
            return Ok(body);
        }
        sleep(STEP).await;
    }
}
async fn settle(deadline: Instant) {
    while Instant::now() < deadline {
        if done().await {
            return;
        }
        sleep(STEP).await;
    }
}
async fn send(mut attempts: u32) {
    while attempts < MAX_ATTEMPTS {
        attempts += 1;
        sleep(BACKOFF).await;
    }
}
async fn listen(mut listener: PgListener, mut probe: Interval) {
    loop {
        tokio::select! {
            note = listener.try_recv() => forward(note),
            _ = probe.tick() => check().await,
        }
    }
}
";
    let (code, findings) = operability(&[("backend/crates/shop-bin/src/bounded.rs", bounded)])?;
    assert_eq!(code, CLEAN_EXIT);
    assert!(findings.is_empty(), "{findings:?}");
    Ok(())
}

#[test]
fn ob_l5_flags_stop_signal_exits_and_skips_tooling_paths() -> Result<()> {
    let stopping = r"async fn purge(mut shutdown: watch::Receiver<bool>, mut ticks: Interval) {
    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = ticks.tick() => sweep().await,
        }
    }
}
async fn poll(stop: CancellationToken) -> Result<()> {
    loop {
        if stop.is_cancelled() {
            return Ok(());
        }
        refresh().await?;
        sleep(PERIOD).await;
    }
}
";
    let pacing = r"async fn pace() {
    loop {
        fire().await;
        tokio::time::sleep(PERIOD).await;
    }
}
";
    let (code, findings) = operability(&[
        ("backend/crates/shop-bin/src/stopping.rs", stopping),
        ("backend/crates/shop-cli/src/main.rs", pacing),
        ("backend/tools/bench/src/main.rs", pacing),
        ("backend/test-support/fake.rs", pacing),
    ])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/crates/shop-bin/src/stopping.rs:2: ob-loop-heartbeat",
            "backend/crates/shop-bin/src/stopping.rs:10: ob-loop-heartbeat",
        ]
    );
    Ok(())
}

#[test]
fn ob_l5_skips_deadline_checked_polls_and_test_fakes() -> Result<()> {
    let deadline = r#"async fn approve(client: &mut Client) -> Result<()> {
    let started = Instant::now();
    loop {
        let response = client.exchange(request()).await?;
        if response.pending() {
            assert!(started.elapsed() < POLL_DEADLINE);
            tokio::time::sleep(POLL_INTERVAL).await;
            continue;
        }
        break;
    }
    Ok(())
}
async fn settle(deadline: Instant) -> Result<()> {
    loop {
        if Instant::now() >= deadline {
            bail!("not settled");
        }
        refresh().await?;
        sleep(STEP).await;
    }
}
"#;
    let metrics_only = r#"async fn poll() {
    loop {
        let started = Instant::now();
        refresh().await;
        histogram!("shop_poll_seconds").record(started.elapsed());
        if started.elapsed() > SLOW_POLL {
            warn!("slow poll");
        }
        sleep(PERIOD).await;
    }
}
"#;
    let pacing = r"async fn pace() {
    loop {
        fire().await;
        tokio::time::sleep(PERIOD).await;
    }
}
";
    let (code, findings) = operability(&[
        ("backend/crates/shop-bin/src/deadline.rs", deadline),
        ("backend/crates/shop-bin/src/metrics_only.rs", metrics_only),
        ("infra/fake-fints/src/probe/raw.rs", pacing),
        ("backend/crates/bank-fake/src/main.rs", pacing),
        ("backend/crates/shop-bin/src/fakes/bank.rs", pacing),
        ("backend/crates/fakery/src/main.rs", pacing),
    ])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/crates/fakery/src/main.rs:2: ob-loop-heartbeat",
            "backend/crates/shop-bin/src/metrics_only.rs:2: ob-loop-heartbeat",
        ]
    );
    Ok(())
}

#[test]
fn ob_l6_accepts_literal_constant_and_enum_label_values_only() -> Result<()> {
    let (code, findings) = operability(&[(
        "backend/src/metrics.rs",
        r#"fn record(outcome: Outcome, route: String) {
    metrics::counter!("shop_orders_total", "outcome" => "paid").increment(1);
    metrics::counter!("shop_orders_total", "outcome" => PAID).increment(1);
    metrics::counter!("shop_orders_total", "outcome" => outcome.as_str()).increment(1);
    metrics::counter!("shop_orders_total", "route" => route.clone()).increment(1);
    metrics::counter!("shop_orders_total", "outcome" => format!("{outcome:?}")).increment(1);
}
"#,
    )])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/src/metrics.rs:5: ob-metric-label",
            "backend/src/metrics.rs:6: ob-metric-label",
        ]
    );
    Ok(())
}

#[test]
fn ob_l6_requires_product_metrics_in_the_allowlist() -> Result<()> {
    let config = r#"[observability]
sources = ["backend"]
metrics = ["deploy/product-metrics.txt"]
"#;
    let source = r#"fn record() {
    metrics::counter!("shop_orders_total").increment(1);
    metrics::counter!("shop_refunds_total").increment(1);
    metrics::counter!("http_requests_total").increment(1);
}
"#;
    let (code, findings) = operability(&[
        ("baukit-check.toml", config),
        ("deploy/product-metrics.txt", "shop_orders_total\n"),
        ("backend/src/metrics.rs", source),
    ])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(findings, ["backend/src/metrics.rs:3: ob-metric-allowlist"]);

    let (code, findings) = operability(&[
        ("baukit-check.toml", config),
        (
            "deploy/product-metrics.txt",
            "shop_orders_total\nshop_refunds_total\n",
        ),
        ("backend/src/metrics.rs", source),
    ])?;
    ensure!(code == CLEAN_EXIT, "{findings:?}");
    Ok(())
}

#[test]
fn ob_l7_flags_sensitive_field_names_in_tracing_macros() -> Result<()> {
    let (code, findings) = operability(&[(
        "backend/src/auth.rs",
        r#"fn log(user_id: Uuid, token: &str, token_error: Error) {
    info!(%user_id, "signed in");
    error!(error = %token_error, "refresh failed");
    info!(email = %address, "signed in");
    debug!(%token, "refreshed");
    warn!(?authorization, "header seen");
}
"#,
    )])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/src/auth.rs:4: ob-log-secret-field",
            "backend/src/auth.rs:5: ob-log-secret-field",
            "backend/src/auth.rs:6: ob-log-secret-field",
        ]
    );
    Ok(())
}

#[test]
fn test_code_is_exempt() -> Result<()> {
    let body = r#"fn log(id: u64) {
    info!("user {id}");
    tokio::spawn(work());
}
"#;
    let (code, findings) = operability(&[
        ("backend/tests/log.rs", body),
        ("backend/src/tests.rs", body),
        ("backend/src/tests_serving.rs", body),
        (
            "backend/src/lib.rs",
            &format!("#[cfg(test)]\nmod tests {{\n{body}}}\n"),
        ),
    ])?;
    ensure!(code == CLEAN_EXIT, "{findings:?}");
    Ok(())
}

#[test]
fn patterns_and_operability_report_their_own_rules_only() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "backend/src/lib.rs",
        "fn f(id: u64) { info!(\"user {id}\"); }\nfn g() -> Rc<RefCell<u8>> { todo() }\n",
    )?;
    let (_, patterns) = check(root.path(), "patterns")?;
    assert_eq!(
        located(&patterns),
        ["backend/src/lib.rs:2: rust-rc-refcell"]
    );
    let (_, operability) = check(root.path(), "operability")?;
    assert_eq!(
        located(&operability),
        ["backend/src/lib.rs:1: ob-log-format"]
    );
    Ok(())
}
