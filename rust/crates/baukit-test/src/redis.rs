use std::{fmt, io, net::Ipv4Addr, time::Duration};

use crate::fault::{FaultError, RedisFault, reserve_host_port};
use crate::{InspectContainer as _, StartContainer as _};
use testcontainers::{
    ContainerAsync, GenericImage, ImageExt as _,
    bollard::models::HostConfig,
    core::{ExecCommand, IntoContainerPort as _, WaitFor},
};

mod shared;

use shared::{SharedRedisDatabase, redacted_url};

const REDIS_PORT: u16 = 6379;

/// Names a shared Redis server URL on which [`RedisTestOptions::start`] allocates an
/// isolated database index per fixture instead of starting a container.
///
/// Fixtures that ask for [`RedisTestOptions::with_own_container`] or
/// [`RedisTestOptions::with_stable_host_port`] still start their own container.
pub const SHARED_REDIS_URL_VAR: &str = "BAUKIT_TEST_REDIS_URL";

/// Image tag matching the Redis version pinned across the deploy surface.
pub const REDIS_IMAGE_TAG: &str =
    "8.12.2-alpine@sha256:7c001f908c1ff6b7cb87fabf75dce17abea4de0f4a4a1e26d94a43a7c2a4ddb2";

/// Address of every node of the Sentinel topology, inside its containers and on the host.
const SENTINEL_NODE_IP: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// Master name used by the disposable Sentinel topology.
const REDIS_SENTINEL_MASTER_NAME: &str = "mymaster";

/// Sentinel configuration path inside the container.
const SENTINEL_CONFIG_PATH: &str = "/tmp/sentinel.conf";

/// Maximum time the Sentinel readiness and failover polls wait for.
const SENTINEL_READY_TIMEOUT: Duration = Duration::from_secs(90);

/// Delay between Sentinel readiness polls.
const SENTINEL_POLL_INTERVAL: Duration = Duration::from_millis(100);

fn redis_server_image() -> GenericImage {
    GenericImage::new("redis", REDIS_IMAGE_TAG)
        .with_wait_for(WaitFor::message_on_stdout("Ready to accept connections"))
}

/// A running disposable Redis container (or isolated database on a shared server) and its
/// connection URL.
///
/// Keep this value alive for as long as Redis is in use. Dropping it invokes
/// Testcontainers' container cleanup behavior, or flushes and releases the
/// allocated database back to the shared server pool.
pub struct RedisTestContainer {
    connection_url: String,
    shared_database: Option<SharedRedisDatabase>,
    container: Option<ContainerAsync<GenericImage>>,
    host_port: Option<u16>,
}

impl RedisTestContainer {
    /// Returns the host-accessible Redis connection URL.
    #[must_use]
    pub fn connection_url(&self) -> &str {
        &self.connection_url
    }

    /// Returns the underlying Testcontainers guard for advanced test setup.
    ///
    /// `None` when the fixture uses the server named by [`SHARED_REDIS_URL_VAR`].
    #[must_use]
    pub const fn container(&self) -> Option<&ContainerAsync<GenericImage>> {
        self.container.as_ref()
    }

    /// Returns a handle that stops, restarts, pauses and resumes this container.
    ///
    /// Start the fixture with [`start_redis_with_stable_port`] or
    /// [`RedisTestOptions::with_stable_host_port`] when the test restarts it, so
    /// the connection URL stays valid.
    ///
    /// # Errors
    ///
    /// Returns [`FaultError::NoContainer`] when the fixture uses the server named by
    /// [`SHARED_REDIS_URL_VAR`].
    pub fn fault(&self) -> Result<RedisFault<'_>, FaultError> {
        let container = self.container.as_ref().ok_or(FaultError::NoContainer)?;
        Ok(RedisFault::new(container, REDIS_PORT, self.host_port))
    }

    /// Splits the fixture into an owned URL and its lifetime guard.
    ///
    /// A database on the server named by [`SHARED_REDIS_URL_VAR`] has no guard: it stays
    /// allocated until that server stops.
    #[must_use]
    pub fn into_parts(self) -> (String, Option<ContainerAsync<GenericImage>>) {
        if let Some(database) = self.shared_database {
            database.keep();
        }
        (self.connection_url, self.container)
    }
}

