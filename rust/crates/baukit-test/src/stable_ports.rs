use std::{collections::HashSet, io};

use testcontainers::{
    ContainerAsync, ContainerRequest, Image, ImageExt as _, TestcontainersError,
    bollard::{
        Docker, errors::Error as BollardError, query_parameters::RemoveContainerOptionsBuilder,
    },
    core::error::ClientError,
};
use uuid::Uuid;

use crate::{StartContainer as _, fault::reserve_host_port};

/// Sets of ports offered to the Docker daemon before the start fails.
const START_ATTEMPTS: usize = 10;

/// What Docker answers when a socket or another container holds a requested host port.
const PORT_TAKEN_ANSWERS: [&str; 2] = ["address already in use", "port is already allocated"];

/// Starts a container on `N` different host ports that stay the same across restarts.
///
/// `request` gets the ports and maps them. Only the Docker daemon knows whether it can publish a
/// port, so when it refuses one as taken, the refused container is removed and `request` runs
/// again with other ports. Every other error is returned at once.
///
/// With `|[]|` it starts a container whose ports Docker picks, and repeats a start that Docker
/// refuses because of a taken port.
///
/// # Errors
///
/// Returns [`TestcontainersError::Io`] when no free host port is left, and the errors of
/// [`StartContainer::start_container`](crate::StartContainer::start_container), with the last
/// refusal when the daemon refused every set of ports.
pub async fn start_with_stable_ports<I: Image, const N: usize>(
    request: impl Fn([u16; N]) -> ContainerRequest<I>,
) -> Result<([u16; N], ContainerAsync<I>), TestcontainersError> {
    let mut refused = 0;
    loop {
        let ports = reserve_distinct_ports()?;
        let request = request(ports);
        let name = request
            .container_name()
            .clone()
            .unwrap_or_else(|| format!("baukit-test-{}", Uuid::new_v4()));
        let error = match request.with_container_name(&name).start_container().await {
            Ok(container) => return Ok((ports, container)),
            Err(error) => error,
        };
        if !is_port_taken(&error) {
            return Err(error);
        }
        tracing::info!(?ports, %error, "the Docker daemon refused a host port");
        remove_refused(&name).await?;
        refused += 1;
        if refused == START_ATTEMPTS {
            return Err(error);
        }
    }
}

fn is_port_taken(error: &TestcontainersError) -> bool {
    let TestcontainersError::Client(ClientError::StartContainer(
        BollardError::DockerResponseServerError { message, .. },
    )) = error
    else {
        return false;
    };
    PORT_TAKEN_ANSWERS
        .iter()
        .any(|answer| message.contains(answer))
}

/// testcontainers leaves a container that Docker created but refused to start.
async fn remove_refused(name: &str) -> Result<(), TestcontainersError> {
    let docker = Docker::connect_with_defaults()
        .map_err(|error| TestcontainersError::Client(ClientError::Init(error)))?;
    let options = RemoveContainerOptionsBuilder::new()
        .force(true)
        .v(true)
        .build();
    docker
        .remove_container(name, Some(options))
        .await
        .map_err(|error| TestcontainersError::Client(ClientError::RemoveContainer(error)))
}

fn reserve_distinct_ports<const N: usize>() -> io::Result<[u16; N]> {
    loop {
        let mut ports = [0; N];
        for port in &mut ports {
            *port = reserve_host_port()?;
        }
        if ports.iter().collect::<HashSet<_>>().len() == N {
            return Ok(ports);
        }
    }
}
