use std::{
    fmt,
    time::{Duration, Instant},
};

use reqwest::Url;
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader},
    net::TcpStream,
};

use super::RedisTestError;

const REDIS_DEFAULT_PORT: u16 = 6379;
const ALLOCATOR_INIT_KEY: &str = "baukit:test:free_dbs:init";
const ALLOCATOR_SET_KEY: &str = "baukit:test:free_dbs";
const MAX_SHARED_DATABASES: u16 = 511;
const DEFAULT_DATABASES: u16 = 16;
const READINESS_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);
const READINESS_POLL_INTERVAL: Duration = Duration::from_millis(100);
const DROP_TIMEOUT: Duration = Duration::from_secs(5);

const ALLOCATE_LUA: &str = "\
if redis.call('EXISTS', KEYS[1]) == 0 then \
  local n = tonumber(ARGV[1]) \
  for i = 1, n do \
    redis.call('SADD', KEYS[2], tostring(i)) \
  end \
  redis.call('SET', KEYS[1], '1') \
end \
return redis.call('SPOP', KEYS[2])";

#[derive(Clone)]
pub(super) struct SharedRedisServer {
    host: String,
    port: u16,
    username: Option<String>,
    password: Option<String>,
    base_url: Url,
}

impl SharedRedisServer {
    pub(super) fn parse(url: &str) -> Result<Self, RedisTestError> {
        let base_url = Url::parse(url).map_err(|_| RedisTestError::InvalidConnectionUrl)?;
        if base_url.scheme() != "redis" {
            return Err(RedisTestError::InvalidConnectionUrl);
        }
        let host = base_url
            .host_str()
            .filter(|host| !host.is_empty())
            .ok_or(RedisTestError::InvalidConnectionUrl)?
            .to_owned();
        let port = base_url.port().unwrap_or(REDIS_DEFAULT_PORT);
        let username = (!base_url.username().is_empty()).then(|| base_url.username().to_owned());
        let password = base_url.password().map(str::to_owned);
        Ok(Self {
            host,
            port,
            username,
            password,
            base_url,
        })
    }

    fn url_for_db(&self, db: u16) -> String {
        let mut url = self.base_url.clone();
        url.set_path(&format!("/{db}"));
        url.into()
    }

    fn socket_address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

pub(super) struct SharedRedisDatabase {
    server: SharedRedisServer,
    db: u16,
    connection_url: String,
    released: bool,
}

impl SharedRedisDatabase {
    pub(super) async fn acquire(server_url: &str) -> Result<Self, RedisTestError> {
        let server = SharedRedisServer::parse(server_url)?;
        let mut connection = connect_when_ready(&server).await?;
        let db_count = query_database_count(&mut connection).await;
        if db_count < 2 {
            return Err(RedisTestError::SharedServer(format!(
                "shared Redis server exposes only {db_count} database(s); need at least 2"
            )));
        }
        let max_db = (db_count - 1).min(MAX_SHARED_DATABASES);
        expect_ok(connection.command(&["SELECT", "0"]).await?)?;
        let max_db_text = max_db.to_string();
        let reply = connection
            .command(&[
                "EVAL",
                ALLOCATE_LUA,
                "2",
                ALLOCATOR_INIT_KEY,
                ALLOCATOR_SET_KEY,
                &max_db_text,
            ])
            .await?;
        let db = match reply {
            RespValue::BulkString(text) => text.parse::<u16>().map_err(|_| {
                RedisTestError::SharedServer(format!(
                    "shared Redis allocator returned non-numeric db index: {text}"
                ))
            })?,
            RespValue::Null => {
                return Err(RedisTestError::SharedServer(
                    "all shared Redis databases are currently in use".to_owned(),
                ));
            }
            RespValue::Error(message) => return Err(RedisTestError::SharedServer(message)),
            other => {
                return Err(RedisTestError::SharedServer(format!(
                    "unexpected allocator reply: {other:?}"
                )));
            }
        };
        let db_text = db.to_string();
        if let Err(error) = reset_selected_db(&mut connection, &db_text).await {
            let _ = return_slot(&mut connection, &db_text).await;
            return Err(error);
        }
        let connection_url = server.url_for_db(db);
        Ok(Self {
            server,
            db,
            connection_url,
            released: false,
        })
    }