impl fmt::Debug for RedisTestContainer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RedisTestContainer")
            .field("connection_url", &redacted_url(&self.connection_url))
            .field("shared_database", &self.shared_database)
            .field("container", &self.container)
            .finish_non_exhaustive()
    }
}

/// Options for starting a disposable Redis fixture.
///
/// The default reuses the server named by [`SHARED_REDIS_URL_VAR`] with an
/// isolated database index when set, and starts a container running
/// `redis:`[`REDIS_IMAGE_TAG`] otherwise.
#[derive(Clone, Debug, Default)]
pub struct RedisTestOptions {
    stable_host_port: bool,
    own_container: bool,
    own_container_reason: Option<String>,
}

impl RedisTestOptions {
    /// Creates the default options.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Publishes the server on a host port that survives [`RedisFault::stop`] and
    /// [`RedisFault::start`].
    ///
    /// Implies [`Self::with_own_container`].
    #[must_use]
    pub const fn with_stable_host_port(mut self) -> Self {
        self.stable_host_port = true;
        self
    }

    /// Starts a dedicated container for this fixture even when [`SHARED_REDIS_URL_VAR`]
    /// names a shared server.
    ///
    /// Use it when the test stops, pauses or proxies the container, modifies server-wide
    /// ACLs, kills client sessions, or runs `FLUSHALL`.
    #[must_use]
    pub fn with_own_container(mut self, reason: impl Into<String>) -> Self {
        self.own_container = true;
        self.own_container_reason = Some(reason.into());
        self
    }

    /// Starts the Redis fixture, reusing [`SHARED_REDIS_URL_VAR`] when permitted.
    ///
    /// # Errors
    ///
    /// Returns [`RedisTestError::Container`] when Docker cannot start the image or
    /// report its host and port, [`RedisTestError::Io`] when a stable host port cannot
    /// be reserved, [`RedisTestError::InvalidConnectionUrl`] when [`SHARED_REDIS_URL_VAR`]
    /// cannot be parsed as a `redis://` URL, and [`RedisTestError::SharedServer`] when
    /// the shared server is unreachable or out of free database slots.
    pub async fn start(self) -> Result<RedisTestContainer, RedisTestError> {
        if self.may_share()
            && let Some(server_url) = non_empty_var(SHARED_REDIS_URL_VAR)
        {
            return Self::start_shared(&server_url).await;
        }
        let host_port = if self.stable_host_port {
            Some(reserve_host_port()?)
        } else {
            None
        };
        start_redis_on(host_port).await
    }

    const fn may_share(&self) -> bool {
        !self.own_container && !self.stable_host_port
    }

    async fn start_shared(server_url: &str) -> Result<RedisTestContainer, RedisTestError> {
        let database = SharedRedisDatabase::acquire(server_url).await?;
        Ok(RedisTestContainer {
            connection_url: database.connection_url().to_owned(),
            shared_database: Some(database),
            container: None,
            host_port: None,
        })
    }
}

fn non_empty_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// A disposable Redis master, replica, and Sentinel topology.
///
/// The three nodes share the network namespace of a fourth container, which publishes
/// each node on the host port it listens on. Sentinel announces the nodes on
/// `127.0.0.1`, an address that leads to them from the containers and from the host, so the
/// fixture also works with a rootless Docker daemon, whose bridge addresses the host cannot
/// reach. Keep this handle alive while the topology is in use. Stopping the
/// master with [`Self::stop_master`] lets Sentinel promote the replica.
pub struct RedisSentinelTestContainer {
    connection_url: String,
    ports: SentinelPorts,
    sentinel: ContainerAsync<GenericImage>,
    replica: ContainerAsync<GenericImage>,
    master: ContainerAsync<GenericImage>,
    _network: ContainerAsync<GenericImage>,
}

