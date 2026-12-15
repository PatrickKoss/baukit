//! What a client gets when the path, the query or the JSON body holds a NUL character.

#![cfg(test)]

use std::{
    convert::Infallible,
    error::Error,
    future::{Ready, ready},
    task::{Context, Poll},
};

use axum::{
    Extension, Router,
    body::{Body, Bytes, to_bytes},
    http::{Request, StatusCode, header::CONTENT_TYPE},
    response::Response,
    routing::post,
};
use baukit_http::{ApiJson, HttpOptions, NulInJson, finalize, refuse_nul};
use serde::Deserialize;
use serde_json::{Value, json};
use tower::{Layer as _, Service, ServiceExt as _};

const BODY_LIMIT: usize = 1024;
const NO_NUL: &str = "must not contain a NUL character";

#[derive(Deserialize)]
struct Note {
    title: String,
}

fn app(refuses: bool) -> Router {
    let save = || post(|ApiJson(note): ApiJson<Note>| async move { note.title });
    let routes = Router::new()
        .route("/notes", save())
        .route("/notes/{id}", save())
        .route("/sync", save().layer(Extension(NulInJson::Allowed)))
        .route("/raw", post(|body: Bytes| async move { body }))
        .route("/stream", post(|_body: Body| async {}));
    let routes = if refuses {
        routes.layer(refuse_nul())
    } else {
        routes
    };
    let mut options = HttpOptions::default();
    options.body_size_limit = BODY_LIMIT;
    finalize(routes, options)
}

async fn answer(
    app: Router,
    uri: &str,
    content_type: &str,
    body: impl Into<Body>,
) -> Result<(StatusCode, String), Box<dyn Error>> {
    let request = Request::post(uri)
        .header(CONTENT_TYPE, content_type)
        .body(body.into())?;
    let response = app.oneshot(request).await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await?;
    Ok((status, String::from_utf8(body.to_vec())?))
}

async fn sent(uri: &str, body: &str) -> Result<(StatusCode, String), Box<dyn Error>> {
    answer(app(true), uri, "application/json", body.to_owned()).await
}

fn assert_refused(
    (status, body): &(StatusCode, String),
    field: &str,
) -> Result<(), Box<dyn Error>> {
    let body: Value = serde_json::from_str(body)?;
    assert_eq!(*status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "validation_failed");
    assert_eq!(body["error"]["details"], json!({ field: NO_NUL }));
    Ok(())
}

#[tokio::test]
async fn a_nul_character_in_the_body_is_invalid_input() -> Result<(), Box<dyn Error>> {
    let nested = format!(
        r#"{{"ignored":{}{},"title":"a\u0000b"}}"#,
        "[".repeat(200),
        "]".repeat(200)
    );
    for body in [
        r#"{"title":"a\u0000b"}"#,
        r#"{"title":"a","tags":["\u0000"]}"#,
        r#"{"title":"a","k\u0000":1}"#,
        r#"{"title":"a\\\u0000b"}"#,
        &nested,
    ] {
        assert_refused(&sent("/notes", body).await?, "body")?;
    }
    Ok(())
}

#[tokio::test]
async fn a_nul_character_in_the_path_or_the_query_is_invalid_input() -> Result<(), Box<dyn Error>> {
    for uri in ["/notes/a%00b", "/notes?q=a%00b", "/raw?q=%00"] {
        assert_refused(&sent(uri, r#"{"title":"a"}"#).await?, "url")?;
    }
    Ok(())
}

#[tokio::test]
async fn other_text_reaches_the_handler_unchanged() -> Result<(), Box<dyn Error>> {
    for (body, title) in [
        (r#"{"title":"a\\u0000b"}"#, r"a\u0000b"),
        (r#" {"title":"\u0001\n\"\\"} "#, "\u{1}\n\"\\"),
        (r#"{"title":"😀 ä"}"#, "\u{1f600} ä"),
    ] {
        let expected = (StatusCode::OK, title.to_owned());
        assert_eq!(sent("/notes?q=100%25", body).await?, expected, "{body}");
    }
    Ok(())
}

#[tokio::test]
async fn a_route_can_decide_on_its_own() -> Result<(), Box<dyn Error>> {
    let body = r#"{"title":"a\u0000b"}"#;
    let accepted = (StatusCode::OK, "a\0b".to_owned());
    assert_eq!(sent("/sync", body).await?, accepted);
    assert_eq!(sent("/raw", body).await?, (StatusCode::OK, body.to_owned()));
    Ok(())
}

#[tokio::test]
async fn the_other_rejections_stay_the_same() -> Result<(), Box<dyn Error>> {
    let too_large = format!(r#"{{"title":"{}"}}"#, "a".repeat(BODY_LIMIT));
    for (content_type, body) in [
        ("application/json", too_large.as_str()),
        ("text/plain", r#"{"title":"a"}"#),
        ("application/json", r#"{"title":"#),
        ("application/json", r#"{"title":"a"} x"#),
        ("application/json", r#"{"title":"\ud800"}"#),
        ("application/json", r#"{"title":1}"#),
        ("application/json", ""),
    ] {
        let mut answers = Vec::new();
        for refuses in [true, false] {
            let (status, body) =
                answer(app(refuses), "/notes", content_type, body.to_owned()).await?;
            let body: Value = serde_json::from_str(&body)?;
            answers.push((
                status,
                body["error"]["code"].clone(),
                body["error"]["details"].clone(),
            ));
        }
        assert!(
            answers
                .first()
                .is_some_and(|(status, ..)| status.is_client_error())
        );
        assert_eq!(answers.first(), answers.last(), "{content_type} {body}");
    }
    Ok(())
}

#[tokio::test]
async fn a_body_that_never_ends_is_not_read() -> Result<(), Box<dyn Error>> {
    let endless = Body::from_stream(tokio_stream::pending::<Result<Bytes, Infallible>>());
    let streamed = answer(app(true), "/stream", "application/json", endless);
    let (status, _) = tokio::time::timeout(std::time::Duration::from_secs(5), streamed).await??;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

struct Overloaded;

impl Service<Request<Body>> for Overloaded {
    type Response = Response;
    type Error = &'static str;
    type Future = Ready<Result<Response, Self::Error>>;

    fn poll_ready(&mut self, _context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Err("overloaded"))
    }

    fn call(&mut self, _request: Request<Body>) -> Self::Future {
        ready(Ok(Response::default()))
    }
}

#[tokio::test]
async fn a_service_that_is_not_ready_gets_no_request() -> Result<(), Box<dyn Error>> {
    let request = Request::post("/notes").body(Body::empty())?;
    let refused = refuse_nul().layer(Overloaded).oneshot(request).await;
    assert_eq!(refused.err(), Some("overloaded"));
    Ok(())
}
