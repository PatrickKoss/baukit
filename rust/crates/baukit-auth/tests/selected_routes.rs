//! Notes in notebooks, read and written by a token that the user limited to chosen notebooks.

use std::{
    collections::BTreeMap,
    error::Error,
    sync::{Arc, Mutex, PoisonError},
};

use axum::{
    Extension, Json, Router,
    body::{Body, to_bytes},
    extract::{Path, State},
    http::{Method, Request, header},
    middleware,
    routing::get,
};
use baukit_auth::{
    ApiTokenService, ApiTokenVerifier, AuthState, NewApiToken, OidcConfig, OidcVerifier,
    access::{Access, AccessTable, Caller, Permission, Route, Selection, enforce_access},
    chosen_objects::CheckedObjects,
    establish_principal,
};
use baukit_http::ApiError;
use baukit_test::{InMemoryApiTokenStore, InMemorySelectableObjects, JwtClaims, MockOidcServer};
use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const NOTES_READ: Permission = Permission::new("notes:read").within("notebook");
const NOTES_WRITE: Permission = Permission::new("notes:write").within("notebook");
const PROFILE_READ: Permission = Permission::new("profile:read");
const ROUTES: &[Route] = &[
    (
        Method::GET,
        "/notes",
        Access::Granted(&[NOTES_READ]).selects(),
    ),
    (
        Method::POST,
        "/notes",
        Access::Granted(&[NOTES_WRITE]).selects(),
    ),
    (
        Method::GET,
        "/notes/{id}",
        Access::Granted(&[NOTES_READ]).selects(),
    ),
    (Method::GET, "/statistics", Access::Granted(&[NOTES_READ])),
    (Method::GET, "/profile", Access::Granted(&[PROFILE_READ])),
];

#[derive(Clone, Copy)]
struct Note {
    id: Uuid,
    notebook_id: Uuid,
}

#[derive(Clone, Default)]
struct Notes(Arc<Mutex<Vec<Note>>>);

impl Notes {
    fn insert(&self, notebook_id: Uuid) -> Uuid {
        let id = Uuid::now_v7();
        let note = Note { id, notebook_id };
        let mut notes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        notes.push(note);
        id
    }

    fn ids(&self, selection: Selection<'_>) -> Vec<Uuid> {
        let notes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        notes
            .iter()
            .filter(|note| selection.allows(note.notebook_id))
            .map(|note| note.id)
            .collect()
    }
}

#[derive(Deserialize)]
struct NewNote {
    notebook_id: Uuid,
}

async fn list(State(notes): State<Notes>, Extension(caller): Extension<Caller>) -> Json<Value> {
    Json(json!(notes.ids(caller.selection(NOTES_READ))))
}

async fn read(
    State(notes): State<Notes>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let found = notes.ids(caller.selection(NOTES_READ)).contains(&id);
    found
        .then(|| Json(json!(id)))
        .ok_or_else(|| ApiError::not_found("No such note"))
}

async fn create(
    State(notes): State<Notes>,
    Extension(caller): Extension<Caller>,
    Json(new): Json<NewNote>,
) -> Result<Json<Value>, ApiError> {
    caller
        .selection(NOTES_WRITE)
        .allows(new.notebook_id)
        .then(|| Json(json!(notes.insert(new.notebook_id))))
        .ok_or_else(|| ApiError::not_found("No such note"))
}

struct World {
    app: Router,
    issuer: MockOidcServer,
    tokens: ApiTokenService<InMemoryApiTokenStore>,
    notebooks: InMemorySelectableObjects,
    notes: Notes,
    owner_id: Uuid,
}

impl World {
    async fn new() -> Result<Self, TestError> {
        let issuer = MockOidcServer::start().await?;
        let config = OidcConfig::new(issuer.issuer(), "api")?.with_first_party_clients(["web"])?;
        let oidc = OidcVerifier::from_jwks_uri(config, issuer.jwks_url())?;
        let store = Arc::new(InMemoryApiTokenStore::new());
        let tokens = ApiTokenService::new(store).with_chosen_objects(&[NOTES_READ, NOTES_WRITE]);
        let verifier = ApiTokenVerifier::new(tokens.clone(), oidc);
        let document = serde_json::from_value(json!({
            "openapi": "3.1.0",
            "info": {"title": "Fixture", "version": "1"},
            "paths": {},
        }))?;
        let notes = Notes::default();
        let app = Router::new()
            .route("/notes", get(list).post(create))
            .route("/notes/{id}", get(read))
            .route("/statistics", get(async || "3 notes"))
            .route("/profile", get(async || "alice"))
            .route_layer(middleware::from_fn_with_state(
                AccessTable::new(ROUTES, &document)?,
                enforce_access,
            ))
            .layer(middleware::from_fn_with_state(
                AuthState::new(verifier),
                establish_principal,
            ))
            .with_state(notes.clone());
        Ok(Self {
            app,
            issuer,
            tokens,
            notebooks: InMemorySelectableObjects::new(),
            notes,
            owner_id: Uuid::now_v7(),
        })
    }

    fn notebook(&self) -> Uuid {
        self.notebooks.insert(self.owner_id, "notebook", "Notes")
    }

