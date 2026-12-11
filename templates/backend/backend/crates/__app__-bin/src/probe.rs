use std::{io, net::SocketAddr, time::Duration};

use axum::http::Method;
use baukit_egress::{
    AddressPolicy, AllowedEndpoint, EgressError, EgressOptions, EgressRequest, GuardedClient,
};
use url::Url;

/// Flag that makes a process binary probe its own readiness and exit.
pub const PROBE_READINESS_FLAG: &str = "--probe-readiness";

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_CLIENT: &str = "readiness-probe";

/// Returns whether `GET /readyz` on `address` answers 2xx.
///
/// Distroless images ship no shell or curl, so a compose healthcheck runs the
/// product binary itself with [`PROBE_READINESS_FLAG`]. The request goes
/// through a guarded client that reaches only `address`.
///
/// # Errors
///
/// Returns an I/O error when the connection fails or times out.
pub async fn probe_readiness(address: SocketAddr) -> io::Result<bool> {
    let url = Url::parse(&format!("http://{address}/readyz")).map_err(io::Error::other)?;
    let endpoint = AllowedEndpoint::from_url(&url).map_err(io::Error::other)?;
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::OnlyEndpoint(endpoint))
        .with_connect_timeout(PROBE_TIMEOUT)
        .and_then(|options| options.with_request_timeout(PROBE_TIMEOUT))
        .map_err(io::Error::other)?;
    let client = GuardedClient::new(PROBE_CLIENT, options).map_err(io::Error::other)?;
    match client.execute(EgressRequest::new(Method::GET, url)).await {
        Ok(_) => Ok(true),
        Err(EgressError::Status { .. }) => Ok(false),
        Err(error) => Err(io::Error::other(error)),
    }
}

#[cfg(test)]
mod tests {
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::TcpListener,
    };

    use super::*;

    const REQUEST_HEAD_END: &[u8] = b"\r\n\r\n";

    async fn answer(response: &'static [u8]) -> io::Result<SocketAddr> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut request = Vec::new();
                let mut buffer = [0_u8; 512];
                while !request.ends_with(REQUEST_HEAD_END) {
                    match stream.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => {
                            request.extend_from_slice(buffer.get(..read).unwrap_or_default())
                        }
                    }
                }
                let _ = stream.write_all(response).await;
            }
        });
        Ok(address)
    }

    #[tokio::test]
    async fn ready_when_readyz_answers_200() -> io::Result<()> {
        let address = answer(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await?;
        assert!(probe_readiness(address).await?);
        Ok(())
    }

    #[tokio::test]
    async fn not_ready_when_readyz_answers_503() -> io::Result<()> {
        let address =
            answer(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n").await?;
        assert!(!probe_readiness(address).await?);
        Ok(())
    }
}
