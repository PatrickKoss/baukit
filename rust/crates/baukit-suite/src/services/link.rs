use std::pin::pin;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use baukit_credential_vault::managed::RingKeys;
use jiff::SignedDuration;
use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex;
use url::Url;

use super::link_trace::Step;
use super::*;
use crate::adapters::postgres::{SuiteTransaction, lend, take_back};
use crate::secrets::{PKCE_VERIFIER, seal};

pub struct SuiteLinkService<P: SuitePorts> {
    pub(super) context: Arc<SuiteContext<P>>,
}
impl<P: SuitePorts> SuiteLinkService<P> {
    pub fn new(context: Arc<SuiteContext<P>>) -> Self {
        Self { context }
    }
    /// # Errors
    ///
    /// `Store` when listing the owner's links fails.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn peers(&self, owner: Uuid) -> Result<Vec<SuitePeerView>, SuiteServiceError> {
        let links = self.context.store.list_links(owner).await?;
        Ok(self
            .context
            .registry
            .active_peers()
            .iter()
            .map(|p| SuitePeerView {
                id: p.metadata.id.clone(),
                display_name: p.metadata.display_name.clone(),
                sends: p.sends.clone(),
                receives: p.receives.clone(),
                reward_modes: if p.receives.is_empty() {
                    Vec::new()
                } else {
                    self.context.registry.own().reward_modes.clone()
                },
                scheme: p.metadata.scheme.clone(),
                web_url: p.web_url.clone(),
                share_xp_available: self.context.share_xp && !p.sends.is_empty(),
                link: links
                    .iter()
                    .find(|l| l.peer_app == p.metadata.id)
                    .map(|l| l.id),
            })
            .collect())
    }
    /// # Errors
    ///
    /// `Protocol(PeerUnknown | Disabled)` for an unknown or inactive peer, `Protocol(ReturnUrlInvalid)`
    /// for a disallowed return URL, `Protocol(PayloadInvalid)` for an empty, oversized or control-char
    /// state nonce, `Cipher` or `Keys` when the PKCE verifier does not seal, `PayloadInvalid` for an
    /// unparsable peer web URL, and `Store` when persisting the request fails.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn start(
        &self,
        user: SuiteUser,
        input: LinkStartRequest,
        now: Timestamp,
    ) -> Result<LinkStartResponse, SuiteServiceError> {
        let peer = validate_link_start(&self.context.registry, &input)?;
        let state = random_secret(&*self.context.secret_rng)?;
        let verifier = random_secret(&*self.context.secret_rng)?;
        let id = Uuid::now_v7();
        let state_hash = hash(&state);
        let request = |verifier| LinkRequest {
            id,
            user_id: user.id,
            peer_app: input.peer_app.clone(),
            state_hash,
            verifier,
            client_state_nonce: input.state_nonce.clone(),
            return_url: input.return_url.clone(),
            link_id: None,
            exchange: None,
            expires_at: now + SignedDuration::from_secs(SUITE_REQUEST_LIFETIME_SECONDS),
            consumed_at: None,
            created_at: now,
        };
        let mut url = match &peer.authorize_url {
            Some(url) => url.clone(),
            None => endpoint(&peer.web_url, "/suite/authorize")?,
        };
        {
            let mut pairs = url.query_pairs_mut();
            pairs
                .append_pair("client", &self.context.registry.own().id)
                .append_pair("state", &state)
                .append_pair(
                    "code_challenge",
                    &pkce_challenge(&verifier).map_err(|_| SuiteServiceError::PayloadInvalid)?,
                );
            if let Some(subject) = &user.suite_subject {
                pairs.append_pair("hint", &hint_for(subject));
                if let Some((domain, _)) = subject.split_once('|') {
                    pairs.append_pair("hint_domain", domain);
                }
            }
        }
        self.context.secrets.load().await?;
        let mut tx = self.context.store.begin_transaction().await?;
        let connection = Mutex::new(&mut tx);
        self.context
            .secrets
            .store(async |keys| {
                let request = request(seal(&keys, id, PKCE_VERIFIER, verifier.as_bytes())?);
                let mut connection = connection.lock().await;
                let store = &self.context.store;
                Ok(store
                    .create_request_in_transaction(&mut connection, &request, now)
                    .await?)
            })
            .await?;
        let step = self.context.link_trace.step();
        self.context.store.commit_transaction(tx).await?;
        self.context.link_trace.started(step, &state_hash).await;
        Ok(LinkStartResponse {
            request_id: id,
            authorize_url: url.into(),
        })
    }
    /// # Errors
    ///
    /// `Store` when the request lookup fails and `Protocol(CodeInvalid)` when no live request matches
    /// the callback state.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn callback(
        &self,
        input: LinkCallbackQuery,
        now: Timestamp,
    ) -> Result<CallbackRedirect, SuiteServiceError> {
        let request = if let Some(state) = &input.state {
            self.context
                .store
                .find_request_by_state_hash(hash(state))
                .await?
        } else {
            None
        };
        relay_callback(request.as_ref(), &input, now)
            .map_err(|_| LinkProtocolError::CodeInvalid.into())
    }
    /// # Errors
    ///
    /// `Protocol(NotFound | CodeInvalid | AccountMismatch | Disabled | PeerUnknown)` for a missing,
    /// expired or revoked request, a malformed code, a peer 422 or 409, mismatched accounts or an
    /// inactive peer, `Cipher` or `Keys` when a secret does not seal or open, `PeerUnreachable` when the peer exchange fails or answers with an
    /// invalid response, and `Store` when persistence, replay or the identity lookup fails.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn complete(
        &self,
        user: SuiteUser,
        id: Uuid,
        code: String,
        now: Timestamp,
    ) -> Result<SuiteLink, SuiteServiceError> {
        self.context.secrets.load().await?;
        let mut tx = self.context.store.begin_transaction().await?;
        let request = self
            .context
            .store
            .request_for_owner_for_update(&mut tx, id, user.id)
            .await?;
        match validate_complete(request.as_ref(), user.id, now)? {
            CompleteDecision::ExistingLink(id) => {
                let (link, step) = self.existing_link(tx, user.id, id).await?;
                if let Some(request) = &request {
                    let trace = &self.context.link_trace;
                    trace.returned(step, &request.state_hash, link.id).await;
                }
                return Ok(link);
            }
            CompleteDecision::CreateLink => {}
        }
        if !token_valid(&code) {
            return Err(LinkProtocolError::CodeInvalid.into());
        }
        let request = request.ok_or(LinkProtocolError::NotFound)?;
        let peer = self.context.active_peer(&request.peer_app)?;
        let verifier = self.pkce_verifier(&request).await?;
        let (link_id, secret) = self.prepared_exchange(&mut tx, &request).await?;
        let trace = &self.context.link_trace;
        let step = trace.step();
        self.context.store.commit_transaction(tx).await?;
        let completer = trace.prepared(step, &request.state_hash, link_id).await;
        let identity = self.context.identities.identity(user.id).await?;
        let exchange = ExchangeRequest {
            client: self.context.registry.own().id.clone(),
            code,
            code_verifier: verifier,
            initiator_link_id: link_id,
            link_secret: URL_SAFE_NO_PAD.encode(&secret),
            initiator_subject: identity.subject,
            initiator_suite_subject: user.suite_subject.clone(),
            initiator_display_name: identity.display_name,
        };
        let answer = pin!(self.exchange_with_peer(peer, &exchange));
        let response = trace.exchanging(&completer, answer).await?;
        let shared = shared_suite_subject(
            user.suite_subject.as_deref(),
            response.suite_subject.as_deref(),
        )
        .map_err(|_| LinkProtocolError::AccountMismatch)?;
        let link = NewLink {
            id: link_id,
            owner: user.id,
            peer,
            role: LinkRole::Initiator,
            remote_id: response.link_id,
            remote_subject: response.subject,
            display_name: response.display_name,
            shared,
            secret,
            now,
        };
        let (link, step) = self
            .persist_completed(&user, id, &request.peer_app, &link, now)
            .await?;
        trace.persisted(step, &completer, link.id).await;
        Ok(link)
    }
    /// Calls the peer's exchange once more after a timeout and checks its answer.
    async fn exchange_with_peer(
        &self,
        peer: &ActivePeer,
        exchange: &ExchangeRequest,
    ) -> Result<ExchangeResponse, SuiteServiceError> {
        let result = match self.context.peer.exchange(peer, exchange).await {
            Err(SuitePeerError::Timeout) => self.context.peer.exchange(peer, exchange).await,
            r => r,
        };
        let response = result.map_err(|e| match e {
            SuitePeerError::Rejected { status: 409, .. } => {
                SuiteServiceError::Protocol(LinkProtocolError::AccountMismatch)
            }
            SuitePeerError::Rejected { status: 422, .. } => {
                SuiteServiceError::Protocol(LinkProtocolError::CodeInvalid)
            }
            _ => SuiteServiceError::PeerUnreachable,
        })?;
        if !exchange_response_valid(&response, peer) {
            return Err(SuiteServiceError::PeerUnreachable);
        }
        Ok(response)
    }
    async fn prepared_exchange(
        &self,
        tx: &mut SuiteTransaction,
        request: &LinkRequest,
    ) -> Result<(Uuid, Vec<u8>), SuiteServiceError> {
        if let Some(exchange) = &request.exchange {
            let secrets = &self.context.secrets;
            let secret = secrets.open(request.id, LINK_SECRET, &exchange.secret);
            let secret = secret.await?.ok_or(SuiteServiceError::Cipher)?;
            return Ok((exchange.link_id, secret));
        }
        let link_id = Uuid::now_v7();
        let mut secret = [0_u8; 32];
        self.context
            .secret_rng
            .fill_secret(&mut secret)
            .map_err(|_| SuiteServiceError::Cipher)?;
        let connection = Mutex::new(tx);
        self.context
            .secrets
            .store(async |keys| {
                let exchange = PreparedExchange {
                    link_id,
                    secret: seal(&keys, request.id, LINK_SECRET, &secret)?,
                };
                let mut connection = connection.lock().await;
                let store = &self.context.store;
                Ok(store
                    .prepare_exchange_in_transaction(
                        &mut connection,
                        request.id,
                        request.user_id,
                        &exchange,
                    )
                    .await?)
            })
            .await?;
        Ok((link_id, secret.to_vec()))
    }
    async fn pkce_verifier(&self, request: &LinkRequest) -> Result<String, SuiteServiceError> {
        let verifier = self
            .context
            .secrets
            .open(request.id, PKCE_VERIFIER, &request.verifier)
            .await?
            .ok_or(SuiteServiceError::Cipher)?;
        String::from_utf8(verifier).map_err(|_| SuiteServiceError::Cipher)
    }
    /// The link a consumed request already created. A revoked one is not found.
    async fn existing_link(
        &self,
        mut tx: SuiteTransaction,
        owner: Uuid,
        id: Uuid,
    ) -> Result<(SuiteLink, Step), SuiteServiceError> {
        let link = self
            .context
            .store
            .link_for_update(&mut tx, owner, id)
            .await?;
        let step = self.context.link_trace.step();
        self.context.store.commit_transaction(tx).await?;
        if link.status == LinkStatus::Revoked {
            return Err(LinkProtocolError::NotFound.into());
        }
        Ok((link, step))
    }
    async fn persist_completed(
        &self,
        user: &SuiteUser,
        id: Uuid,
        peer_app: &str,
        link: &NewLink<'_>,
        now: Timestamp,
    ) -> Result<(SuiteLink, Step), SuiteServiceError> {
        let mut tx = self.context.store.begin_transaction().await?;
        self.context
            .store
            .active_link_for_update(&mut tx, user.id, peer_app)
            .await?;
        let current = self
            .context
            .store
            .request_for_owner_for_update(&mut tx, id, user.id)
            .await?;
        if let CompleteDecision::ExistingLink(existing_id) =
            validate_complete(current.as_ref(), user.id, now)?
        {
            return self.existing_link(tx, user.id, existing_id).await;
        }
        self.context
            .store
            .consume_request_in_transaction(&mut tx, id, user.id, now)
            .await?;
        let link = self.replace(&mut tx, link, now).await?;
        self.context
            .store
            .record_request_link_in_transaction(&mut tx, id, user.id, link.id)
            .await?;
        self.initial_replay(&mut tx, &link, now).await?;
        let persisted = self
            .context
            .store
            .link_for_update(&mut tx, user.id, link.id)
            .await?;
        let step = self.context.link_trace.step();
        self.context.store.commit_transaction(tx).await?;
        Ok((persisted, step))
    }
    /// # Errors
    ///
    /// `Store` when listing links fails and `Protocol(PeerUnknown)` when the client is not an active
    /// peer.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn preview(
        &self,
        user: SuiteUser,
        client: String,
        hint: Option<String>,
        hint_domain: Option<String>,
    ) -> Result<AuthorizationPreview, SuiteServiceError> {
        let existing = self
            .context
            .store
            .list_links(user.id)
            .await?
            .iter()
            .any(|l| l.peer_app == client);
        Ok(preview_authorization(
            &self.context.registry,
            &client,
            existing,
            hint.as_deref(),
            user.suite_subject.as_deref(),
            hint_domain.as_deref(),
        )?)
    }
    /// # Errors
    ///
    /// `Protocol(Disabled | PeerUnknown)` for an inactive client, `PayloadInvalid` for a malformed
    /// state, code challenge or peer URL, `Protocol(AccountMismatch)` for an automatic approval whose
    /// hint does not name `user`, and `Store` when persisting the code fails.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn authorize(
        &self,
        user: SuiteUser,
        input: AuthorizationRequest,
        now: Timestamp,
    ) -> Result<AuthorizationResponse, SuiteServiceError> {
        let peer = self.context.active_peer(&input.client)?;
        if !token_valid(&input.state) || !token_valid(&input.code_challenge) {
            return Err(SuiteServiceError::PayloadInvalid);
        }
        let preview = AuthorizationPreview::new(
            peer,
            false,
            input.hint.as_deref(),
            user.suite_subject.as_deref(),
            None,
        );
        if input.automatic && !preview.auto_approve {
            return Err(LinkProtocolError::AccountMismatch.into());
        }
        let code = random_secret(&*self.context.secret_rng)?;
        let stored = LinkCode {
            code_hash: hash(&code),
            user_id: user.id,
            peer_app: input.client,
            code_challenge: input.code_challenge,
            suite_subject: user.suite_subject,
            auto_approved: preview.auto_approve,
            link_id: None,
            expires_at: now + SignedDuration::from_secs(SUITE_CODE_LIFETIME_SECONDS),
            consumed_at: None,
            created_at: now,
        };
        let mut url = endpoint(&peer.api_url, "/suite/links/callback")?;
        url.query_pairs_mut()
            .append_pair("state", &input.state)
            .append_pair("code", &code)
            .append_pair("from", &self.context.registry.own().id);
        let mut tx = self.context.store.begin_transaction().await?;
        self.context
            .store
            .create_code_in_transaction(&mut tx, &stored)
            .await?;
        let trace = &self.context.link_trace;
        let step = trace.step();
        self.context.store.commit_transaction(tx).await?;
        trace.authorized(step, &hash(&input.state)).await;
        Ok(AuthorizationResponse {
            redirect_url: url.into(),
        })
    }
    /// # Errors
    ///
    /// `Protocol(Disabled | PeerUnknown)` for an inactive client and `PayloadInvalid` for a malformed
    /// state or peer URL.
    pub fn deny(
        &self,
        input: &AuthorizationDeny,
    ) -> Result<AuthorizationResponse, SuiteServiceError> {
        let peer = self.context.active_peer(&input.client)?;
        if !token_valid(&input.state) {
            return Err(SuiteServiceError::PayloadInvalid);
        }
        let mut url = endpoint(&peer.api_url, "/suite/links/callback")?;
        url.query_pairs_mut()
            .append_pair("state", &input.state)
            .append_pair("error", "access_denied")
            .append_pair("from", &self.context.registry.own().id);
        Ok(AuthorizationResponse {
            redirect_url: url.into(),
        })
    }
    /// # Errors
    ///
    /// `PayloadInvalid` for an oversized client id or invalid request, `Protocol` for an inactive
    /// peer, an invalid code or mismatched accounts, `RateLimited` or `RateLimiter` after repeated
    /// failures for the peer, `Cipher` or `Keys` when the secret does not seal, and `Store` when persistence fails.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn exchange(
        &self,
        input: ExchangeRequest,
        now: Timestamp,
    ) -> Result<ExchangeResponse, SuiteServiceError> {
        if input.client.chars().count() > SUITE_MAX_PEER_ID_CHARACTERS {
            return Err(SuiteServiceError::PayloadInvalid);
        }
        let peer = self.context.active_peer(&input.client)?;
        let key = format!("suite:exchange:{}", peer.metadata.id);
        let result = self.exchange_inner(peer, input, now).await;
        if matches!(
            &result,
            Err(SuiteServiceError::Protocol(
                LinkProtocolError::CodeInvalid | LinkProtocolError::AccountMismatch
            ) | SuiteServiceError::PayloadInvalid
                | SuiteServiceError::Store(SuiteStoreError::CodeInvalid))
        ) {
            self.context
                .limit(&key, SUITE_EXCHANGE_FAILURE_LIMIT)
                .await?;
        }
        result
    }
    async fn exchange_inner(
        &self,
        peer: &ActivePeer,
        input: ExchangeRequest,
        now: Timestamp,
    ) -> Result<ExchangeResponse, SuiteServiceError> {
        if !token_valid(&input.code)
            || !token_valid(&input.link_secret)
            || input.initiator_link_id.get_version_num() != 7
            || !subject_valid(&input.initiator_subject)
            || input.initiator_display_name.as_ref().is_some_and(|s| {
                s.chars().count() > SUITE_MAX_TEXT_CHARACTERS || s.chars().any(char::is_control)
            })
        {
            return Err(SuiteServiceError::PayloadInvalid);
        }
        self.context.secrets.load().await?;
        let mut tx = self.context.store.begin_system_transaction().await?;
        let code = self
            .context
            .store
            .code_for_update(&mut tx, hash(&input.code))
            .await?;
        let existing = self
            .context
            .store
            .link_for_code_in_transaction(&mut tx, hash(&input.code))
            .await?;
        let trace = &self.context.link_trace;
        let decision = match validate_exchange(code.as_ref(), &input, existing.as_ref(), now) {
            Ok(decision) => decision,
            Err(error) => {
                let step = trace.step();
                trace.exchanged(step, input.initiator_link_id, false).await;
                return Err(error.into());
            }
        };
        if let ExchangeDecision::ExistingLink(_) = decision {
            let link = existing.ok_or(LinkProtocolError::CodeInvalid)?;
            let step = trace.step();
            self.context.store.commit_transaction(tx).await?;
            trace.exchanged(step, input.initiator_link_id, true).await;
            let identity = self.context.identities.identity(link.user_id).await?;
            return Ok(exchange_response(
                &link,
                identity.subject,
                identity.display_name,
            ));
        }
        let code = code.ok_or(LinkProtocolError::CodeInvalid)?;
        let ExchangeDecision::CreateLink { suite_subject } = decision else {
            return Err(LinkProtocolError::CodeInvalid.into());
        };
        let secret = URL_SAFE_NO_PAD
            .decode(input.link_secret)
            .map_err(|_| SuiteServiceError::PayloadInvalid)?;
        let link = NewLink {
            id: Uuid::now_v7(),
            owner: code.user_id,
            peer,
            role: LinkRole::Authorizer,
            remote_id: input.initiator_link_id,
            remote_subject: input.initiator_subject,
            display_name: input.initiator_display_name,
            shared: suite_subject,
            secret,
            now,
        };
        let link = self.replace(&mut tx, &link, now).await?;
        self.context
            .store
            .consume_code_in_transaction(&mut tx, code.code_hash, link.id, now)
            .await?;
        self.initial_replay(&mut tx, &link, now).await?;
        let step = trace.step();
        self.context.store.commit_transaction(tx).await?;
        trace.exchanged(step, link.remote_link_id, true).await;
        let identity = self.context.identities.identity(link.user_id).await?;
        Ok(exchange_response(
            &link,
            identity.subject,
            identity.display_name,
        ))
    }
    async fn replace(
        &self,
        tx: &mut sqlx::PgConnection,
        link: &NewLink<'_>,
        now: Timestamp,
    ) -> Result<SuiteLink, SuiteServiceError> {
        if let Some(old) = self
            .context
            .store
            .active_link_for_update(tx, link.owner, &link.peer.metadata.id)
            .await?
        {
            self.context
                .store
                .revoke_in_transaction(tx, link.owner, old.id, now)
                .await?;
            let is_same_link_at_peer = old.remote_link_id == link.remote_id;
            if !is_same_link_at_peer {
                self.context
                    .outbox
                    .enqueue_revoke_in_transaction(tx, old.id)
                    .await?;
            }
        }
        let connection = Mutex::new(tx);
        self.context
            .secrets
            .store(async |keys| {
                let link = link.seal(&keys)?;
                let mut connection = connection.lock().await;
                self.context
                    .store
                    .insert_link_in_transaction(&mut connection, &link)
                    .await?;
                Ok(link)
            })
            .await
    }
    async fn initial_replay(
        &self,
        tx: &mut sqlx::PgConnection,
        link: &SuiteLink,
        now: Timestamp,
    ) -> Result<(), SuiteServiceError> {
        let since = now.to_zoned_datetime(jiff::tz::TimeZone::UTC).date()
            - SignedDuration::from_hours(24 * i64::from(self.context.initial_replay_days));
        lend(tx).await?;
        let events = self
            .context
            .replay
            .replay_since(tx, link.user_id, since)
            .await?;
        take_back(tx, "SuiteReplaySource::replay_since").await?;
        self.context
            .outbox
            .enqueue_replay_in_transaction(tx, link.user_id, link.id, since, now, &events)
            .await?;
        Ok(())
    }
    /// # Errors
    ///
    /// `Store` when listing the owner's links fails.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn list(&self, owner: Uuid) -> Result<Vec<SuiteLink>, SuiteServiceError> {
        Ok(self.context.store.list_links(owner).await?)
    }
    /// # Errors
    ///
    /// `Store(NotFound)` when the owner has no such link and `Store` when the lookup fails.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn get(&self, owner: Uuid, id: Uuid) -> Result<SuiteLink, SuiteServiceError> {
        Ok(self
            .context
            .store
            .find_link_for_owner(id, owner)
            .await?
            .ok_or(SuiteStoreError::NotFound)?)
    }
    /// # Errors
    ///
    /// `PayloadInvalid` when `mode` is not one of this app's reward modes and `Store` when the link is
    /// missing for the owner or the update fails.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn update(
        &self,
        owner: Uuid,
        id: Uuid,
        xp: Option<bool>,
        mode: Option<RewardMode>,
        now: Timestamp,
    ) -> Result<SuiteLink, SuiteServiceError> {
        if mode.is_some_and(|m| !self.context.registry.own().reward_modes.contains(&m)) {
            return Err(SuiteServiceError::PayloadInvalid);
        }
        Ok(self
            .context
            .store
            .update_preferences(owner, id, xp, mode, now)
            .await?)
    }
    /// # Errors
    ///
    /// `Store(NotFound)` or `Protocol(NotFound)` when the owner has no such link, and `Store` when
    /// revoking the link or enqueueing the peer revoke fails. An already revoked link returns `Ok`.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn disconnect(
        &self,
        owner: Uuid,
        id: Uuid,
        now: Timestamp,
    ) -> Result<(), SuiteServiceError> {
        self.get(owner, id).await?;
        let mut tx = self.context.store.begin_transaction().await?;
        let link = self
            .context
            .store
            .link_for_update(&mut tx, owner, id)
            .await?;
        if link.status == LinkStatus::Revoked {
            self.context.store.commit_transaction(tx).await?;
            return Ok(());
        }
        self.context
            .store
            .revoke_in_transaction(&mut tx, owner, id, now)
            .await?;
        self.context
            .outbox
            .enqueue_revoke_in_transaction(&mut tx, id)
            .await?;
        self.context.store.commit_transaction(tx).await?;
        Ok(())
    }
    /// # Errors
    ///
    /// `Store(NotFound)` when the owner has no re-enableable link with that id and `Store` when the
    /// update fails.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn reenable(
        &self,
        owner: Uuid,
        id: Uuid,
        now: Timestamp,
    ) -> Result<SuiteLink, SuiteServiceError> {
        Ok(self.context.store.reenable(owner, id, now).await?)
    }
}
struct NewLink<'a> {
    id: Uuid,
    owner: Uuid,
    peer: &'a ActivePeer,
    role: LinkRole,
    remote_id: Uuid,
    remote_subject: String,
    display_name: Option<String>,
    shared: Option<String>,
    secret: Vec<u8>,
    now: Timestamp,
}
impl NewLink<'_> {
    fn seal(&self, keys: &RingKeys) -> Result<SuiteLink, SuiteServiceError> {
        Ok(SuiteLink {
            id: self.id,
            user_id: self.owner,
            peer_app: self.peer.metadata.id.clone(),
            role: self.role,
            remote_link_id: self.remote_id,
            remote_subject: self.remote_subject.clone(),
            remote_display_name: self.display_name.clone(),
            suite_subject: self.shared.clone(),
            status: LinkStatus::Active,
            secret: seal(keys, self.id, LINK_SECRET, &self.secret)?,
            sends: self.peer.sends.clone(),
            receives: self.peer.receives.clone(),
            share_xp: true,
            reward_mode: RewardMode::Native,
            delivery_health: DeliveryHealth::Healthy,
            consecutive_failures: 0,
            next_probe_at: None,
            failed_probes: 0,
            last_delivery_at: None,
            last_failure_at: None,
            last_failure_code: None,
            last_received_at: None,
            created_at: self.now,
            updated_at: self.now,
            revoked_at: None,
        })
    }
}
fn exchange_response(
    link: &SuiteLink,
    subject: String,
    display_name: Option<String>,
) -> ExchangeResponse {
    ExchangeResponse {
        link_id: link.id,
        subject,
        suite_subject: link.suite_subject.clone(),
        display_name,
        authorizer_sends: link.sends.clone(),
        initiator_sends: link.receives.clone(),
    }
}
fn random_secret(rng: &impl SecretRng) -> Result<String, SuiteServiceError> {
    let mut bytes = [0u8; 32];
    rng.fill_secret(&mut bytes)
        .map_err(|_| SuiteServiceError::Cipher)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
pub(super) fn hash(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}
fn token_valid(s: &str) -> bool {
    URL_SAFE_NO_PAD
        .decode(s)
        .is_ok_and(|bytes| bytes.len() == 32)
}
fn subject_valid(s: &str) -> bool {
    !s.is_empty() && s.len() <= SUITE_MAX_SUBJECT_BYTES && !s.chars().any(char::is_control)
}
fn endpoint(base: &str, path: &str) -> Result<Url, SuiteServiceError> {
    let mut url = Url::parse(base).map_err(|_| SuiteServiceError::PayloadInvalid)?;
    url.set_path(&format!("{}{}", url.path().trim_end_matches('/'), path));
    Ok(url)
}

fn exchange_response_valid(response: &ExchangeResponse, peer: &ActivePeer) -> bool {
    !(response.authorizer_sends != peer.receives
        || response.initiator_sends != peer.sends
        || response.link_id.get_version_num() != 7
        || !subject_valid(&response.subject)
        || response.display_name.as_ref().is_some_and(|s| {
            s.chars().count() > SUITE_MAX_TEXT_CHARACTERS || s.chars().any(char::is_control)
        }))
}