    pub(super) fn connection_url(&self) -> &str {
        &self.connection_url
    }

    #[cfg(test)]
    pub(super) const fn db(&self) -> u16 {
        self.db
    }

    pub(super) fn keep(mut self) {
        self.released = true;
    }
}

impl fmt::Debug for SharedRedisDatabase {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SharedRedisDatabase")
            .field("db", &self.db)
            .finish_non_exhaustive()
    }
}

impl Drop for SharedRedisDatabase {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        let server = self.server.clone();
        let db = self.db;
        let cleanup = std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            let _ = runtime.block_on(async {
                tokio::time::timeout(DROP_TIMEOUT, release_db(&server, db)).await
            });
        });
        let _ = cleanup.join();
    }
}

async fn reset_selected_db(
    connection: &mut RespConnection,
    db: &str,
) -> Result<(), RedisTestError> {
    expect_ok(connection.command(&["SELECT", db]).await?)?;
    expect_ok(connection.command(&["FLUSHDB"]).await?)?;
    Ok(())
}

async fn return_slot(connection: &mut RespConnection, db: &str) -> Result<(), RedisTestError> {
    expect_ok(connection.command(&["SELECT", "0"]).await?)?;
    match connection.command(&["SADD", ALLOCATOR_SET_KEY, db]).await? {
        RespValue::Integer(_) => Ok(()),
        RespValue::Error(message) => Err(RedisTestError::SharedServer(message)),
        other => Err(RedisTestError::SharedServer(format!(
            "unexpected SADD reply: {other:?}"
        ))),
    }
}

async fn release_db(server: &SharedRedisServer, db: u16) -> Result<(), RedisTestError> {
    let mut connection = connect_once(server).await?;
    let db_text = db.to_string();
    let _ = reset_selected_db(&mut connection, &db_text).await;
    return_slot(&mut connection, &db_text).await
}

async fn query_database_count(connection: &mut RespConnection) -> u16 {
    let Ok(RespValue::Array(items)) = connection.command(&["CONFIG", "GET", "databases"]).await
    else {
        return DEFAULT_DATABASES;
    };
    let Some(RespValue::BulkString(value)) = items.get(1) else {
        return DEFAULT_DATABASES;
    };
    value.parse::<u16>().unwrap_or(DEFAULT_DATABASES)
}

async fn connect_when_ready(server: &SharedRedisServer) -> Result<RespConnection, RedisTestError> {
    connect_within(server, READINESS_TIMEOUT, CONNECT_ATTEMPT_TIMEOUT).await
}

async fn connect_within(
    server: &SharedRedisServer,
    readiness: Duration,
    attempt: Duration,
) -> Result<RespConnection, RedisTestError> {
    let deadline = Instant::now() + readiness;
    loop {
        let error = match tokio::time::timeout(attempt, connect_and_ping(server)).await {
            Ok(Ok(connection)) => return Ok(connection),
            Ok(Err(error)) => error,
            Err(_) => RedisTestError::SharedServer(format!(
                "no Redis reply from {} within {attempt:?}",
                server.socket_address()
            )),
        };
        if Instant::now() >= deadline {
            return Err(error);
        }
        tokio::time::sleep(READINESS_POLL_INTERVAL).await;
    }
}

async fn connect_and_ping(server: &SharedRedisServer) -> Result<RespConnection, RedisTestError> {
    let mut connection = connect_once(server).await?;
    match connection.command(&["PING"]).await? {
        RespValue::SimpleString(reply) if reply == "PONG" => Ok(connection),
        RespValue::BulkString(reply) if reply == "PONG" => Ok(connection),
        RespValue::Error(message) => Err(RedisTestError::SharedServer(message)),
        other => Err(RedisTestError::SharedServer(format!(
            "unexpected PING reply: {other:?}"
        ))),
    }
}

