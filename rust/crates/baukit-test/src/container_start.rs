use std::{fmt, future::Future, time::Duration};

use testcontainers::{
    ContainerAsync, ContainerRequest, Image, TestcontainersError,
    bollard::{Docker, errors::Error as BollardError},
    core::ContainerPort,
    runners::AsyncRunner,
};
use tokio::{sync::Mutex, time::Instant};

static FIRST_START: Mutex<bool> = Mutex::const_new(false);

/// Bounds one `docker image inspect` that checks whether the image is local.
pub const IMAGE_INSPECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Bounds an image pull, which runs only when the image is not local.
pub const IMAGE_PULL_TIMEOUT: Duration = Duration::from_secs(600);
/// Bounds container create on top of the request's startup timeout, which
/// testcontainers applies to start and the readiness wait.
pub const CONTAINER_CREATE_TIMEOUT: Duration = Duration::from_secs(120);
/// Bounds each host or host port inspect of a started container.
pub const CONTAINER_INSPECT_TIMEOUT: Duration = Duration::from_secs(30);
const TESTCONTAINERS_STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const NOT_FOUND: u16 = 404;
/// Starts per request when rootless Docker refuses a start with "address already in use".
pub const ADDRESS_IN_USE_ATTEMPTS: u32 = 3;
const ADDRESS_IN_USE_PAUSE: Duration = Duration::from_millis(500);
const ADDRESS_IN_USE: &str = "address already in use";

/// The Docker call a container start was waiting on when its bound ran out.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContainerStep {
    /// `docker image inspect` for the request's image.
    ImageInspect,
    /// `docker pull` for an image that is not local.
    ImagePull,
    /// `docker create`, then start and the readiness wait.
    Create,
    /// The host inspect of a started container.
    HostInspect,
    /// The host port inspect of a started container.
    PortInspect,
}

impl fmt::Display for ContainerStep {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::ImageInspect => "image inspect",
            Self::ImagePull => "image pull",
            Self::Create => "container create",
            Self::HostInspect => "container host inspect",
            Self::PortInspect => "container port inspect",
        })
    }
}

/// A Docker call that did not answer within its bound.
#[derive(Debug, thiserror::Error)]
#[error(
    "{step} for {subject} did not finish within {elapsed:?}; the Docker daemon is not answering"
)]
pub struct ContainerStepTimeout {
    /// The call that stalled.
    pub step: ContainerStep,
    /// The image or container the call was for.
    pub subject: String,
    /// How long the call ran before it was abandoned.
    pub elapsed: Duration,
}

async fn bounded<T>(
    step: ContainerStep,
    subject: &str,
    limit: Duration,
    call: impl Future<Output = Result<T, TestcontainersError>>,
) -> Result<T, TestcontainersError> {
    let started = Instant::now();
    tracing::info!(%step, subject, "docker call started");
    let Ok(result) = tokio::time::timeout(limit, call).await else {
        return Err(TestcontainersError::Other(Box::new(ContainerStepTimeout {
            step,
            subject: subject.to_owned(),
            elapsed: started.elapsed(),
        })));
    };
    tracing::info!(%step, subject, elapsed = ?started.elapsed(), "docker call finished");
    result
}

/// Starts containers like [`AsyncRunner::start`], with every Docker call
/// bounded, serializing only the first start in the process.
///
/// testcontainers bounds only start and the readiness wait. This pulls a
/// missing image first and bounds image inspect, pull and create, so a stalled
/// Docker daemon fails with a [`ContainerStepTimeout`] naming the call.
///
/// testcontainers' `watchdog` feature registers every container in a
/// `conquer_once::Lazy`. In conquer-once 0.4.0, two threads reaching its first
/// access together can hit `unreachable!()`: `try_get` reports the cell
/// uninitialized, the other thread finishes initializing it, and the
/// compare-and-swap that follows reports `AlreadyInit`. Once one container has
/// registered, the cell is ready and later starts run concurrently.
pub trait StartContainer<I: Image> {
    /// Starts the container.
    ///
    /// # Errors
    ///
    /// Returns the error from [`AsyncRunner::start`], or
    /// [`TestcontainersError::Other`] holding a [`ContainerStepTimeout`].
    fn start_container(
        self,
    ) -> impl Future<Output = Result<ContainerAsync<I>, TestcontainersError>> + Send;
}

