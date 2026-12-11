//! SyncPull simulation: a sync server over `MemorySyncStore` and a pulling client talk HTTP/1.1
//! through turmoil's simulated network. The server's writer stamps one revision on several
//! rows, deletes rows and erases the owner while the network partitions, holds and delays
//! messages. Once the writer stops and the network heals, the client's replica must equal the
//! rows the writer left, and its cursor never moves back between resyncs.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    net::{IpAddr, Ipv4Addr},
    num::NonZeroUsize,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use baukit_core::rng::{Rng, SplitMixRng};
use baukit_sim::{SeedPlan, SimError, SimFailure, SimTrace, Violation};
use baukit_sync::{
    memory::{MemorySyncError, MemorySyncStore, MemorySyncWrite},
    pull::PullCursor,
};
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Incoming},
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use uuid::Uuid;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

const SERVER: &str = "server";
const CLIENT: &str = "client";
const PORT: u16 = 8080;
const TABLES: usize = 2;
const ROW_IDS: u64 = 6;
const WRITES: usize = 16;
const PAGE_LIMIT: usize = 2;
const DEFAULT_SEEDS: u64 = 200;
const ERASE_PERCENT: u64 = 4;
const DELETE_PERCENT: u64 = 20;
const SECOND_ROW_PERCENT: u64 = 50;
const PERCENT: u64 = 100;
const MAX_WRITE_GAP_MS: u64 = 600;
const MAX_POLL_GAP_MS: u64 = 300;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_AFTER: Duration = Duration::from_millis(250);
const FAULTS_UNTIL: Duration = Duration::from_secs(8);
const SIMULATION: Duration = Duration::from_secs(120);
const FAULT_PER_MILLE_TICK: u64 = 40;
const TICK: Duration = Duration::from_millis(5);
const PER_MILLE: u64 = 1_000;

/// What the writer left: row id to value, deleted rows removed.
type Expected = Arc<Mutex<BTreeMap<Uuid, i64>>>;

#[derive(Clone)]
struct Shared {
    store: MemorySyncStore,
    owner: Uuid,
    expected: Expected,
    writer_done: Arc<AtomicBool>,
    log: Arc<Mutex<String>>,
}

impl Shared {
    fn new(seed: u64) -> Self {
        let owner = Uuid::from_u64_pair(seed, u64::MAX);
        let store = MemorySyncStore::new(TABLES);
        store.ensure_owner(owner);
        Self {
            store,
            owner,
            expected: Arc::default(),
            writer_done: Arc::default(),
            log: Arc::default(),
        }
    }

    fn note(&self, line: &str) {
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        log.push_str(line);
        log.push('\n');
    }
}

fn below(rng: &mut SplitMixRng, bound: u64) -> u64 {
    if bound == 0 {
        return 0;
    }
    rng.next_u64() % bound
}

fn row_id(seed: u64, index: u64) -> Uuid {
    Uuid::from_u64_pair(seed, index)
}

fn table_of(id: Uuid) -> usize {
    usize::from(id.as_bytes()[15] % 2)
}