async fn connect_once(server: &SharedRedisServer) -> Result<RespConnection, RedisTestError> {
    let stream = TcpStream::connect(server.socket_address())
        .await
        .map_err(|error| {
            RedisTestError::SharedServer(format!(
                "could not connect to shared Redis at {}: {error}",
                server.socket_address()
            ))
        })?;
    let mut connection = RespConnection::new(stream);
    if let Some(password) = &server.password {
        let reply = match &server.username {
            Some(username) => connection.command(&["AUTH", username, password]).await?,
            None => connection.command(&["AUTH", password]).await?,
        };
        expect_ok(reply)?;
    }
    Ok(connection)
}

fn expect_ok(reply: RespValue) -> Result<(), RedisTestError> {
    match reply {
        RespValue::SimpleString(text) if text == "OK" => Ok(()),
        RespValue::Error(message) => Err(RedisTestError::SharedServer(message)),
        other => Err(RedisTestError::SharedServer(format!(
            "expected OK from shared Redis, got {other:?}"
        ))),
    }
}

pub(super) fn redacted_url(url: &str) -> String {
    let Ok(mut parsed) = Url::parse(url) else {
        return "<invalid-url>".to_owned();
    };
    if parsed.password().is_some() {
        let _ = parsed.set_password(Some("redacted"));
    }
    parsed.into()
}

#[derive(Debug, Eq, PartialEq)]
enum RespValue {
    SimpleString(String),
    Error(String),
    Integer(i64),
    BulkString(String),
    Array(Vec<RespValue>),
    Null,
}

struct RespConnection {
    stream: BufReader<TcpStream>,
}

impl RespConnection {
    fn new(stream: TcpStream) -> Self {
        Self {
            stream: BufReader::new(stream),
        }
    }

    async fn command(&mut self, args: &[&str]) -> Result<RespValue, RedisTestError> {
        let mut encoded = Vec::new();
        encoded.extend_from_slice(format!("*{}\r\n", args.len()).as_bytes());
        for arg in args {
            encoded.extend_from_slice(format!("${}\r\n", arg.len()).as_bytes());
            encoded.extend_from_slice(arg.as_bytes());
            encoded.extend_from_slice(b"\r\n");
        }
        self.stream.get_mut().write_all(&encoded).await?;
        self.stream.get_mut().flush().await?;
        self.read_value().await
    }

    async fn read_value(&mut self) -> Result<RespValue, RedisTestError> {
        let line = self.read_line().await?;
        let prefix = line.as_bytes().first().copied().ok_or_else(|| {
            RedisTestError::SharedServer("empty RESP reply from shared Redis".to_owned())
        })?;
        let rest = line.get(1..).unwrap_or_default();
        if prefix == b'*' {
            return self.read_array(rest).await;
        }
        self.read_scalar(prefix, rest).await
    }

    async fn read_scalar(&mut self, prefix: u8, rest: &str) -> Result<RespValue, RedisTestError> {
        match prefix {
            b'+' => Ok(RespValue::SimpleString(rest.to_owned())),
            b'-' => Ok(RespValue::Error(rest.to_owned())),
            b':' => {
                let value = rest.parse::<i64>().map_err(|_| {
                    RedisTestError::SharedServer(format!("invalid RESP integer: {rest}"))
                })?;
                Ok(RespValue::Integer(value))
            }
            b'$' => self.read_bulk_string(rest).await,
            other => Err(RedisTestError::SharedServer(format!(
                "unsupported RESP type byte: {other}"
            ))),
        }
    }

    async fn read_bulk_string(&mut self, header: &str) -> Result<RespValue, RedisTestError> {
        let length = header.parse::<i64>().map_err(|_| {
            RedisTestError::SharedServer(format!("invalid RESP bulk length: {header}"))
        })?;
        if length < 0 {
            return Ok(RespValue::Null);
        }
        let length = usize::try_from(length).map_err(|_| {
            RedisTestError::SharedServer(format!("RESP bulk length out of range: {length}"))
        })?;
        let mut buffer = vec![0_u8; length];
        self.stream.read_exact(&mut buffer).await?;
        let mut crlf = [0_u8; 2];
        self.stream.read_exact(&mut crlf).await?;
        Ok(RespValue::BulkString(
            String::from_utf8_lossy(&buffer).into_owned(),
        ))
    }

