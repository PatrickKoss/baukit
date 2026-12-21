use std::{
    cell::Cell,
    error::Error,
    net::{Ipv4Addr, Ipv6Addr, TcpListener},
};

use baukit_test::{
    InspectContainer as _, REDIS_IMAGE_TAG, reserve_host_port, start_with_stable_ports,
};
use testcontainers::{
    ContainerRequest, GenericImage, ImageExt as _,
    bollard::{Docker, query_parameters::ListContainersOptionsBuilder},
    core::{IntoContainerPort as _, WaitFor},
};

type TestResult = Result<(), Box<dyn Error>>;

const REDIS_PORT: u16 = 6379;
const RUN_LABEL: &str = "dev.baukit.test.stable-ports";

fn redis_on(port: u16, run: &str) -> ContainerRequest<GenericImage> {
    GenericImage::new("redis", REDIS_IMAGE_TAG)
        .with_wait_for(WaitFor::message_on_stdout("Ready to accept connections"))
        .with_mapped_port(port, REDIS_PORT.tcp())
        .with_labels(baukit_test::container_labels())
        .with_label(RUN_LABEL, run)
}

async fn containers_of(run: &str) -> Result<usize, Box<dyn Error>> {
    let filters = [("label", vec![format!("{RUN_LABEL}={run}")])].into();
    let options = ListContainersOptionsBuilder::new()
        .all(true)
        .filters(&filters)
        .build();
    let docker = Docker::connect_with_defaults()?;
    Ok(docker.list_containers(Some(options)).await?.len())
}

async fn assert_replaces_taken_port(taken: u16) -> TestResult {
    let run = uuid::Uuid::new_v4().to_string();
    let requests = Cell::new(0);

    let ([port], container) = start_with_stable_ports(|[port]| {
        requests.set(requests.get() + 1);
        let mapped = if requests.get() == 1 { taken } else { port };
        redis_on(mapped, &run)
    })
    .await?;

    assert_eq!(requests.get(), 2);
    assert_eq!(container.inspect_host_port_ipv4(REDIS_PORT).await?, port);
    assert_eq!(containers_of(&run).await?, 1, "the refused container stays");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn a_port_held_by_an_ipv4_socket_is_replaced() -> TestResult {
    let port = reserve_host_port()?;
    let _holder = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))?;
    assert_replaces_taken_port(port).await
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn a_port_held_by_an_ipv6_socket_is_replaced() -> TestResult {
    let port = reserve_host_port()?;
    let _holder = TcpListener::bind((Ipv6Addr::LOCALHOST, port))?;
    assert_replaces_taken_port(port).await
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn a_port_published_by_another_container_is_replaced() -> TestResult {
    let ([port], _holder) = start_with_stable_ports(|[port]| redis_on(port, "holder")).await?;
    assert_replaces_taken_port(port).await
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn an_error_other_than_a_taken_port_is_returned_at_once() -> TestResult {
    let run = uuid::Uuid::new_v4().to_string();
    let requests = Cell::new(0);

    let result = start_with_stable_ports(|[port]| {
        requests.set(requests.get() + 1);
        redis_on(port, &run).with_cmd(["sh", "-c", "exit 1"])
    })
    .await;

    assert!(result.is_err());
    assert_eq!(requests.get(), 1);
    Ok(())
}
