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
    let adapter = r#"impl ItemRepository for PgItems {
    async fn get(&self, id: Uuid) -> Result<Item, RepositoryError> { load(id).await }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn list(&self) -> Result<Vec<Item>, RepositoryError> { load_all().await }
}
"#;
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
        r#"impl ItemRepository for PgItems {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn get(&self, id: Uuid) -> Result<Item, RepositoryError> { load(id).await }
    #[tracing::instrument(skip_all)]
    async fn touch(&self) {}
    fn name(&self) -> &str { NAME }
}
impl PgItems {
    async fn connection(&self) -> Result<Conn, RepositoryError> { acquire().await }
}
"#,
    )])?;
    ensure!(code == CLEAN_EXIT, "{findings:?}");
    Ok(())
}

#[test]
fn ob_l2_rejects_adapter_spans_that_log_errors_at_error_level() -> Result<()> {
    let (code, findings) = operability(&[(
        "backend/crates/shop-postgres/src/lib.rs",
        r#"impl ItemRepository for PgItems {
    #[tracing::instrument(skip_all, err)]
    async fn get(&self, id: Uuid) -> Result<Item, RepositoryError> { load(id).await }
    #[tracing::instrument(skip_all, err(level = "error"))]
    async fn list(&self) -> Result<Vec<Item>, RepositoryError> { load_all().await }
    #[tracing::instrument(err(level = tracing::Level::WARN), skip_all)]
    async fn count(&self) -> Result<u64, RepositoryError> { count().await }
}
"#,
    )])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/crates/shop-postgres/src/lib.rs:3: ob-adapter-span",
            "backend/crates/shop-postgres/src/lib.rs:5: ob-adapter-span",
        ]
    );
    Ok(())
}

#[test]
fn spans_leave_the_level_to_log_failure_only_when_it_sees_every_error() -> Result<()> {
    let methods = r#"impl Bookings for PgBookings {
    #[tracing::instrument(skip_all)]
    async fn book(&self) -> Result<Slot, BookingError> {
        log_failure(async {
            let slot = self.free().await?;
            slot.ok_or(BookingError::NoFreeSlot)
        })
        .await
    }
    #[tracing::instrument(skip_all, err(level = "info"))]
    async fn cancel(&self) -> Result<(), BookingError> { self.remove().await }
    #[tracing::instrument(skip_all)]
    async fn unlogged(&self) -> Result<(), BookingError> { self.remove().await }
    #[tracing::instrument(skip_all)]
    async fn partly_logged(&self) -> Result<(), BookingError> {
        let slot = self.free().await?;
        log_failure(self.reserve(slot)).await
    }
}
"#;
    let (code, findings) = operability(&[
        ("backend/crates/shop-postgres/src/lib.rs", methods),
        ("backend/crates/shop-services/src/lib.rs", methods),
    ])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/crates/shop-postgres/src/lib.rs:11: ob-adapter-span",
            "backend/crates/shop-postgres/src/lib.rs:13: ob-adapter-span",
            "backend/crates/shop-postgres/src/lib.rs:15: ob-adapter-span",
            "backend/crates/shop-services/src/lib.rs:11: ob-service-span",
            "backend/crates/shop-services/src/lib.rs:13: ob-service-span",
            "backend/crates/shop-services/src/lib.rs:15: ob-service-span",
        ]
    );
    Ok(())
}

#[test]
fn ob_l3_requires_method_named_spans_on_public_service_methods() -> Result<()> {
    let service = r#"impl<R: ItemRepository> ItemService<R> {
    pub fn new(repository: R) -> Self { Self { repository } }
    pub async fn list(&self) -> Result<Vec<Item>, ServiceError> { todo().await }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn get(&self) -> Result<Item, ServiceError> { todo().await }
    #[tracing::instrument(skip_all, err(level = "warn"), name = "items.create")]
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

#[test]
fn ob_l8_flags_global_fetch_in_app_code_and_exempts_transport_packages() -> Result<()> {
    let app = r"export async function load(): Promise<Response> {
  return fetch('/items');
}
export const transport = globalThis.fetch.bind(globalThis);
export async function listItems(fetch: FetchImplementation = apiFetch): Promise<Response> {
  return fetch('/items');
}
export type Transport = typeof globalThis.fetch;
";
    let (code, findings) = operability(&[
        ("web/src/api.ts", app),
        ("mobile/src/screens/list.tsx", app),
        ("typescript/packages/api-runtime/src/fetch.ts", app),
        ("typescript/packages/telemetry-web/src/export.ts", app),
        ("typescript/packages/pwa-web/src/sw.ts", app),
        ("typescript/packages/auth-web/src/oidc-client.ts", app),
        ("web/src/api.test.ts", app),
    ])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "mobile/src/screens/list.tsx:2: ob-raw-fetch",
            "mobile/src/screens/list.tsx:4: ob-raw-fetch",
            "web/src/api.ts:2: ob-raw-fetch",
            "web/src/api.ts:4: ob-raw-fetch",
        ]
    );
    Ok(())
}

