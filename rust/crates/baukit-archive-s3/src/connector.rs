use std::{fmt, pin::Pin};

use baukit_egress::{EgressRequest, GuardedClient};
use http_body_util::BodyExt as _;
use object_store::{
    ClientOptions,
    client::{HttpClient, HttpConnector, HttpError, HttpErrorKind, HttpRequest, HttpResponse},
};
use url::Url;

use crate::fault::S3Fault;

/// Gives `object_store` a [`GuardedClient`] as its only way to send a request.
#[derive(Clone)]
pub(crate) struct EgressConnector {
    client: GuardedClient,
}

impl fmt::Debug for EgressConnector {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EgressConnector")
            .field("destination", &self.client.destination())
            .finish_non_exhaustive()
    }
}

impl EgressConnector {
    pub(crate) const fn new(client: GuardedClient) -> Self {
        Self { client }
    }

    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let (parts, body) = request.into_parts();
        let checks_error_body = matches!(parts.method, http::Method::PUT | http::Method::DELETE);
        let url = Url::parse(&parts.uri.to_string())
            .map_err(|error| HttpError::new(HttpErrorKind::InvalidRequest, error))?;
        let body = body.collect().await?.to_bytes();
        let request = EgressRequest::new(parts.method, url)
            .with_headers(parts.headers)
            .with_body(body);
        let answer = self
            .client
            .execute(request)
            .await
            .map_err(|error| HttpError::new(HttpErrorKind::Unknown, S3Fault::from(error)))?;
        let status = answer.status();
        let headers = answer.headers().clone();
        let body = answer.into_body();
        if checks_error_body && let Some(fault) = S3Fault::from_error_body(status, &body) {
            return Err(HttpError::new(HttpErrorKind::Unknown, fault));
        }
        let mut response = http::Response::new(());
        *response.status_mut() = status;
        *response.headers_mut() = headers;
        Ok(response.map(|()| body.into()))
    }
}

impl HttpConnector for EgressConnector {
    fn connect(&self, _options: &ClientOptions) -> object_store::Result<HttpClient> {
        Ok(HttpClient::new(self.clone()))
    }
}

impl object_store::client::HttpService for EgressConnector {
    fn call<'a, 'async_trait>(
        &'a self,
        request: HttpRequest,
    ) -> Pin<Box<dyn Future<Output = Result<HttpResponse, HttpError>> + Send + 'async_trait>>
    where
        'a: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(self.send(request))
    }
}