impl<I: Image> StartContainer<I> for ContainerRequest<I> {
    async fn start_container(self) -> Result<ContainerAsync<I>, TestcontainersError> {
        let request = ensure_image(self).await?;
        let mut started = FIRST_START.lock().await;
        if *started {
            drop(started);
            return create(request).await;
        }
        let container = create(request).await?;
        *started = true;
        Ok(container)
    }
}

async fn ensure_image<I: Image>(
    request: ContainerRequest<I>,
) -> Result<ContainerRequest<I>, TestcontainersError> {
    let image = request.descriptor();
    let Ok(docker) = Docker::connect_with_defaults() else {
        return Ok(request);
    };
    let inspect = async {
        match docker.inspect_image(&image).await {
            Ok(_) => Ok(true),
            Err(BollardError::DockerResponseServerError {
                status_code: NOT_FOUND,
                ..
            }) => Ok(false),
            Err(error) => Err(TestcontainersError::Other(Box::new(error))),
        }
    };
    let local = bounded(
        ContainerStep::ImageInspect,
        &image,
        IMAGE_INSPECT_TIMEOUT,
        inspect,
    )
    .await;
    match local {
        Ok(false) => {
            bounded(
                ContainerStep::ImagePull,
                &image,
                IMAGE_PULL_TIMEOUT,
                request.pull_image(),
            )
            .await
        }
        Ok(true) => Ok(request),
        Err(TestcontainersError::Other(error)) if !error.is::<ContainerStepTimeout>() => {
            tracing::warn!(%image, %error, "image inspect failed; testcontainers pulls on create");
            Ok(request)
        }
        Err(error) => Err(error),
    }
}

async fn create<I: Image>(
    request: ContainerRequest<I>,
) -> Result<ContainerAsync<I>, TestcontainersError> {
    let image = request.descriptor();
    let limit = CONTAINER_CREATE_TIMEOUT
        + request
            .startup_timeout()
            .unwrap_or(TESTCONTAINERS_STARTUP_TIMEOUT);
    bounded(ContainerStep::Create, &image, limit, request.start()).await
}

/// Starts the request `build` returns, like [`StartContainer::start_container`], and builds and
/// starts a new one when Docker refuses the start with "address already in use".
///
/// Rootless Docker's port forwarder sometimes reports a free host port as taken. The start is
/// tried at most [`ADDRESS_IN_USE_ATTEMPTS`] times; any other error returns at once. `build` runs
/// before each attempt, so a request with a reserved host port can reserve a new one.
///
/// # Errors
///
/// The error of `build`, or the start error of the last attempt.
pub async fn start_container_retrying<I: Image, E: From<TestcontainersError>>(
    mut build: impl FnMut() -> Result<ContainerRequest<I>, E>,
) -> Result<ContainerAsync<I>, E> {
    retry_address_in_use(|| {
        let request = build();
        async move { Ok(request?.start_container().await) }
    })
    .await
}

async fn retry_address_in_use<T, E, F>(mut start: impl FnMut() -> F) -> Result<T, E>
where
    E: From<TestcontainersError>,
    F: Future<Output = Result<Result<T, TestcontainersError>, E>>,
{
    let mut attempt = 1;
    loop {
        match start().await? {
            Err(error) if attempt < ADDRESS_IN_USE_ATTEMPTS && is_address_in_use(&error) => {
                tracing::warn!(attempt, %error, "container start found its port taken; retrying");
                attempt += 1;
                tokio::time::sleep(ADDRESS_IN_USE_PAUSE).await;
            }
            result => return result.map_err(E::from),
        }
    }
}

fn is_address_in_use(error: &TestcontainersError) -> bool {
    error.to_string().contains(ADDRESS_IN_USE)
}

/// Bounded host and port inspects for a started container.
pub trait InspectContainer {
    /// Returns the host the container's ports are mapped on as text, like
    /// `ContainerAsync::get_host`.
    ///
    /// # Errors
    ///
    /// Returns the testcontainers error, or a [`ContainerStepTimeout`] after
    /// [`CONTAINER_INSPECT_TIMEOUT`].
    fn inspect_host(&self) -> impl Future<Output = Result<String, TestcontainersError>> + Send;

