{% if context.auth_oidc %}//! The API{% if context.worker %} and the worker{% endif %} as separate processes that log in to PostgreSQL as the app role.

use std::{error::Error, net::SocketAddr, time::Duration};

use axum::http::StatusCode;
use baukit_config::ShutdownConfig;
use baukit_test::{MockOidcServer, RedisTestOptions};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpStream,
};

use crate::support::{
    database,
    service_process::{ServiceProcess, config_env, free_loopback_address},
};

const AUDIENCE: &str = "{{ context.app_name }}-backend";
const SUBJECT: &str = "signed-in-subject";
const TOKEN_LIFETIME: Duration = Duration::from_secs(300);
const EXIT_MARGIN: Duration = Duration::from_secs(10);
{% if context.worker %}const JOBS_TIMEOUT: Duration = Duration::from_secs(60);
{% endif %}
struct Client {
    api: SocketAddr,
    token: String,
}

impl Client {
    async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let content = body.map(|body| body.to_string()).unwrap_or_default();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Authorization: Bearer {}\r\nIdempotency-Key: signed-in-key-0001\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{content}",
            self.token,
            content.len(),
        );
        let mut stream = TcpStream::connect(self.api).await?;
        stream.write_all(request.as_bytes()).await?;
        let mut response = String::new();
        stream.read_to_string(&mut response).await?;
        let (head, content) = response.split_once("\r\n\r\n").ok_or("no response head")?;
        let status = head.split(' ').nth(1).ok_or("no status")?.parse()?;
        Ok((status, serde_json::from_str(content)?))
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL and Redis"]
async fn an_account_lives_and_ends_without_rights_on_the_tables() -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = database::start().await?;
    let redis = RedisTestOptions::new().start().await?;
    let issuer = MockOidcServer::start().await?;
    let http = free_loopback_address(&[])?;
    let ops = free_loopback_address(&[http])?;
    let unused = free_loopback_address(&[http, ops])?;
    let workdir = tempfile::tempdir()?;
    let shared = [
        ("DATABASE__URL", database::app_url(&fixture)?.to_owned()),
        ("RATE_LIMIT__REDIS_URL", redis.connection_url().to_owned()),
        ("AUTH__ISSUER", issuer.issuer().to_owned()),
        ("AUTH__IDENTITY_ADMIN_BASE_URL", format!("http://{unused}")),
{% if context.web or context.pwa %}        ("AUTH__BROWSER_SESSION__ENABLED", "false".to_owned()),
{% endif %}        ("OPS__BIND_ADDRESS", ops.ip().to_string()),
        ("HTTP__BIND_ADDRESS", http.ip().to_string()),
        ("HTTP__PORT", http.port().to_string()),
    ]
    .map(|(key, value)| (config_env(key), value));
    let env_for = |ops: SocketAddr| {
        let port = (config_env("OPS__PORT"), ops.port().to_string());
        shared.iter().cloned().chain([port]).collect::<Vec<_>>()
    };
    let mut api = ServiceProcess::spawn(env!("CARGO_BIN_EXE_api"), workdir.path(), &env_for(ops))?;
    api.wait_until_ready(ops).await?;
{% if context.worker %}    let worker_ops = free_loopback_address(&[http, ops, unused])?;
    let mut worker = ServiceProcess::spawn(
        env!("CARGO_BIN_EXE_worker"),
        workdir.path(),
        &env_for(worker_ops),
    )?;
    worker.wait_until_ready(worker_ops).await?;
{% endif %}
    let session = issuer.issue_session(SUBJECT, AUDIENCE, TOKEN_LIFETIME)?;
    let client = Client {
        api: http,
        token: session.access_token().to_owned(),
    };
    let item = json!({ "name": "first" });
    let (status, body) = client.send("POST", "/items", Some(item)).await?;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = client
        .send("GET", "/sync/items?afterRevision=0", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["changes"][0]["name"], "first", "{body}");
    let granted = json!({ "decision": "granted", "policyVersion": "1" });
    let (status, body) = client
        .send("PUT", "/me/consents/analytics", Some(granted))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = client.send("GET", "/me/export", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let exports: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM baukit_audit_entries WHERE event_type = 'data_exported'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(exports, 1);
{% if context.worker %}    if let Err(open) = wait_for_jobs(&pool).await? {
        return Err(worker.failure(&format!("left jobs open: {open:?}")));
    }
{% endif %}
    let (status, body) = client.send("DELETE", "/me", None).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let (status, body) = client.send("GET", "/items", None).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["error"]["code"], "profile_erased", "{body}");
    api.terminate()?;
    let status = api
        .wait_for_exit(ShutdownConfig::default().drain_timeout + EXIT_MARGIN)
        .await?;
    if !status.success() {
        return Err(api.failure(&format!("exited with {status} after SIGTERM")));
    }
    Ok(())
}
{% if context.worker %}
/// Waits until the worker finished the job of the item and its own maintenance run. The error lists
/// the jobs that are still open.
async fn wait_for_jobs(pool: &sqlx::PgPool) -> Result<Result<(), Vec<String>>, sqlx::Error> {
    let deadline = tokio::time::Instant::now() + JOBS_TIMEOUT;
    loop {
        let jobs: Vec<(String, String, Option<String>)> =
            sqlx::query_as("SELECT job_type, status, last_error FROM job_outbox")
                .fetch_all(pool)
                .await?;
        let done = jobs.iter().filter(|(_, status, _)| status == "succeeded");
        if done.count() >= 2 {
            return Ok(Ok(()));
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(Err(jobs.iter().map(|job| format!("{job:?}")).collect()));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
{% endif %}{% endif -%}