async fn write_rows(shared: Shared, seed: u64) -> Result<(), BoxError> {
    let mut rng = SplitMixRng::with_seed(seed ^ 0x5752_4954_4552);
    for _ in 0..WRITES {
        tokio::time::sleep(Duration::from_millis(below(&mut rng, MAX_WRITE_GAP_MS))).await;
        if below(&mut rng, PERCENT) < ERASE_PERCENT {
            shared.store.erase_rows_keeping_counter(shared.owner)?;
            lock(&shared.expected).clear();
            shared.note("erase");
            continue;
        }
        let first = below(&mut rng, ROW_IDS);
        let table = table_of(row_id(seed, first));
        let mut ids = vec![row_id(seed, first)];
        if below(&mut rng, PERCENT) < SECOND_ROW_PERCENT {
            let second = (first + 2) % ROW_IDS;
            if table_of(row_id(seed, second)) == table {
                ids.push(row_id(seed, second));
            }
        }
        let value = i64::try_from(below(&mut rng, PER_MILLE)).unwrap_or(0);
        let deleted = below(&mut rng, PERCENT) < DELETE_PERCENT;
        let writes: Vec<MemorySyncWrite> = ids
            .iter()
            .map(|&id| MemorySyncWrite { id, value, deleted })
            .collect();
        let revision = shared.store.write(shared.owner, table, &writes)?;
        let mut expected = lock(&shared.expected);
        for id in ids {
            if deleted {
                expected.remove(&id);
            } else {
                expected.insert(id, value);
            }
        }
        drop(expected);
        shared.note(&format!(
            "write r{revision} t{table} n{} d{deleted}",
            writes.len()
        ));
    }
    shared.writer_done.store(true, Ordering::SeqCst);
    Ok(())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn serve(shared: Shared) -> Result<(), BoxError> {
    let listener =
        turmoil::net::TcpListener::bind((IpAddr::from(Ipv4Addr::UNSPECIFIED), PORT)).await?;
    loop {
        let (stream, _) = listener.accept().await?;
        let shared = shared.clone();
        tokio::spawn(async move {
            let service = service_fn(move |request| {
                let shared = shared.clone();
                async move { Ok::<_, hyper::Error>(answer(&shared, &request)) }
            });
            hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await
        });
    }
}

fn answer(shared: &Shared, request: &Request<Incoming>) -> Response<Full<Bytes>> {
    let Some(query) = request.uri().query().and_then(parse_query) else {
        return reply(StatusCode::BAD_REQUEST, String::new());
    };
    let (cursor, pass_horizon) = query;
    let Some(limit) = NonZeroUsize::new(PAGE_LIMIT) else {
        return reply(StatusCode::INTERNAL_SERVER_ERROR, String::new());
    };
    match shared.store.pull(shared.owner, cursor, pass_horizon, limit) {
        Ok(page) => {
            let mut body = format!(
                "next {} {}\nmore {}\npass {}\n",
                page.page.next.revision,
                page.page.next.id,
                u8::from(page.page.more),
                page.pass_horizon
                    .map_or_else(|| "-".to_owned(), |pass| pass.to_string()),
            );
            for row in &page.page.rows {
                let _ = writeln!(
                    body,
                    "row {} {} {} {}",
                    row.revision,
                    row.id,
                    row.value,
                    u8::from(row.deleted)
                );
            }
            reply(StatusCode::OK, body)
        }
        Err(MemorySyncError::Pull(_)) => reply(StatusCode::CONFLICT, String::new()),
        Err(error) => reply(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

fn reply(status: StatusCode, body: String) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(body)));
    *response.status_mut() = status;
    response
}

fn parse_query(query: &str) -> Option<(PullCursor, Option<i64>)> {
    let mut revision = None;
    let mut id = None;
    let mut pass = None;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "rev" => revision = value.parse().ok(),
            "id" => id = value.parse().ok(),
            "pass" => {
                pass = Some(if value == "-" {
                    None
                } else {
                    Some(value.parse().ok()?)
                })
            }
            _ => return None,
        }
    }
    Some((
        PullCursor {
            revision: revision?,
            id: id?,
        },
        pass?,
    ))
}

struct Page {
    next: PullCursor,
    more: bool,
    pass_horizon: Option<i64>,
    rows: Vec<(i64, Uuid, i64, bool)>,
}

enum Pulled {
    Page(Page),
    Resync,
}

async fn pull(cursor: PullCursor, pass_horizon: Option<i64>) -> Result<Pulled, BoxError> {
    let stream = turmoil::net::TcpStream::connect((SERVER, PORT)).await?;
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(connection);
    let pass = pass_horizon.map_or_else(|| "-".to_owned(), |pass| pass.to_string());
    let request = Request::get(format!(
        "/pull?rev={}&id={}&pass={pass}",
        cursor.revision, cursor.id
    ))
    .header(hyper::header::HOST, SERVER)
    .body(Full::new(Bytes::new()))?;
    let response = sender.send_request(request).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    if status == StatusCode::CONFLICT {
        return Ok(Pulled::Resync);
    }
    if status != StatusCode::OK {
        return Err(format!("pull answered {status}").into());
    }
    parse_page(std::str::from_utf8(&body)?)
        .map(Pulled::Page)
        .ok_or_else(|| "unreadable page".into())
}