    async fn read_array(&mut self, header: &str) -> Result<RespValue, RedisTestError> {
        let count = header.parse::<i64>().map_err(|_| {
            RedisTestError::SharedServer(format!("invalid RESP array length: {header}"))
        })?;
        if count < 0 {
            return Ok(RespValue::Null);
        }
        let count = usize::try_from(count).map_err(|_| {
            RedisTestError::SharedServer(format!("RESP array length out of range: {count}"))
        })?;
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            let line = self.read_line().await?;
            let prefix = line.as_bytes().first().copied().ok_or_else(|| {
                RedisTestError::SharedServer("empty RESP array item from shared Redis".to_owned())
            })?;
            let rest = line.get(1..).unwrap_or_default();
            items.push(self.read_scalar(prefix, rest).await?);
        }
        Ok(RespValue::Array(items))
    }

    async fn read_line(&mut self) -> Result<String, RedisTestError> {
        let mut line = String::new();
        let read = self.stream.read_line(&mut line).await?;
        if read == 0 {
            return Err(RedisTestError::SharedServer(
                "shared Redis closed the connection unexpectedly".to_owned(),
            ));
        }
        while line.ends_with(['\r', '\n']) {
            line.pop();
        }
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};

    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn parses_valid_shared_redis_urls_and_rewrites_db_path() -> Result<(), RedisTestError> {
        let server = SharedRedisServer::parse("redis://127.0.0.1:56379")?;
        assert_eq!(server.url_for_db(7), "redis://127.0.0.1:56379/7");
        let with_db = SharedRedisServer::parse("redis://127.0.0.1:56379/0")?;
        assert_eq!(with_db.url_for_db(42), "redis://127.0.0.1:56379/42");
        let default_port = SharedRedisServer::parse("redis://localhost")?;
        assert_eq!(default_port.port, 6379);
        assert_eq!(default_port.url_for_db(3), "redis://localhost/3");
        Ok(())
    }

    #[test]
    fn rejects_unsupported_or_invalid_shared_redis_urls() {
        for bad in [
            "not a url",
            "rediss://127.0.0.1:6379",
            "redis+sentinel://127.0.0.1:26379/mymaster",
            "http://127.0.0.1:6379",
            "redis://",
        ] {
            assert!(
                matches!(
                    SharedRedisServer::parse(bad),
                    Err(RedisTestError::InvalidConnectionUrl)
                ),
                "accepted {bad:?}"
            );
        }
    }

    #[test]
    fn redacted_url_hides_passwords() {
        assert_eq!(
            redacted_url("redis://user:super-secret@127.0.0.1:6379/4"),
            "redis://user:redacted@127.0.0.1:6379/4"
        );
        assert_eq!(
            redacted_url("redis://127.0.0.1:6379/4"),
            "redis://127.0.0.1:6379/4"
        );
    }

    struct MockRedisState {
        free_dbs: BTreeSet<u16>,
        initialized: bool,
        flushed: Vec<u16>,
        databases: u16,
    }

    async fn read_command(reader: &mut BufReader<TcpStream>) -> Option<Vec<String>> {
        let mut header = String::new();
        if reader.read_line(&mut header).await.ok()? == 0 {
            return None;
        }
        let argc: usize = header.trim().strip_prefix('*')?.parse().ok()?;
        let mut args = Vec::with_capacity(argc);
        for _ in 0..argc {
            let mut len_line = String::new();
            reader.read_line(&mut len_line).await.ok()?;
            let len: usize = len_line.trim().strip_prefix('$')?.parse().ok()?;
            let mut buf = vec![0_u8; len];
            reader.read_exact(&mut buf).await.ok()?;
            let mut crlf = [0_u8; 2];
            reader.read_exact(&mut crlf).await.ok()?;
            args.push(String::from_utf8_lossy(&buf).into_owned());
        }
        Some(args)
    }

    async fn start_mock_redis(
        databases: u16,
    ) -> Result<(String, Arc<Mutex<MockRedisState>>), std::io::Error> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let state = Arc::new(Mutex::new(MockRedisState {
            free_dbs: BTreeSet::new(),
            initialized: false,
            flushed: Vec::new(),
            databases,
        }));
        let server_state = Arc::clone(&state);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let state = Arc::clone(&server_state);
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut selected_db = 0_u16;
                    while let Some(args) = read_command(&mut reader).await {
                        let cmd = args.first().map(String::as_str).unwrap_or_default();
                        let reply = match cmd {
                            "PING" => "+PONG\r\n".to_owned(),
                            "CONFIG" => {
                                let dbs = state.lock().expect("lock").databases.to_string();
                                format!("*2\r\n$9\r\ndatabases\r\n${}\r\n{dbs}\r\n", dbs.len())
                            }
                            "SELECT" => {
                                selected_db = args
                                    .get(1)
                                    .and_then(|value| value.parse::<u16>().ok())
                                    .unwrap_or(0);
                                "+OK\r\n".to_owned()
                            }
                            "FLUSHDB" => {
                                state.lock().expect("lock").flushed.push(selected_db);
                                "+OK\r\n".to_owned()
                            }
                            "EVAL" => {
                                let max_db = args
                                    .get(5)
                                    .and_then(|value| value.parse::<u16>().ok())
                                    .unwrap_or(0);
                                let mut guard = state.lock().expect("lock");
                                if !guard.initialized {
                                    for db in 1..=max_db {
                                        guard.free_dbs.insert(db);
                                    }
                                    guard.initialized = true;
                                }
                                match guard.free_dbs.pop_first() {
                                    Some(db) => {
                                        let text = db.to_string();
                                        format!("${}\r\n{text}\r\n", text.len())
                                    }
                                    None => "$-1\r\n".to_owned(),
                                }
                            }
                            "SADD" => {
                                if let Some(db) =
                                    args.get(2).and_then(|value| value.parse::<u16>().ok())
                                {
                                    state.lock().expect("lock").free_dbs.insert(db);
                                }
                                ":1\r\n".to_owned()
                            }
                            _ => "-ERR unsupported\r\n".to_owned(),
                        };
                        if reader.get_mut().write_all(reply.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        Ok((format!("redis://{address}"), state))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn allocates_distinct_dbs_flushes_and_releases_on_drop()
    -> Result<(), Box<dyn std::error::Error>> {
        let (url, state) = start_mock_redis(4).await?;
        let first = SharedRedisDatabase::acquire(&url).await?;
        let second = SharedRedisDatabase::acquire(&url).await?;
        let third = SharedRedisDatabase::acquire(&url).await?;
        assert_ne!(first.db(), second.db());
        assert_ne!(second.db(), third.db());
        assert!(
            first
                .connection_url()
                .ends_with(&format!("/{}", first.db()))
        );

        let exhausted = SharedRedisDatabase::acquire(&url).await;
        assert!(matches!(exhausted, Err(RedisTestError::SharedServer(_))));

        let released_db = first.db();
        drop(first);
        let reused = SharedRedisDatabase::acquire(&url).await?;
        assert_eq!(reused.db(), released_db);

        let flushed = state.lock().expect("lock").flushed.clone();
        assert!(flushed.contains(&released_db));
        drop((second, third, reused));
        assert_eq!(state.lock().expect("lock").free_dbs.len(), 3);
        Ok(())
    }

    #[tokio::test]
    async fn silent_peer_fails_at_readiness_deadline() -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let server = SharedRedisServer::parse(&format!("redis://{}", listener.local_addr()?))?;
        let silent = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        let started = Instant::now();
        let result = connect_within(
            &server,
            Duration::from_millis(300),
            Duration::from_millis(80),
        )
        .await;
        silent.abort();
        assert!(matches!(result, Err(RedisTestError::SharedServer(_))));
        assert!(started.elapsed() < Duration::from_secs(5));
        Ok(())
    }
}