/// The port of each node, the same in the shared network namespace and on the host.
#[derive(Clone, Copy, Debug)]
struct SentinelPorts {
    master: u16,
    replica: u16,
    sentinel: u16,
}

impl SentinelPorts {
    fn reserve() -> io::Result<Self> {
        let master = reserve_host_port()?;
        let replica = reserve_port_except(&[master])?;
        let sentinel = reserve_port_except(&[master, replica])?;
        Ok(Self {
            master,
            replica,
            sentinel,
        })
    }
}

fn reserve_port_except(taken: &[u16]) -> io::Result<u16> {
    loop {
        let port = reserve_host_port()?;
        if !taken.contains(&port) {
            return Ok(port);
        }
    }
}

impl RedisSentinelTestContainer {
    /// Returns the host-accessible `redis+sentinel://` connection URL.
    #[must_use]
    pub fn connection_url(&self) -> &str {
        &self.connection_url
    }

    /// Stops the master immediately so Sentinel can promote the replica.
    ///
    /// The topology is fully settled before this returns, because
    /// [`start_redis_sentinel`] waits for Sentinel to discover the replica. Killing
    /// the master before that discovery leaves Sentinel with no promotion candidate
    /// and no failover happens at all.
    ///
    /// # Errors
    ///
    /// Returns [`RedisTestError::Fault`] when Docker cannot stop the master.
    pub async fn stop_master(&self) -> Result<(), RedisTestError> {
        self.master_fault().stop().await?;
        Ok(())
    }

