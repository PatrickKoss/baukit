use super::*;

async fn post_raw(
    app: &Router,
    token: &str,
    body: String,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::HOST, "mcp.example")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header("mcp-protocol-version", "2026-07-28")
                .header("mcp-method", "tools/list")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(body))?,
        )
        .await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

fn list_with_id(id: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/list","params":{{"_meta":{{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{{"name":"protocol-test","version":"1"}},"io.modelcontextprotocol/clientCapabilities":{{}}}}}}}}"#
    )
}

async fn token_and_app() -> Result<(MockOidcServer, String, Router), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let config = config(&issuer);
    let token = issuer.mint(
        &issuer
            .claims("alice", &config.resource_url, Duration::from_secs(300))?
            .claim("scope", "identity:read account:read"),
    )?;
    let app = app(config).await?;
    Ok((issuer, token, app))
}

fn invalid_id_reply() -> Value {
    json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid Request: id must be a string or an integer"}})
}

#[tokio::test]
async fn non_integer_numeric_ids_are_invalid_requests() -> Result<(), Box<dyn Error>> {
    let (_issuer, token, app) = token_and_app().await?;
    for id in ["1.0", "-0.0", "1e3", "403486596103865e-446"] {
        let (status, body) = post_raw(&app, &token, list_with_id(id)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "id {id}");
        assert_eq!(body, invalid_id_reply(), "id {id}");
    }
    Ok(())
}

#[tokio::test]
async fn string_and_integer_ids_are_echoed() -> Result<(), Box<dyn Error>> {
    let (_issuer, token, app) = token_and_app().await?;
    for (raw, id) in [("1", json!(1)), ("\"a\"", json!("a"))] {
        let (status, body) = post_raw(&app, &token, list_with_id(raw)).await?;
        assert_eq!(status, StatusCode::OK, "id {raw}");
        assert_eq!(body["id"], id, "id {raw}");
        assert_eq!(body["result"]["tools"][0]["name"], "identity", "id {raw}");
    }
    Ok(())
}

#[tokio::test]
async fn ids_beyond_i64_keep_the_protocol_layer_rejection() -> Result<(), Box<dyn Error>> {
    let (_issuer, token, app) = token_and_app().await?;
    let (status, body) = post_raw(&app, &token, list_with_id(&u64::MAX.to_string())).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"jsonrpc":"2.0","error":{"code":-32600,"message":"Invalid request: unrecognized JSON-RPC message"}})
    );
    Ok(())
}

#[tokio::test]
async fn cancel_notifications_with_non_integer_request_ids_are_invalid()
-> Result<(), Box<dyn Error>> {
    let (_issuer, token, app) = token_and_app().await?;
    let body = r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1.5}}"#;
    let (status, reply) = post_raw(&app, &token, body.into()).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(reply, invalid_id_reply());
    Ok(())
}