#[test]
fn ob_l10_rejects_tracing_in_domain_crates_only() -> Result<()> {
    let manifest = r#"[package]
name = "shop-domain"
version = "0.1.0"

[dependencies]
serde.workspace = true
tracing.workspace = true

[dev-dependencies]
tracing-subscriber = "0.3"
"#;
    let (code, findings) = operability(&[
        ("backend/crates/shop-domain/Cargo.toml", manifest),
        ("rust/crates/baukit-core/Cargo.toml", manifest),
        ("backend/crates/shop-services/Cargo.toml", manifest),
        ("rust/crates/baukit-http/Cargo.toml", manifest),
    ])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/crates/shop-domain/Cargo.toml:7: ob-domain-tracing",
            "rust/crates/baukit-core/Cargo.toml:7: ob-domain-tracing",
        ]
    );

    let (code, findings) = operability(&[(
        "backend/crates/shop-domain/Cargo.toml",
        "[package]\nname = \"shop-domain\"\nversion = \"0.1.0\"\n\n[dependencies]\nthiserror.workspace = true\n\n[dev-dependencies]\ntracing-subscriber = \"0.3\"\n",
    )])?;
    ensure!(code == CLEAN_EXIT, "{findings:?}");
    Ok(())
}

#[test]
fn ob_l12_keeps_debug_fields_at_debug_and_never_fields_out_of_rust_logs() -> Result<()> {
    let (code, findings) = operability(&[(
        "backend/src/items.rs",
        r#"fn log(owner: &str, error: &Error, addr: IpAddr) {
    debug!(owner_id = %owner, error.message = %error, "item load failed");
    info!(item_id = %id, "item loaded");
    error!(owner_id = %owner, "item load failed");
    warn!(error.message = %error, "item load failed");
    debug!(ip = %addr, "request seen");
    trace!(%user_agent, "request seen");
}
"#,
    )])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "backend/src/items.rs:4: ob-log-debug-field",
            "backend/src/items.rs:5: ob-log-debug-field",
            "backend/src/items.rs:6: ob-log-never-field",
            "backend/src/items.rs:7: ob-log-never-field",
        ]
    );
    Ok(())
}

#[test]
fn ob_l12_keeps_debug_fields_inside_build_debug_attributes_on_the_client() -> Result<()> {
    let (code, findings) = operability(&[(
        "typescript/packages/telemetry-web/src/attributes.ts",
        r"export function buildDebugAttributes(error: Error): Attributes {
  return { 'error.message': error.message, stack: error.stack ?? '' };
}
export function buildErrorAttributes(error: Error): Attributes {
  return { 'error.type': error.name, stack: error.stack ?? '' };
}
export function report(span: Span, error: Error): void {
  span.setAttributes({ 'error.type': error.name, userAgent: navigator.userAgent });
}
const clock = { deviceId: 'device-a', ownerId: 'owner-a' };
",
    )])?;
    assert_eq!(code, FINDINGS_EXIT);
    assert_eq!(
        findings,
        [
            "typescript/packages/telemetry-web/src/attributes.ts:5: ob-ts-debug-field",
            "typescript/packages/telemetry-web/src/attributes.ts:8: ob-ts-never-field",
        ]
    );
    Ok(())
}

#[derive(serde::Deserialize)]
struct LogFields {
    debug: FieldList,
    never: FieldList,
}

#[derive(serde::Deserialize)]
struct FieldList {
    fields: Vec<String>,
}

fn log_fields() -> Result<LogFields> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lint/log-fields.toml");
    Ok(toml::from_str(&fs::read_to_string(path)?)?)
}

/// snake_case to camelCase, the spelling TypeScript code uses for the same field.
fn camel_case(field: &str) -> String {
    let mut parts = field.split('_');
    let head = parts.next().unwrap_or_default().to_owned();
    parts.fold(head, |mut camel, part| {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            camel.extend(first.to_uppercase());
            camel.push_str(chars.as_str());
        }
        camel
    })
}

/// Every name in `lint/log-fields.toml` is caught by the rules, so the list and the rules agree.
#[test]
fn ob_l12_rules_cover_every_field_in_the_log_fields_list() -> Result<()> {
    let LogFields { debug, never } = log_fields()?;
    let mut files = Vec::new();
    let mut expected = Vec::new();
    for (index, field) in debug.fields.iter().chain(&never.fields).enumerate() {
        let is_debug = index < debug.fields.len();
        let (rust_rule, ts_rule) = if is_debug {
            ("ob-log-debug-field", "ob-ts-debug-field")
        } else {
            ("ob-log-never-field", "ob-ts-never-field")
        };
        let level = if is_debug { "info" } else { "debug" };
        let rust = format!("backend/src/f{index:02}.rs");
        files.push((
            rust.clone(),
            format!("fn f() {{\n    {level}!({field} = %value, \"seen\");\n}}\n"),
        ));
        expected.push(format!("{rust}:2: {rust_rule}"));
        let mut keys = vec![format!("'{field}'")];
        if !field.contains('.') && field.contains('_') {
            keys.push(camel_case(field));
        }
        for (variant, key) in keys.iter().enumerate() {
            let ts = format!("web/src/f{index:02}_{variant}.ts");
            files.push((
                ts.clone(),
                format!("export function report(span: Span): void {{\n  span.setAttributes({{ {key}: value }});\n}}\n"),
            ));
            expected.push(format!("{ts}:2: {ts_rule}"));
        }
    }
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, content)| (path.as_str(), content.as_str()))
        .collect();
    let (code, mut findings) = operability(&borrowed)?;
    assert_eq!(code, FINDINGS_EXIT);
    findings.sort();
    expected.sort();
    assert_eq!(findings, expected);
    Ok(())
}