    /// Returns a handle that stops, pauses and resumes the master node.
    ///
    /// Pausing the master instead of stopping it keeps its TCP connections open without
    /// answers, which is how a partitioned master looks to Sentinel and to clients.
    #[must_use]
    pub fn master_fault(&self) -> RedisFault<'_> {
        RedisFault::new(&self.master, self.ports.master, None)
    }

    /// Requests promotion without waiting for automatic failure detection.
    ///
    /// Call this while the topology is healthy, then stop the old master to test
    /// client recovery. The failover timeout leaves room for Sentinel's 30-second
    /// TILT period when a loaded host stalls its event loop.
    ///
    /// # Errors
    ///
    /// Returns [`RedisTestError::Container`] or [`RedisTestError::Io`] when the
    /// command cannot run or its output cannot be read, and
    /// [`RedisTestError::Topology`] when Sentinel does not answer `OK`.
    pub async fn request_failover(&self) -> Result<(), RedisTestError> {
        let mut result = self
            .sentinel
            .exec(ExecCommand::new([
                "redis-cli",
                "-e",
                "-p",
                &self.ports.sentinel.to_string(),
                "sentinel",
                "failover",
                REDIS_SENTINEL_MASTER_NAME,
            ]))
            .await?;
        let stdout = result.stdout_to_vec().await?;
        let stderr = result.stderr_to_vec().await?;
        let reply = String::from_utf8_lossy(&stdout);
        if reply.trim() != "OK" {
            return Err(RedisTestError::Topology(format!(
                "Sentinel rejected the failover request: {reply}{}",
                String::from_utf8_lossy(&stderr)
            )));
        }
        Ok(())
    }

    /// Waits until Sentinel reports the master healthy and has found the replica.
    ///
    /// A fixed sleep cannot express this. Sentinel needs the replica in its own view
    /// before it can promote one, and how long that takes depends on how loaded the
    /// host is. Polling the state Sentinel actually publishes removes the guess.
    async fn wait_until_ready(&self) -> Result<(), RedisTestError> {
        let deadline = tokio::time::Instant::now() + SENTINEL_READY_TIMEOUT;
        self.poll_until(
            "master",
            |master| {
                sentinel_field(master, "num-slaves").is_some_and(|slaves| slaves != "0")
                    && sentinel_field(master, "flags").is_some_and(|flags| flags == "master")
            },
            "Sentinel did not report a healthy master with a discovered replica",
            deadline,
        )
        .await?;
        self.poll_until(
            "replicas",
            |replica| {
                sentinel_field(replica, "flags") == Some("slave")
                    && sentinel_field(replica, "master-link-down-time") == Some("0")
                    && sentinel_field(replica, "role-reported") == Some("slave")
            },
            "Sentinel did not report a healthy promotion candidate",
            deadline,
        )
        .await
    }

    /// Waits until Sentinel publishes a master other than `previous_address`.
    ///
    /// Sentinel keeps serving the old address for a moment after the replica has
    /// already promoted itself, so a client that resolves in that window connects to
    /// the dead node. Tests that assert post-failover behavior should await this
    /// first.
    ///
    /// # Errors
    ///
    /// Returns [`RedisTestError::Topology`] when Sentinel publishes no new master
    /// before the readiness timeout, or the errors of [`Self::master_address`].
    pub async fn wait_for_failover(
        &self,
        previous_address: &str,
    ) -> Result<String, RedisTestError> {
        let previous = previous_address.to_owned();
        self.poll_until(
            "master",
            move |master| sentinel_has_new_master(master, &previous),
            "Sentinel did not publish a promoted master",
            tokio::time::Instant::now() + SENTINEL_READY_TIMEOUT,
        )
        .await?;
        self.master_address().await
    }

    /// Returns the `ip:port` Sentinel currently publishes for the monitored master.
    ///
    /// # Errors
    ///
    /// Returns [`RedisTestError::Container`] or [`RedisTestError::Io`] when Sentinel
    /// cannot be queried, and [`RedisTestError::Topology`] when its reply has no
    /// master `ip` or `port`.
    pub async fn master_address(&self) -> Result<String, RedisTestError> {
        let master = self.sentinel_state("master").await?;
        let ip = sentinel_field(&master, "ip")
            .ok_or_else(|| RedisTestError::Topology("Sentinel reported no master ip".to_owned()))?;
        let port = sentinel_field(&master, "port").ok_or_else(|| {
            RedisTestError::Topology("Sentinel reported no master port".to_owned())
        })?;
        Ok(format!("{ip}:{port}"))
    }

    async fn poll_until<F>(
        &self,
        command: &str,
        ready: F,
        failure: &str,
        deadline: tokio::time::Instant,
    ) -> Result<(), RedisTestError>
    where
        F: Fn(&[String]) -> bool,
    {
        let budget = deadline.saturating_duration_since(tokio::time::Instant::now());
        self.poll_until_within(command, &ready, budget)
            .await
            .map_err(|error| RedisTestError::Topology(format!("{failure}: {error}")))
    }

    async fn poll_until_within<F>(
        &self,
        command: &str,
        ready: &F,
        budget: Duration,
    ) -> Result<(), RedisTestError>
    where
        F: Fn(&[String]) -> bool,
    {
        let deadline = tokio::time::Instant::now() + budget;
        let mut last_state;
        loop {
            match self.sentinel_state(command).await {
                Ok(master) => {
                    if ready(&master) {
                        return Ok(());
                    }
                    last_state = master.join(" ");
                }
                Err(error) => last_state = error.to_string(),
            }

            if tokio::time::Instant::now() >= deadline {
                let tilt = self.sentinel_tilt_report().await;
                return Err(RedisTestError::Topology(format!(
                    "not reached within {budget:?}; last state: {last_state}{tilt}"
                )));
            }
            tokio::time::sleep(SENTINEL_POLL_INTERVAL).await;
        }
    }

    /// Reports whether Sentinel logged TILT mode, which explains a stalled failover.
    async fn sentinel_tilt_report(&self) -> String {
        let Ok(mut result) = self
            .sentinel
            .exec(ExecCommand::new([
                "redis-cli",
                "-p",
                &self.ports.sentinel.to_string(),
                "info",
                "sentinel",
            ]))
            .await
        else {
            return String::new();
        };
        match result.stdout_to_vec().await {
            Ok(stdout) => {
                let info = String::from_utf8_lossy(&stdout);
                if info.contains("sentinel_tilt:1") {
                    " (Sentinel is in TILT mode: its event loop was starved)".to_owned()
                } else {
                    String::new()
                }
            }
            Err(_) => String::new(),
        }
    }

    async fn sentinel_state(&self, command: &str) -> Result<Vec<String>, RedisTestError> {
        let mut result = self
            .sentinel
            .exec(ExecCommand::new([
                "redis-cli",
                "-p",
                &self.ports.sentinel.to_string(),
                "sentinel",
                command,
                REDIS_SENTINEL_MASTER_NAME,
            ]))
            .await?;
        let stdout = result.stdout_to_vec().await?;
        Ok(String::from_utf8_lossy(&stdout)
            .lines()
            .map(|line| line.trim().to_owned())
            .collect())
    }

    /// Returns the underlying master container guard.
    #[must_use]
    pub const fn master_container(&self) -> &ContainerAsync<GenericImage> {
        &self.master
    }

    /// Returns the underlying replica container guard.
    #[must_use]
    pub const fn replica_container(&self) -> &ContainerAsync<GenericImage> {
        &self.replica
    }

    /// Returns the underlying Sentinel container guard.
    #[must_use]
    pub const fn sentinel_container(&self) -> &ContainerAsync<GenericImage> {
        &self.sentinel
    }
}

