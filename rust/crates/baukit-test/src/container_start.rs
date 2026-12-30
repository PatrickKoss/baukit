use std::{fmt, future::Future, time::Duration};

use testcontainers::{
    ContainerAsync, ContainerRequest, GenericImage, Image, ImageExt as _, TestcontainersError,
    bollard::{Docker, errors::Error as BollardError},
    core::{ContainerPort, error::ClientError},
    runners::AsyncRunner,
};
use tokio::{
    sync::Mutex,
    time::{Instant, sleep},
};

static FIRST_START: Mutex<bool> = Mutex::const_new(false);

/// Bounds one `docker image inspect` that checks whether the image is local.
pub const IMAGE_INSPECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Bounds an image pull with its retries, which runs only when the image is not local.
pub const IMAGE_PULL_TIMEOUT: Duration = Duration::from_secs(600);
/// Bounds container create on top of the request's startup timeout, which
/// testcontainers applies to start and the readiness wait.
pub const CONTAINER_CREATE_TIMEOUT: Duration = Duration::from_secs(120);
/// Bounds each host or host port inspect of a started container.
pub const CONTAINER_INSPECT_TIMEOUT: Duration = Duration::from_secs(30);
const TESTCONTAINERS_STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const NOT_FOUND: u16 = 404;
const TOO_MANY_REQUESTS: u16 = 429;
const FIRST_SERVER_ERROR: u16 = 500;
const PULL_RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(10)];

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
/// Docker daemon fails with a [`ContainerStepTimeout`] naming the call. A pull
/// that a registry error or a dropped connection ended runs again, twice at most.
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
                pull_with_retries(&image, || pull(&image, request.platform().as_deref())),
            )
            .await?;
            Ok(request)
        }
        Ok(true) => Ok(request),
        Err(TestcontainersError::Other(error)) if !error.is::<ContainerStepTimeout>() => {
            tracing::warn!(%image, %error, "image inspect failed; testcontainers pulls on create");
            Ok(request)
        }
        Err(error) => Err(error),
    }
}

async fn pull(image: &str, platform: Option<&str>) -> Result<(), TestcontainersError> {
    let (name, tag) = image.rsplit_once(':').unwrap_or((image, "latest"));
    let request = ContainerRequest::from(GenericImage::new(name, tag));
    let request = match platform {
        Some(platform) => request.with_platform(platform),
        None => request,
    };
    request.pull_image().await.map(drop)
}

async fn pull_with_retries<F: Future<Output = Result<(), TestcontainersError>>>(
    image: &str,
    attempt: impl Fn() -> F,
) -> Result<(), TestcontainersError> {
    for delay in PULL_RETRY_DELAYS {
        match attempt().await {
            Err(error) if is_registry_or_network_failure(&error) => {
                tracing::warn!(image, %error, ?delay, "image pull failed; trying again");
                sleep(delay).await;
            }
            result => return result,
        }
    }
    attempt().await
}

const fn is_registry_or_network_failure(error: &TestcontainersError) -> bool {
    let TestcontainersError::Client(ClientError::PullImage { err, .. }) = error else {
        return false;
    };
    match err {
        BollardError::DockerStreamError { .. } => true,
        BollardError::DockerResponseServerError { status_code, .. } => {
            *status_code == TOO_MANY_REQUESTS || *status_code >= FIRST_SERVER_ERROR
        }
        _ => false,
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

    async fn attempts_until_success(errors: Vec<BollardError>) -> (usize, bool) {
        let left = std::sync::Mutex::new(errors.into_iter());
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let result = pull_with_retries("redis:8", || {
            attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let failure = left.lock().expect("one task").next();
            async move {
                failure.map_or(Ok(()), |err| {
                    let descriptor = "redis:8".to_owned();
                    Err(ClientError::PullImage { descriptor, err }.into())
                })
            }
        })
        .await;
        (attempts.into_inner(), result.is_ok())
    }

    fn reset_connection() -> BollardError {
        BollardError::DockerStreamError {
            error: "failed to copy: read: connection reset by peer".to_owned(),
        }
    }

    fn registry_answer(status_code: u16) -> BollardError {
        BollardError::DockerResponseServerError {
            status_code,
            message: "registry".to_owned(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_pull_survives_a_reset_connection_and_a_registry_error() {
        let failures = vec![reset_connection(), registry_answer(502)];
        assert_eq!(attempts_until_success(failures).await, (3, true));
    }

    #[tokio::test(start_paused = true)]
    async fn a_pull_gives_up_after_the_third_failure() {
        let failures = (0..4).map(|_| reset_connection()).collect();
        assert_eq!(attempts_until_success(failures).await, (3, false));
    }

    #[tokio::test(start_paused = true)]
    async fn a_missing_image_is_pulled_only_once() {
        assert_eq!(
            attempts_until_success(vec![registry_answer(NOT_FOUND)]).await,
            (1, false)
        );
    }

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