    async fn token(&self, chosen: Option<Uuid>) -> Result<String, TestError> {
        let expires_at = Timestamp::now() + SignedDuration::from_hours(1);
        let permissions = ["notes:read", "notes:write", "profile:read"];
        let mut request = NewApiToken::new("Backup", permissions, expires_at);
        if let Some(chosen) = chosen {
            let wanted = BTreeMap::from([("notebook".to_owned(), vec![chosen])]);
            let checked = CheckedObjects::check(&self.notebooks, self.owner_id, wanted).await?;
            request = request.with_resources(checked);
        }
        Ok(self.tokens.issue(self.owner_id, request).await?.secret)
    }

    fn session(&self) -> Result<String, TestError> {
        let claims: JwtClaims = self
            .issuer
            .claims("alice", "api", std::time::Duration::from_secs(300))?
            .claim("azp", "web");
        Ok(self.issuer.mint(&claims)?)
    }

    async fn send(
        &self,
        token: &str,
        method: Method,
        path: &str,
        body: Body,
    ) -> Result<(u16, Value), TestError> {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(), usize::MAX).await?;
        let mut body: Value = serde_json::from_slice(&body).unwrap_or_default();
        if let Some(error) = body.pointer_mut("/error").and_then(Value::as_object_mut) {
            error.remove("requestId");
        }
        Ok((status, body))
    }

    async fn get(&self, token: &str, path: &str) -> Result<(u16, Value), TestError> {
        self.send(token, Method::GET, path, Body::empty()).await
    }

    async fn create(&self, token: &str, notebook_id: Uuid) -> Result<(u16, Value), TestError> {
        let body = Body::from(json!({"notebook_id": notebook_id}).to_string());
        self.send(token, Method::POST, "/notes", body).await
    }
}

#[tokio::test]
async fn a_limited_token_sees_only_the_notes_of_its_notebook() -> Result<(), TestError> {
    let world = World::new().await?;
    let (work, diary) = (world.notebook(), world.notebook());
    let (plan, secret) = (world.notes.insert(work), world.notes.insert(diary));
    let limited = world.token(Some(work)).await?;

    assert_eq!(world.get(&limited, "/notes").await?, (200, json!([plan])));
    assert_eq!(world.get(&limited, &format!("/notes/{plan}")).await?.0, 200);
    let outside = world.get(&limited, &format!("/notes/{secret}")).await?;
    let missing = world
        .get(&limited, &format!("/notes/{}", Uuid::now_v7()))
        .await?;
    assert_eq!(outside.0, 404);
    assert_eq!(
        outside, missing,
        "the answer must not tell that the note exists"
    );

    assert_eq!(world.create(&limited, diary).await?, missing);
    let (status, created) = world.create(&limited, work).await?;
    assert_eq!(status, 200);
    assert_eq!(
        world.get(&limited, "/notes").await?,
        (200, json!([plan, created]))
    );
    Ok(())
}

#[tokio::test]
async fn a_limited_token_without_any_note_gets_an_empty_list() -> Result<(), TestError> {
    let world = World::new().await?;
    let (empty, full) = (world.notebook(), world.notebook());
    world.notes.insert(full);
    let limited = world.token(Some(empty)).await?;
    assert_eq!(world.get(&limited, "/notes").await?, (200, json!([])));
    Ok(())
}

#[tokio::test]
async fn a_route_that_does_not_select_is_closed_only_to_a_limited_token() -> Result<(), TestError> {
    let world = World::new().await?;
    let limited = world.token(Some(world.notebook())).await?;
    for (path, permission) in [("/statistics", "notes:read"), ("/profile", "profile:read")] {
        let (status, body) = world.get(&limited, path).await?;
        assert_eq!(status, 403, "{path}");
        let error = &body["error"];
        assert_eq!(error["code"], "selection_unsupported", "{path}");
        assert_eq!(error["details"]["permissions"], json!([permission]));
    }
    for unlimited in [world.token(None).await?, world.session()?] {
        for (_, path, _) in ROUTES.iter().filter(|(_, path, _)| !path.contains('{')) {
            assert_eq!(world.get(&unlimited, path).await?.0, 200, "{path}");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_filter_in_postgres_answers_like_the_selection() -> Result<(), TestError> {
    let fixture = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let notebooks: Vec<_> = (0..4).map(Uuid::from_u128).collect();
    let selections = [
        Selection::EVERY,
        Selection::only(&[]),
        Selection::only(&notebooks[..1]),
        Selection::only(&notebooks[1..3]),
        Selection::only(&notebooks),
    ];
    for selection in selections {
        let filtered: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM unnest($1::uuid[]) AS note (id)
             WHERE $2::uuid[] IS NULL OR id = ANY($2) ORDER BY id",
        )
        .bind(&notebooks)
        .bind(selection.as_sql())
        .fetch_all(&pool)
        .await?;
        let allowed: Vec<_> = notebooks
            .iter()
            .copied()
            .filter(|notebook| selection.allows(*notebook))
            .collect();
        assert_eq!(filtered, allowed, "{selection:?}");

        let without_a_notebook: bool = sqlx::query_scalar(
            "SELECT coalesce($1::uuid[] IS NULL OR NULL::uuid = ANY($1), false)",
        )
        .bind(selection.as_sql())
        .fetch_one(&pool)
        .await?;
        assert_eq!(without_a_notebook, selection == Selection::EVERY);
    }
    Ok(())
}
