use baukit_core::{
    capture::{RawExchange, is_recording, record_egress},
    clock::{Clock as _, SystemClock},
};
use baukit_http::capture::header_pairs;
use std::time::Instant;

use crate::{EgressError, EgressRequest, EgressResponse};

/// One `execute` call inside a captured request, recorded when it ends.
pub(crate) struct CallCapture {
    method: String,
    target: String,
    request_headers: Vec<(String, String)>,
    request_body: Vec<u8>,
    started: Instant,
}

impl CallCapture {
    /// Starts recording `request`, or returns `None` outside a captured request.
    pub(crate) fn start(request: &EgressRequest) -> Option<Self> {
        is_recording().then(|| Self {
            method: request.method().to_string(),
            target: request.url().to_string(),
            request_headers: header_pairs(request.headers()),
            request_body: request.body().to_vec(),
            started: SystemClock.instant(),
        })
    }

    /// Records the response, or the status and allowlisted error parts of a status error.
    /// Other failures leave no recording, so a replay of the call fails loudly.
    pub(crate) fn finish(self, result: &Result<EgressResponse, EgressError>) {
        let (status, response_headers, response_body) = match result {
            Ok(response) => (
                response.status(),
                header_pairs(response.headers()),
                response.body().to_vec(),
            ),
            Err(EgressError::Status {
                status,
                body,
                headers,
                ..
            }) => (
                *status,
                header_pairs(headers),
                body.as_ref()
                    .map(|body| body.bytes().to_vec())
                    .unwrap_or_default(),
            ),
            Err(_) => return,
        };
        record_egress(RawExchange {
            method: self.method,
            target: self.target,
            request_headers: self.request_headers,
            request_body: self.request_body,
            status: status.as_u16(),
            response_headers,
            response_body,
            duration: self.started.elapsed(),
        });
    }
}