impl fmt::Debug for RedisSentinelTestContainer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RedisSentinelTestContainer")
            .field("connection_url", &self.connection_url)
            .field("sentinel", &self.sentinel)
            .field("replica", &self.replica)
            .field("master", &self.master)
            .finish()
    }
}

/// Failure while starting a Redis fixture.
#[derive(Debug, thiserror::Error)]
pub enum RedisTestError {
    /// Testcontainers could not start or inspect the Redis container.
    #[error("could not start Redis test container: {0}")]
    Container(#[from] testcontainers::TestcontainersError),
    /// Injecting a fault into a node failed.
    #[error(transparent)]
    Fault(#[from] FaultError),
    /// Reading Sentinel's published state or communicating over TCP failed.
    #[error("could not communicate with Redis test server: {0}")]
    Io(#[from] std::io::Error),
    /// The Sentinel topology did not reach the expected state in time.
    #[error("{0}")]
    Topology(String),
    /// The shared Redis server URL could not be parsed or uses an unsupported scheme.
    #[error("invalid Redis test connection URL")]
    InvalidConnectionUrl,
    /// Allocating, flushing, or releasing a database on the shared Redis server failed.
    #[error("could not prepare shared Redis database: {0}")]
    SharedServer(String),
}

/// Reads one value from Sentinel's flat `field, value` reply.
fn sentinel_field<'a>(reply: &'a [String], field: &str) -> Option<&'a str> {
    reply
        .iter()
        .position(|line| line == field)
        .and_then(|index| reply.get(index + 1))
        .map(String::as_str)
}

fn sentinel_has_new_master(reply: &[String], previous_address: &str) -> bool {
    let (Some(ip), Some(port), Some("master")) = (
        sentinel_field(reply, "ip"),
        sentinel_field(reply, "port"),
        sentinel_field(reply, "flags"),
    ) else {
        return false;
    };
    format!("{ip}:{port}") != previous_address
}

/// Starts a disposable Redis fixture asynchronously.
///
/// Reuses [`SHARED_REDIS_URL_VAR`] with an isolated database index when set.
/// Docker is contacted only when starting a container.
///
/// # Errors
///
/// Fails like [`RedisTestOptions::start`].
pub async fn start_redis() -> Result<RedisTestContainer, RedisTestError> {
    RedisTestOptions::new().start().await
}

/// Starts a disposable Redis container on a host port that survives restarts.
///
/// Use it with [`RedisTestContainer::fault`] when a test stops and starts Redis while a
/// client keeps the same URL. Always starts its own container even when
/// [`SHARED_REDIS_URL_VAR`] is set.
///
/// # Errors
///
/// Returns [`RedisTestError::Io`] when no host port can be reserved, otherwise fails like
/// [`start_redis`].
pub async fn start_redis_with_stable_port() -> Result<RedisTestContainer, RedisTestError> {
    RedisTestOptions::new()
        .with_stable_host_port()
        .start()
        .await
}

async fn start_redis_on(host_port: Option<u16>) -> Result<RedisTestContainer, RedisTestError> {
    let request = redis_server_image()
        .with_exposed_port(REDIS_PORT.tcp())
        .with_tag(REDIS_IMAGE_TAG)
        .with_labels(crate::container_labels());
    let request = match host_port {
        Some(host_port) => request.with_mapped_port(host_port, REDIS_PORT.tcp()),
        None => request,
    };
    let container = request.start_container().await?;
    let host = container.inspect_host().await?;
    let port = container.inspect_host_port_ipv4(REDIS_PORT).await?;
    let connection_url = format!("redis://{host}:{port}/");
    Ok(RedisTestContainer {
        connection_url,
        shared_database: None,
        container: Some(container),
        host_port: Some(port),
    })
}

/// Starts a disposable Redis Sentinel topology asynchronously.
///
/// The fixture uses Redis `8.12.2-alpine` for one master, one replica, and one
/// quorum-one Sentinel named `mymaster`. Its failure-detection interval and
/// explicit failover trigger are intended for failover tests, not production
/// configuration. Sentinel returns `127.0.0.1` addresses during master discovery, so the
/// Docker daemon must publish ports on the host that runs the test.
///
/// # Errors
///
/// Returns [`RedisTestError::Io`] when no host ports can be reserved,
/// [`RedisTestError::Container`] when Docker cannot start a node, and
/// [`RedisTestError::Topology`] when Sentinel does not see a
/// healthy master with its replica before the readiness timeout.
pub async fn start_redis_sentinel() -> Result<RedisSentinelTestContainer, RedisTestError> {
    let ports = SentinelPorts::reserve()?;
    let network = GenericImage::new("redis", REDIS_IMAGE_TAG)
        .with_cmd(["sleep", "infinity"])
        .with_mapped_port(ports.master, ports.master.tcp())
        .with_mapped_port(ports.replica, ports.replica.tcp())
        .with_mapped_port(ports.sentinel, ports.sentinel.tcp())
        .with_labels(crate::container_labels())
        .start_container()
        .await?;

    let master = redis_server_image()
        .with_tag(REDIS_IMAGE_TAG)
        .with_cmd(data_node_command(ports.master))
        .with_labels(crate::container_labels())
        .with_host_config_modifier(join_network_of(&network))
        .start_container()
        .await?;

    let replica = redis_server_image()
        .with_tag(REDIS_IMAGE_TAG)
        .with_ready_conditions(vec![WaitFor::message_on_either_std(
            "MASTER <-> REPLICA sync: Finished with success",
        )])
        .with_cmd(data_node_command(ports.replica).into_iter().chain([
            "--replicaof".to_owned(),
            SENTINEL_NODE_IP.to_string(),
            ports.master.to_string(),
        ]))
        .with_labels(crate::container_labels())
        .with_host_config_modifier(join_network_of(&network))
        .start_container()
        .await?;

    let sentinel = GenericImage::new("redis", REDIS_IMAGE_TAG)
        .with_wait_for(WaitFor::message_on_either_std("Running mode=sentinel"))
        .with_copy_to(
            SENTINEL_CONFIG_PATH,
            sentinel_configuration(ports).into_bytes(),
        )
        .with_cmd(["redis-sentinel", SENTINEL_CONFIG_PATH])
        .with_labels(crate::container_labels())
        .with_host_config_modifier(join_network_of(&network))
        .start_container()
        .await?;
    let connection_url = format!(
        "redis+sentinel://{SENTINEL_NODE_IP}:{}/{REDIS_SENTINEL_MASTER_NAME}",
        ports.sentinel
    );

    let fixture = RedisSentinelTestContainer {
        connection_url,
        ports,
        sentinel,
        replica,
        master,
        _network: network,
    };
    fixture.wait_until_ready().await?;
    Ok(fixture)
}

/// `with_network` cannot name a container, because it creates a network under that name:
/// <https://github.com/testcontainers/testcontainers-rs/blob/0.28.0/testcontainers/src/runners/async_runner.rs>.
fn join_network_of(
    container: &ContainerAsync<GenericImage>,
) -> impl Fn(&mut HostConfig) + Send + Sync + 'static {
    let network_mode = format!("container:{}", container.id());
    move |host_config| {
        host_config.network_mode = Some(network_mode.clone());
        host_config.publish_all_ports = None;
    }
}