fn parse_page(body: &str) -> Option<Page> {
    let mut lines = body.lines();
    let mut next = lines.next()?.strip_prefix("next ")?.split(' ');
    let next = PullCursor {
        revision: next.next()?.parse().ok()?,
        id: next.next()?.parse().ok()?,
    };
    let more = lines.next()?.strip_prefix("more ")? == "1";
    let pass = lines.next()?.strip_prefix("pass ")?;
    let pass_horizon = if pass == "-" {
        None
    } else {
        Some(pass.parse().ok()?)
    };
    let rows = lines
        .map(|line| {
            let mut fields = line.strip_prefix("row ")?.split(' ');
            Some((
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
                fields.next()? == "1",
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Page {
        next,
        more,
        pass_horizon,
        rows,
    })
}

async fn sync_client(shared: Shared, seed: u64) -> Result<(), BoxError> {
    let mut rng = SplitMixRng::with_seed(seed ^ 0x434C_4945_4E54);
    let mut replica = BTreeMap::<Uuid, i64>::new();
    let mut cursor = PullCursor::START;
    let mut pass_horizon = None;
    loop {
        let writer_done = shared.writer_done.load(Ordering::SeqCst);
        let pulled = tokio::time::timeout(REQUEST_TIMEOUT, pull(cursor, pass_horizon)).await;
        let page = match pulled {
            Ok(Ok(Pulled::Page(page))) => page,
            Ok(Ok(Pulled::Resync)) => {
                replica.clear();
                cursor = PullCursor::START;
                pass_horizon = None;
                shared.note("resync");
                continue;
            }
            Ok(Err(_)) | Err(_) => {
                tokio::time::sleep(RETRY_AFTER).await;
                continue;
            }
        };
        if page.next < cursor {
            return Err(Violation::new(format!(
                "cursor moved back from {cursor:?} to {:?}",
                page.next
            ))
            .into());
        }
        for &(revision, id, value, deleted) in &page.rows {
            if PullCursor::after_row(revision, id) <= cursor {
                return Err(Violation::new(format!(
                    "row {id} at r{revision} is at or before {cursor:?}"
                ))
                .into());
            }
            if deleted {
                replica.remove(&id);
            } else {
                replica.insert(id, value);
            }
        }
        shared.note(&format!(
            "page {} rows to r{}",
            page.rows.len(),
            page.next.revision
        ));
        cursor = page.next;
        pass_horizon = page.pass_horizon;
        if page.more {
            continue;
        }
        if writer_done {
            break;
        }
        tokio::time::sleep(Duration::from_millis(
            below(&mut rng, MAX_POLL_GAP_MS).saturating_add(1),
        ))
        .await;
    }
    let expected = lock(&shared.expected).clone();
    if replica != expected {
        return Err(Violation::new(format!(
            "replica {replica:?} differs from the rows written {expected:?}"
        ))
        .into());
    }
    Ok(())
}

fn widen(error: BoxError) -> Box<dyn std::error::Error> {
    error
}

fn inject_fault(sim: &turmoil::Sim<'_>, rng: &mut SplitMixRng, partitioned: &mut bool) {
    if below(rng, PER_MILLE) >= FAULT_PER_MILLE_TICK {
        return;
    }
    if *partitioned {
        sim.repair(CLIENT, SERVER);
        *partitioned = false;
        return;
    }
    match below(rng, 3) {
        0 => {
            sim.partition(CLIENT, SERVER);
            *partitioned = true;
        }
        1 => sim.hold(CLIENT, SERVER),
        _ => sim.release(CLIENT, SERVER),
    }
}

/// Runs one seed and returns the client's and writer's log.
fn run_sync_seed(seed: u64) -> Result<String, SimFailure> {
    let fail = |message: String| SimFailure {
        seed,
        step: 0,
        violation: Violation::new(message),
        recent: Vec::new(),
        trace: SimTrace::new(),
    };
    let shared = Shared::new(seed);
    let mut sim = turmoil::Builder::new()
        .rng_seed(seed)
        .simulation_duration(SIMULATION)
        .tick_duration(TICK)
        .min_message_latency(Duration::from_millis(1))
        .max_message_latency(Duration::from_millis(80))
        .build();
    let server = shared.clone();
    sim.host(SERVER, move || {
        let server = server.clone();
        async move {
            tokio::spawn(write_rows(server.clone(), seed));
            serve(server).await.map_err(widen)
        }
    });
    let client = shared.clone();
    sim.client(CLIENT, async move {
        sync_client(client, seed).await.map_err(widen)
    });
    let mut rng = SplitMixRng::with_seed(seed);
    let mut partitioned = false;
    let mut healed = false;
    loop {
        if sim.elapsed() < FAULTS_UNTIL {
            inject_fault(&sim, &mut rng, &mut partitioned);
        } else if !healed {
            sim.repair(CLIENT, SERVER);
            sim.release(CLIENT, SERVER);
            healed = true;
        }
        match sim.step() {
            Ok(true) => break,
            Ok(false) => {}
            Err(error) => return Err(fail(error.to_string())),
        }
    }
    let log = lock(&shared.log).clone();
    Ok(log)
}

fn seeds() -> Result<SeedPlan, SimError> {
    SeedPlan::from_env(DEFAULT_SEEDS).map_err(SimError::Seeds)
}

#[test]
fn sync_pull_converges_on_every_seed() -> Result<(), SimError> {
    let mut runs = 0_u64;
    let mut resyncs = 0_usize;
    for seed in seeds()?.seeds() {
        let log = run_sync_seed(seed).map_err(|failure| SimError::Failed(Box::new(failure)))?;
        runs += 1;
        resyncs += log.matches("resync").count();
    }
    assert!(
        runs < DEFAULT_SEEDS || resyncs > 0,
        "{runs} seeds never erased the owner during a pull"
    );
    Ok(())
}

#[test]
fn one_sync_seed_replays_the_same_run() -> Result<(), SimFailure> {
    let first = run_sync_seed(5)?;
    assert!(first.contains("page"), "{first}");
    assert_eq!(first, run_sync_seed(5)?);
    Ok(())
}