    /// Returns the IPv4 host port mapped to `port`, like
    /// `ContainerAsync::get_host_port_ipv4`.
    ///
    /// # Errors
    ///
    /// Returns the testcontainers error, or a [`ContainerStepTimeout`] after
    /// [`CONTAINER_INSPECT_TIMEOUT`].
    fn inspect_host_port_ipv4(
        &self,
        port: impl Into<ContainerPort> + Send,
    ) -> impl Future<Output = Result<u16, TestcontainersError>> + Send;
}

impl<I: Image> InspectContainer for ContainerAsync<I> {
    async fn inspect_host(&self) -> Result<String, TestcontainersError> {
        bounded(
            ContainerStep::HostInspect,
            self.id(),
            CONTAINER_INSPECT_TIMEOUT,
            async { Ok(self.get_host().await?.to_string()) },
        )
        .await
    }

    async fn inspect_host_port_ipv4(
        &self,
        port: impl Into<ContainerPort> + Send,
    ) -> Result<u16, TestcontainersError> {
        bounded(
            ContainerStep::PortInspect,
            self.id(),
            CONTAINER_INSPECT_TIMEOUT,
            self.get_host_port_ipv4(port),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Duration = Duration::from_secs(5);

    #[tokio::test(start_paused = true)]
    async fn a_stalled_call_fails_with_its_step_and_elapsed_time() {
        let error = bounded(
            ContainerStep::Create,
            "postgres:18",
            LIMIT,
            std::future::pending::<Result<(), TestcontainersError>>(),
        )
        .await
        .expect_err("a pending call times out");

        let TestcontainersError::Other(source) = &error else {
            panic!("expected a step timeout, got {error:?}");
        };
        let timeout = source
            .downcast_ref::<ContainerStepTimeout>()
            .expect("step timeout");
        assert_eq!(timeout.step, ContainerStep::Create);
        assert_eq!(timeout.subject, "postgres:18");
        assert!(timeout.elapsed >= LIMIT);
        assert!(
            error
                .to_string()
                .contains("container create for postgres:18 did not finish within 5"),
            "{error}"
        );
    }

    fn in_use() -> TestcontainersError {
        TestcontainersError::Other(Box::new(std::io::Error::other(
            "driver failed programming external connectivity: listen tcp4 0.0.0.0:5432: bind: address already in use",
        )))
    }

    #[tokio::test(start_paused = true)]
    async fn a_start_that_finds_its_port_taken_is_retried() {
        let mut starts = 0;
        let result = retry_address_in_use(|| {
            starts += 1;
            let outcome = if starts < ADDRESS_IN_USE_ATTEMPTS {
                Err(in_use())
            } else {
                Ok(starts)
            };
            std::future::ready(Ok::<_, TestcontainersError>(outcome))
        })
        .await;
        assert_eq!(result.ok(), Some(ADDRESS_IN_USE_ATTEMPTS));
    }

    #[tokio::test(start_paused = true)]
    async fn retries_stop_at_the_bound_and_skip_other_errors() {
        let mut starts = 0;
        let result = retry_address_in_use(|| {
            starts += 1;
            std::future::ready(Ok::<Result<(), _>, TestcontainersError>(Err(in_use())))
        })
        .await;
        assert!(result.is_err());
        assert_eq!(starts, ADDRESS_IN_USE_ATTEMPTS);

        let mut starts = 0;
        let result = retry_address_in_use(|| {
            starts += 1;
            std::future::ready(Ok::<Result<(), _>, TestcontainersError>(Err(
                TestcontainersError::Io(std::io::Error::other("refused")),
            )))
        })
        .await;
        assert!(result.is_err());
        assert_eq!(starts, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_that_answers_returns_its_result() {
        let value = bounded(ContainerStep::PortInspect, "abc", LIMIT, async {
            Ok::<_, TestcontainersError>(5432)
        })
        .await
        .expect("answered call");
        assert_eq!(value, 5432);
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_error_passes_through_unchanged() {
        let error = bounded(ContainerStep::ImagePull, "redis:8", LIMIT, async {
            Err::<(), _>(TestcontainersError::Io(std::io::Error::other("refused")))
        })
        .await
        .expect_err("call error");
        assert!(matches!(error, TestcontainersError::Io(_)), "{error:?}");
    }
}