fn data_node_command(port: u16) -> Vec<String> {
    let port = port.to_string();
    [
        "redis-server",
        "--port",
        &port,
        "--save",
        "",
        "--appendonly",
        "no",
        "--protected-mode",
        "no",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn sentinel_configuration(ports: SentinelPorts) -> String {
    format!(
        "port {}\n\
         bind 0.0.0.0\n\
         protected-mode no\n\
         dir /tmp\n\
         sentinel monitor {REDIS_SENTINEL_MASTER_NAME} {SENTINEL_NODE_IP} {} 1\n\
         sentinel down-after-milliseconds {REDIS_SENTINEL_MASTER_NAME} 5000\n\
         sentinel failover-timeout {REDIS_SENTINEL_MASTER_NAME} 60000\n\
         sentinel parallel-syncs {REDIS_SENTINEL_MASTER_NAME} 1\n",
        ports.sentinel, ports.master
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_fixtures_that_need_no_container_may_share_a_server() {
        assert!(RedisTestOptions::new().may_share());
        assert!(
            !RedisTestOptions::new()
                .with_own_container("modifies ACLs")
                .may_share()
        );
        assert!(!RedisTestOptions::new().with_stable_host_port().may_share());
    }

    #[test]
    fn failover_requires_a_different_healthy_master_address() {
        let previous = "172.18.0.2:6379";
        let state = |ip: &str, port: &str, flags: &str| {
            ["ip", ip, "port", port, "flags", flags].map(str::to_owned)
        };
        assert!(!sentinel_has_new_master(
            &state("172.18.0.2", "6379", "master"),
            previous
        ));
        assert!(sentinel_has_new_master(
            &state("172.18.0.3", "6379", "master"),
            previous
        ));
        assert!(sentinel_has_new_master(
            &state("172.18.0.2", "6380", "master"),
            previous
        ));
        assert!(!sentinel_has_new_master(
            &state("172.18.0.3", "6379", "master,s_down"),
            previous
        ));
        assert!(!sentinel_has_new_master(&[], previous));
    }

    #[tokio::test]
    #[ignore = "requires a reachable Docker daemon and may pull the Redis image"]
    async fn starts_redis_container() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = start_redis().await?;
        assert!(fixture.connection_url().starts_with("redis://"));
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires a reachable Docker daemon and may pull the Redis image"]
    async fn shared_redis_fixtures_get_isolated_databases() -> Result<(), Box<dyn std::error::Error>>
    {
        let server = RedisTestOptions::new()
            .with_own_container("acts as the shared Redis server under test")
            .start()
            .await?;
        let first = RedisTestOptions::start_shared(server.connection_url()).await?;
        let second = RedisTestOptions::start_shared(server.connection_url()).await?;
        assert!(first.container().is_none());
        assert!(matches!(first.fault(), Err(FaultError::NoContainer)));
        assert_ne!(first.connection_url(), second.connection_url());
        assert_ne!(first.connection_url(), server.connection_url());
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires a reachable Docker daemon and may pull the Redis image"]
    async fn starts_redis_sentinel_topology() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = start_redis_sentinel().await?;
        assert!(fixture.connection_url().starts_with("redis+sentinel://"));
        tokio::net::TcpStream::connect(fixture.master_address().await?).await?;
        assert!(fixture.master_container().is_running().await?);
        assert!(fixture.replica_container().is_running().await?);
        assert!(fixture.sentinel_container().is_running().await?);
        Ok(())
    }
}
