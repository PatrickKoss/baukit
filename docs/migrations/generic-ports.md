# Services are generic over their ports

In 0.34 every baukit port returns `impl Future<Output = T> + Send` instead of a boxed future, and every
service that used to hold `Arc<dyn Port>` takes the port as a type parameter. `#[async_trait]` and the
`*Future` type aliases are gone. Most ports are no longer dyn compatible, so `Arc<dyn Port>`,
`Box<dyn Port>` and `&dyn Port` stop compiling wherever a product wrote them.

A product changes three kinds of code: its port implementations, the places that store a baukit
service or port, and the few places that picked an implementation at runtime. The compiler finds all
of them. Work through them in the order below, then go crate by crate.

## The new shape

A port is a trait with a `'static` bound whose methods return a `Send` future:

```rust,ignore
pub trait IdentityVerifier: Send + Sync + 'static {
    fn verify(&self, token: &str)
    -> impl Future<Output = Result<Principal, VerificationError>> + Send;
}
```

An implementation writes a plain `async fn`. The `Send` bound sits in the trait, so the compiler checks
it against your body:

```rust,ignore
impl IdentityVerifier for MyVerifier {
    async fn verify(&self, token: &str) -> Result<Principal, VerificationError> {
        // ...
    }
}
```

Most ports are also implemented for `Arc<T>`, so you can pass a shared handle where a value is
expected.

A service names its ports as type parameters, with a default where baukit has one production type,
such as `CircuitBreaker<C = SystemClock, J = SplitMixJitter>` or `WorkerRunner<H, S = PostgresJobStore>`.
Name the assembled type once with an alias at your composition root, and use the alias everywhere else:

```rust,ignore
pub type AppWorkerRunner = WorkerRunner<RetentionJobHandler>;
pub type IdentityErasureService = ErasureService<KeycloakAccountDeleter>;
```

Handlers and axum `State` keep one `Arc<AppState>`. Only the field types change.

A runtime choice between known implementations is an enum that implements the port by matching:
`ProviderVerifier` in baukit-auth, `SharedRateLimitStore` in baukit-ratelimit, `SelectedPolicy` in
baukit-mcp, `PlatformCredits` and `EitherHandler` in baukit-suite.

A collection of different types, such as a registry keyed by name, uses a `Dyn*` bridge: an
object-safe twin of the port with a blanket impl for every implementation. Store `Arc<dyn DynX>` or
`Box<dyn DynX>`. The bridges are `DynIdentityVerifier`, `DynIdentityAccountDeleter`,
`DynProductErasure` and `DynIntegrationConnector`. Reach for one only when the set of types is open;
otherwise a generic or an enum is simpler.

## Work order

1. Implementations. Delete `#[async_trait]` from every impl of a baukit port, and rewrite
   `fn x<'a>(&'a self, ..) -> SomeFuture<'a, T> { Box::pin(async move { .. }) }` as
   `async fn x(&self, ..) -> T { .. }`. Replace any import of a removed `*Future` alias with the
   `Result` type it wrapped.
2. Holders. Every struct field, function parameter or return type that held `Arc<dyn Port>` takes the
   concrete type or a type parameter. A function that took a `WorkerRunner` becomes
   `fn f<H: JobHandler>(runner: WorkerRunner<H>)`. A `&dyn Port` parameter becomes `&impl Port`.
3. Runtime choice. Where config picks one of several implementations, return the enum baukit provides,
   or write your own enum that implements the port.
4. Mixed collections. Change the element type to the `Dyn*` bridge. Calls keep the same method names.
5. Test doubles. A shared test clock still works as `Arc<ManualClock>`, because `Arc<C>` implements
   `Clock`. Name it in the type, as in `CircuitBreaker<Arc<ManualClock>, SplitMixJitter>`.

`clone_on_ref_ptr`, which `baukit check lints` now requires, asks for `Arc::clone(&x)`. With `dyn`
holders gone, `Arc::clone(&x)` infers the concrete type again, so you no longer need
`Arc::<Concrete>::clone(&x)`.

## baukit-resilience

| Old | New |
| --- | --- |
| `CircuitBreaker` | `CircuitBreaker<C = SystemClock, J = SplitMixJitter>` |
| `CircuitBreaker::with_parts(policy, Arc<dyn Clock>, Box<dyn JitterSource>)` | `with_parts(policy, clock: C, jitter: J)` |
| `BreakerSet<K>` | `BreakerSet<K, C = SystemClock, J = SplitMixJitter>`, same `with_parts` change |
| `StaleCache<T>`, `with_clock(policy, Arc<dyn Clock>)` | `StaleCache<T, C = SystemClock>`, `with_clock(policy, clock: C)` |
| `Backoff::next_delay(&self, attempt, &mut dyn JitterSource)` | `next_delay<J: JitterSource + ?Sized>(&self, attempt, &mut J)` |

`CircuitBreaker::new` is unchanged. Pass the clock and jitter by value. Drop any
`as &mut dyn JitterSource` cast. New impls: `Clock for Arc<C>`, `JitterSource for Box<J>` and
`JitterSource for &mut J`.

## baukit-egress

| Old | New |
| --- | --- |
| `fn resolve<'a>(&'a self, host: &'a str) -> ResolveFuture<'a>` | `fn resolve(&self, host: &str) -> impl Future<Output = Result<Vec<IpAddr>, ResolveError>> + Send` |
| `GuardedClient::with_resolver(destination, Arc<dyn Resolver>, options)` | `with_resolver(destination, resolver: impl Resolver, options)` |
| `resolve_destination(&dyn Resolver, ..)` | `resolve_destination(&impl Resolver, ..)` |

`ResolveFuture` is removed. `GuardedClient` stays non-generic. Pass the resolver by value, or an
`Arc<R>` if you keep a handle; `Resolver` is implemented for `Arc<R>`. An `Arc<dyn Resolver>` no
longer works.

## baukit-credential-vault

`VaultFuture` is removed. `CredentialVault` is `Send + Sync + 'static`, and `store`, `load` and
`delete` return `impl Future<Output = Result<.., CredentialVaultError>> + Send`:

```rust,ignore
fn store(&self, owner_id: Uuid, scope_id: Uuid, secrets: &CredentialSecrets)
-> impl Future<Output = Result<(), CredentialVaultError>> + Send;
fn load(&self, scope_id: Uuid)
-> impl Future<Output = Result<CredentialSecrets, CredentialVaultError>> + Send;
```

Write the adapter methods as `async fn`. Hold the vault as a generic `V: CredentialVault` instead of
`Arc<dyn CredentialVault>`.

## baukit-jobs

| Old | New |
| --- | --- |
| `JobStore` methods return `StoreFuture<'a, T>` | return `impl Future<Output = T> + Send`, same parameters and lifetimes |
| `JobHandler::handle(..) -> JobFuture<'a, Result<(), JobError>>` | `handle(..) -> impl Future<Output = Result<(), JobError>> + Send` |
| `WorkerRunner`, `new(Arc<dyn JobStore>, Arc<dyn JobHandler>, config)` | `WorkerRunner<H, S = PostgresJobStore>`, `new(Arc<S>, Arc<H>, config)` |
| `RecurringJob::enqueue_initial(&self, &dyn JobStore, now)` | `enqueue_initial(&self, &impl JobStore, now)` |

`StoreFuture` and `JobFuture` are removed. Write handlers as
`async fn handle(&self, job: &ClaimedJob, cancellation: JobCancellation) -> Result<(), JobError>`. A
handler that delegates to another awaits it: `return other.handle(job, cancellation).await;`.

`WorkerRunner::new(Arc::new(PostgresJobStore::new(pool)), Arc::new(MyHandler), config)` compiles
unchanged. Where you spell out the type, write `WorkerRunner<MyHandler>`. One runner still serves one
handler, and there is no `dyn JobHandler` registry. A product with several job families dispatches on
`job.job_type` inside one handler; an enum of handlers that implements `JobHandler` works well.

## baukit-ops

| Old | New |
| --- | --- |
| `ReadinessCheck::check(&self) -> ReadinessFuture<'_>` | `fn check(&self) -> impl Future<Output = Result<(), ReadinessError>> + Send` |
| `FailedJobRequeue::requeue_failed(..) -> RequeueFuture<'a>` | `requeue_failed<'a>(&'a self, job_type: &'a str, ids: &'a [Uuid]) -> impl Future<Output = Result<Vec<Uuid>, StoreError>> + Send + 'a` |
| `requeue_failed_jobs_router(Arc<dyn FailedJobRequeue>, job_types, admin_token)` | `requeue_failed_jobs_router<R: FailedJobRequeue>(Arc<R>, job_types, admin_token)` |

`ReadinessFuture` and `jobs_admin::RequeueFuture` are removed. `ReadinessRegistry::register*` keep
their signatures. A function that passed an `Arc<dyn FailedJobRequeue>` through becomes generic
over `R`.

## baukit-push

`PushStoreFuture`, `PushFuture` and `PushReceiptFuture` are removed. `PushSender`,
`PushReceiptSource`, `DeviceRegistry`, `DeliveryClaimStore` and `PendingReceiptStore` are
`Send + Sync + 'static` and return `impl Future<Output = ..> + Send`. None of them is dyn compatible.

| Old | New |
| --- | --- |
| `fn send<'a>(&'a self, batch: Vec<PushMessage>) -> PushFuture<'a>` | `fn send(&self, batch: Vec<PushMessage>) -> impl Future<Output = Result<Vec<PushOutcome>, PushSendError>> + Send` |
| `fn receipts<'a>(&'a self, tickets: Vec<PushTicketId>) -> PushReceiptFuture<'a>` | `fn receipts(&self, tickets: Vec<PushTicketId>) -> impl Future<Output = Result<HashMap<PushTicketId, PushReceipt>, PushError>> + Send` |
| store methods `-> PushStoreFuture<'_, Result<T, PushStoreError>>` | `-> impl Future<Output = Result<T, PushStoreError>> + Send` |

Implement them with `async fn`, and hold senders and stores as generics.

## baukit-integrations

| Old | New |
| --- | --- |
| `IntegrationConnector::fetch_page(..) -> ConnectorFuture<'a, Self::Record>` | `fetch_page<'a>(&'a self, job: &'a ClaimedConnectorJob, credentials: Option<&'a [u8]>) -> impl Future<Output = Result<ConnectorPage<Self::Record>, ConnectorError>> + Send + 'a` |
| `Arc<dyn IntegrationConnector<Record = R>>` in a registry | `Arc<dyn DynIntegrationConnector<Record = R>>` |
| `CredentialProbe::probe(..) -> CredentialProbeFuture<'a>` | `probe<'a>(&'a self, credential: &'a [u8]) -> impl Future<Output = CredentialProbeResult> + Send + 'a` |
| `OAuthStateStore` methods return `OAuthStateFuture<'a, T>` | `insert`, `consume` and `purge_expired` return `impl Future<Output = Result<.., OAuthStateError>> + Send` |
| `OAuthStateService`, `new(Arc<dyn OAuthStateStore>)` | `OAuthStateService<S>`, `new(Arc<S>)` |

`ConnectorFuture`, `CredentialProbeFuture` and `OAuthStateFuture` are removed. Implement the ports with
`async fn`. Every connector implements `DynIntegrationConnector` through a blanket impl, so a registry
changes only its element type. `OAuthStateService::new(Arc::new(PostgresOAuthStateStore::new(pool)))`
compiles unchanged; name the field `OAuthStateService<PostgresOAuthStateStore>`. The new alias
`ConnectorPageResult<T>` is `Result<ConnectorPage<T>, ConnectorError>`.

## baukit-auth

Pick the verifier type first, because `AuthState`, the extractor and the browser session all name it.

| Old | New |
| --- | --- |
| `IdentityVerifier::verify(&self, &str) -> Pin<Box<dyn Future<..>>>` | `fn verify(&self, token: &str) -> impl Future<Output = Result<Principal, VerificationError>> + Send` |
| `Arc<dyn IdentityVerifier>` for a config-selected provider | `ProviderVerifier` enum (`Oidc`, `MultiIssuer`, `Clerk`, `ClerkOAuth`, `ClerkMcp`, `WorkOs`), with `From` for each verifier |
| `Vec<Box<dyn IdentityVerifier>>` | `Vec<Box<dyn DynIdentityVerifier>>` |
| `AuthState` | `AuthState<V>`, `new(V)`, `from_shared(Arc<V>)`, `verifier() -> &V` |
| `impl FromRef<S> for AuthState` | `impl HasAuthState for S { type Verifier = ..; fn auth_state(&self) -> &AuthState<Self::Verifier> }` |
| `establish_principal(State<AuthState>, ..)` | `establish_principal<V: IdentityVerifier>(State<AuthState<V>>, ..)` |
| `ApiTokenService::new(Arc<dyn ApiTokenStore>)` | `ApiTokenService<S>::new(Arc<S>)`, `with_format(Arc<S>, format)` |
| `ApiTokenVerifier::new(ApiTokenService, Arc<dyn IdentityVerifier>)` | `ApiTokenVerifier<S, F>::new(ApiTokenService<S>, F)` |
| `KeySource::fetch -> KeySourceFuture` | `fn fetch(&self) -> impl Future<Output = Result<Self::Set, Self::Error>> + Send` |
| `KeySetCache<S>`, `with_clock(.., Arc<dyn Clock>)`, `clock() -> Arc<dyn Clock>` | `KeySetCache<S, C = SystemClock>`, `with_clock(.., clock: C)`, `clock() -> &C` |
| `BrowserSessionState`, `discover(config, http, pool, rate_limiter)` | `BrowserSessionState<L, S = PostgresSessionStore, P = Arc<OidcTokenClient>, C = SystemClock>`, `discover(config, http, pool, rate_limiter: L)` |
| `BrowserSessionRateLimiter::check -> RateLimitFuture` | returns `impl Future`, implemented for `Arc<L>` |

The aliases `ApiTokenStoreFuture`, `KeySourceFuture`, `RateLimitFuture`, `IdpFuture` and
`StoreFuture` are removed. A custom `SessionStore` now declares `type Transaction: SessionTransaction`
with `commit(self)`.

A product with a config-selected provider builds `Arc::new(verifier.into())` and gets an
`Arc<ProviderVerifier>`. Its API state then implements `HasAuthState` in place of `FromRef`:

```rust,ignore
impl HasAuthState for ApiState {
    type Verifier = ProviderVerifier;

    fn auth_state(&self) -> &AuthState<ProviderVerifier> {
        &self.auth
    }
}
```

Tests that build the state write `AuthState::new(verifier.into())`. `IssuerVerifier` now implements
`IdentityVerifier` too. `dyn DynIdentityVerifier` implements `IdentityVerifier`, so a boxed verifier
plugs into `AuthState` and `ApiTokenVerifier`. In tests, `KeySetCache<S, Arc<ManualClock>>` keeps a
shared clock.

## baukit-ratelimit

| Old | New |
| --- | --- |
| `RateLimitStore`, `AmountBudgetStore`, `AmountBudget` return boxed futures | return `impl Future + Send`, `Send + Sync + 'static`, implemented for `Arc<T>` |
| `struct SharedRateLimitStore`, `new(impl RateLimitStore + AmountBudgetStore + 'static)` | `enum SharedRateLimitStore { InMemory(Arc<InMemoryRateLimitStore>), Redis(Arc<RedisRateLimitStore>) }`, `new(impl Into<Self>)` |
| `StoreBrowserSessionRateLimiter::new(impl RateLimitStore + 'static, options)` | `StoreBrowserSessionRateLimiter<S = SharedRateLimitStore>::new(S, options)` |
| `BudgetClock: Send + Sync` | `BudgetClock: Send + Sync + 'static` |

`RateLimitFuture` and `RequestAndAmountRateLimitStore` are removed. `SharedRateLimitStore::new` still
takes the in-memory and Redis stores. It no longer wraps a custom store: pass that store as its own
type to the generic APIs, or name it in `StoreBrowserSessionRateLimiter<MyStore>`.

## baukit-erasure

| Old | New |
| --- | --- |
| `IdentityAccountDeleter::delete_account(..) -> ErasureFuture<'a, ..>` | `delete_account<'a>(&'a self, subject: &'a str) -> impl Future<Output = Result<(), IdentityDeletionError>> + Send + 'a` |
| `ProductErasure::erase(..) -> ErasureFuture<'a, Result<(), sqlx::Error>>` | `erase<'a>(&'a self, connection: &'a mut PgConnection, subject: &'a str) -> impl Future<Output = Result<(), sqlx::Error>> + Send + 'a` |
| `IdentityRetention::Delete { deleter: Arc<dyn IdentityAccountDeleter>, .. }` | `IdentityRetention<D>`, `Delete { deleter: D, .. }` |
| `ErasureService`, `new(store, IdentityRetention)` | `ErasureService<D>`, `new(store, IdentityRetention<D>)` |
| `ErasureService::erase(.., product: &dyn ProductErasure)` | `erase<'a, P: ProductErasure + ?Sized>(.., product: &'a P)` |
| `IdentityDeletionHandler::new(store, provider_id, Arc<dyn IdentityAccountDeleter>)` | `IdentityDeletionHandler<D>::new(store, provider_id, deleter: D)` |

`ErasureFuture` is removed. Write `async fn delete_account(&self, subject: &str)` and
`async fn erase(&self, connection: &mut PgConnection, subject: &str)`. Since 0.44.0 `erase` takes
`&mut PgUnitOfWork` instead, see [erasure-store-port.md](erasure-store-port.md).

Retain mode has no deleter, so nothing fixes `D`. Name the new uninhabited `NoAccountDeleter` there:
`IdentityRetention::<NoAccountDeleter>::Retain` or `ErasureService<NoAccountDeleter>`. A deleter
picked at runtime fits `Arc<dyn DynIdentityAccountDeleter>`, and a product erasure picked at runtime
fits `Arc<dyn DynProductErasure>`. Both `dyn` types implement the port again. Put the alias at the
composition root, for example `type IdentityErasureService = ErasureService<KeycloakAccountDeleter>`.
The worker runs `WorkerRunner<IdentityDeletionHandler<KeycloakAccountDeleter>>`.

## baukit-data-subject

| Old | New |
| --- | --- |
| `DataSubjectProduct`, `DataSubjectExportProduct` return `DataSubjectFuture<'a, ..>` | `Send + Sync + 'static`, return `impl Future<Output = ..> + Send + 'a` |
| `DataSubjectConfig` with `erasure: ErasureService` | `DataSubjectConfig<D, X = NoExport>` with `erasure: ErasureService<D>` |
| `with_export(mut self, Arc<dyn DataSubjectExportProduct>) -> Self` | `with_export<E: DataSubjectExportProduct>(self, Arc<E>) -> DataSubjectConfig<D, E>` |
| `PostgresDataSubjectStore`, `new(pool, DataSubjectConfig)` | `PostgresDataSubjectStore<D, X = NoExport>`, `new(pool, DataSubjectConfig<D, X>)` |
| `authenticated_routes(store, Arc<dyn DataSubjectProduct>)` | `authenticated_routes<P, D, X>(PostgresDataSubjectStore<D, X>, Arc<P>)` |
| `discovery_routes(store)` | `discovery_routes<D, X>(PostgresDataSubjectStore<D, X>)` |
| `DataSubjectHandler::new(store, Arc<dyn DataSubjectProduct>)` | `DataSubjectHandler<P, D, X = NoExport>::new(store, Arc<P>)` |

`DataSubjectFuture` is removed. Implement the product traits with `async fn`, and pass
`Arc<YourProduct>`. `with_export` changes the config's type, so rebind it
(`let config = config.with_export(product);`) instead of assigning to the same variable. The new
uninhabited `NoExport` is the default export type. Alias the store at the composition root, for
example `type Store = PostgresDataSubjectStore<NoAccountDeleter>`, and run
`WorkerRunner<DataSubjectHandler<YourProduct, NoAccountDeleter>>`.

## baukit-mcp

| Old | New |
| --- | --- |
| `ToolService::call(..) -> ToolFuture<'a>` | `fn call(&self, principal: &Principal, name: &str, arguments: Value, cancellation: CancellationToken) -> impl Future<Output = Result<Value, ToolError>> + Send` |
| `ResourceService::read(..) -> ResourceFuture<'a>` | returns `impl Future<Output = Result<Vec<ResourceContents>, CapabilityError>> + Send` |
| `PromptService::get(..) -> PromptFuture<'a>` | returns `impl Future<Output = Result<PromptResult, CapabilityError>> + Send` |
| `AuthenticationPolicy::authenticate(..) -> PolicyFuture<'a>` | returns `impl Future<Output = Result<Principal, PolicyDenial>> + Send` |
| `SuiteOwnerResolver::resolve(..) -> SuiteOwnerFuture<'a>` | returns `impl Future<Output = Result<Option<Uuid>, ToolError>> + Send` |
| `McpServices`, `new(Arc<dyn ToolService>)` | `McpServices<T, R = NoResources, P = NoPrompts>`, `new(tools: T)` |
| `with_resources(Arc<dyn ResourceService>) -> Self` | `with_resources<N: ResourceService>(N) -> McpServices<T, N, P>` |
| `with_prompts(Arc<dyn PromptService>) -> Self` | `with_prompts<N: PromptService>(N) -> McpServices<T, R, N>` |
| `router(config, Arc<dyn IdentityVerifier>, services, Arc<dyn RateLimitStore>, Arc<dyn AuthenticationPolicy>)` | `async fn router<V, S, A, T, R, P>(config, verifier: V, McpServices<T, R, P>, store: S, policy: A)` |
| `Arc<dyn AuthenticationPolicy>` chosen at runtime | `SelectedPolicy<P = JwtOnlyPolicy> { Product(P), KeycloakIntrospection(Box<KeycloakIntrospectionPolicy>) }` |
| `SuiteLinksTool::new(Arc<dyn SuiteLinksRead>, Arc<dyn SuiteOwnerResolver>)` | `SuiteLinksTool<L, O>::new(Arc<L>, O)` |
| `with_suite_links(Arc<dyn SuiteLinksRead>, Arc<dyn SuiteOwnerResolver>) -> Self` | `with_suite_links<L, O>(Arc<L>, O) -> McpServices<WithSuiteLinks<T, L, O>, R, P>` |

`ToolFuture`, `ResourceFuture`, `PromptFuture`, `CapabilityFuture`, `PolicyFuture` and
`SuiteOwnerFuture` are removed. Each port is implemented for `Arc<T>`.

Pass the tool service by value and name its type where a function returns the services:
`fn services(..) -> McpServices<ItemTools>`. Pass `Arc<ProviderVerifier>` and a
`SharedRateLimitStore` to `router`. A policy picked at runtime returns
`SelectedPolicy<impl AuthenticationPolicy>`: wrap the product policy in `SelectedPolicy::Product`, and
convert `KeycloakIntrospectionPolicy` with `.into()`. `SuiteLinksTool::definition()` still exists, but
nothing can infer `L` and `O` without a value, so call the new free function
`baukit_mcp::suite_links_definition()` for the tool manifest.

## baukit-suite

The suite and platform ports drop `#[async_trait]` and the crate no longer depends on `async-trait`.
Remove the attribute from every impl of a suite port and keep writing `async fn`. Each type below
takes its ports as parameters instead of `Arc<dyn Port>`. Most products only touch the
composition in `PostgresSuite` and the platform wiring; the aliases cover the rest.

### Composition

| Old | New |
| --- | --- |
| `PostgresSuite::builder(pool, settings, Arc<dyn RateLimitStore>) -> PostgresSuiteBuilder` | `PostgresSuite::builder<L: RateLimitStore + Clone>(pool, settings, limiter: L)`, a typestate builder |
| `PostgresSuite` | `PostgresSuite<I, R, A = NoSuiteApplier, O = NoSuiteErasure, E = NoSuiteErasure, Q = ReqwestSuitePeerClient, L = SharedRateLimitStore>` |
| `erasure_lookup(Arc<dyn SuiteErasureOwnerLookup>, Arc<dyn ProductErasure>)` | `erasure_lookup<P, F>(Arc<P>, Arc<F>)`, which changes the builder type |
| `limiter() -> Arc<dyn RateLimitStore>` | `limiter() -> &L` |
| `router(&self, Arc<dyn SuiteApi>)` | `router<X: SuiteApi>(&self, api: Arc<X>)` |
| `worker(&self, Arc<dyn JobStore>) -> Result<WorkerRunner, RunnerError>` | `worker<J: JobStore>(&self, Arc<J>) -> Result<SuiteWorker<PostgresSuiteDelivery<..>, J>, RunnerError>` |
| `PostgresSuiteErasure::new(store, owners, Arc<dyn ProductErasure>)` | `PostgresSuiteErasure<O, E>::new(store, Arc<O>, Arc<E>)` |
| `erase_with_suite(&ErasureService, &dyn SuiteErasureNotifier, .., &dyn ProductErasure)` | `erase_with_suite<D, N, P>(&ErasureService<D>, &N, .., &P)` |

The setters `identity`, `replay`, `applier`, `erasure_lookup` and `peer` each change the builder's
type. `build()` still fails with `Missing("identity")` or `Missing("replay")` when you skip one. New
aliases name the results: `PostgresSuiteContext`, `PostgresSuiteDelivery`, `PostgresSuiteModule`,
`PostgresSuiteNotifier` (an `Arc`) and `SuiteWorker<D, J = PostgresJobStore>`. `api()` returns
`Arc<PostgresSuiteModule<..>>`. Pass a `SharedRateLimitStore`, or an `Arc` of your own store, as the
limiter, and `Arc::new(PostgresJobStore::new(pool))` to `worker`. Callers of `erase_with_suite` that
pass references need no change.

### Link services

`SuiteContext`, `SuiteDependencies`, `SuiteLinkService`, `SuiteDeliveryService`, `SuiteIngestService`
and `SuiteModule` take `<P: SuitePorts>`. `SuitePorts` names the `Store`, `Outbox`, `Peer`, `Limiter`,
`Replay` and `Identities` types. Use `compose::PostgresSuitePorts<I, R, Q, L>`, or write your own
`SuitePorts` impl. `SuiteIngestService` and `SuiteModule` take a second parameter
`A = NoSuiteApplier`; `SuiteIngestService::new(context, Arc<A>)` replaces the `Arc<dyn SuiteEventApplier>`
argument, and `with_optional_applier::<NoSuiteApplier>(context, None)` builds one without an applier.
To swap peers in tests, use an enum that implements `SuitePeerClient`.

`PostgresSuiteEventOutbox<I>`, `SuiteErasureNotificationService<K, V>`, `SuiteJobHandler<D>` and
`SuiteHttpState<A>` are generic now, and `SuiteJobHandler::new` takes `Arc<D>` for any
`D: SuiteDeliveryRunner`. `run_hourly_cleanup` is generic over `D`. `inbound_router`, `user_router`
and `limited_router` are generic over `A: SuiteApi`.

### Platform

| Old | New |
| --- | --- |
| `PlatformEventHandler::prepare` returns `Option<Arc<dyn PlatformEventHandler>>` | `type Prepared: PlatformEventHandler`; `prepare` and `prepare_at` return `Option<Self::Prepared>` |
| `PlatformInbox::receive(.., &dyn PlatformEventHandler)` | `receive<H: PlatformEventHandler>(.., &H)` |
| `PlatformReceiver`, `with_clock(Arc<dyn PlatformClock>)` | `PlatformReceiver<I, H, K = SystemPlatformClock>`, `with_clock<C>(Arc<C>) -> PlatformReceiver<I, H, C>` |
| `PlatformConfig::receiver(Arc<dyn PlatformInbox>, Arc<dyn PlatformEventHandler>)` | `receiver<I: PlatformInbox, H: PlatformEventHandler>(Arc<I>, Arc<H>)` |
| `PlatformConfig::entitlements(Arc<dyn EntitlementCache>, Option<Arc<dyn EntitlementSource>>)` | `entitlements<C, S>(Arc<C>, Option<Arc<S>>) -> Entitlements<C, S>` |
| `PlatformConfig::credits(hub) -> Arc<dyn Credits>` | `credits(hub) -> PlatformCredits`, an enum `{ Zero, Hub }` |
| `Entitlements` | `Entitlements<C = NoEntitlementBackend, S = NoEntitlementBackend, K = SystemClock>` |
| `require_role(&dyn AccountPlan, ..)`, `require_feature(&dyn AccountPlan, ..)` | take `&impl AccountPlan` |
| `account_plan_router(Arc<dyn AccountPlan>)` | `account_plan_router<P: AccountPlan>(Arc<P>)` |

A leaf handler declares `type Prepared = Unprepared;`. A decorator uses `ChainedPrepared<Own, Next>`,
and a runtime choice between two handlers is `EitherHandler<A, B>`. A custom inbox replaces
`prepared.as_deref().unwrap_or(handler)` with `handle_prepared(handler, prepared.as_ref(), event, ctx)`.
Standalone callers of `entitlements` pass `None::<Arc<NoEntitlementBackend>>`.

The other platform types follow the same pattern, with defaults for the production types:

- `StandaloneAccountPlan<M = NoOrganizationMembers>`.
- `HubAccountPlan<C, V, R, G = NoOrganizationGrants, K = SystemPlatformClock>`. `new` takes
  `source: V`, `Arc<C>` and `Arc<R>`, and `with_organizations(Arc<H>)` and `with_clock(Arc<N>)` change
  the type. The new trait `ClaimsSource` holds `claims()`, so call sites import it.
- `VerifiedTicketSource<T, J = GuardedJwksSource, K = SystemClock>` and
  `TicketVerifier<J = GuardedJwksSource, K = SystemClock>`. `with_source` takes `Arc<J>`, and
  `with_source_and_clock` takes the clock by value, so tests pass `Arc<TestClock>`.
- `HubClient<K = SystemClock>` with `with_clock(.., Arc<K>)`, and likewise `HubCredits<K>`,
  `HubOrganizations<K>` and `PlatformTicketSource<K>`. `Entitlements::hub_with_clock` takes `Arc<K>`.
- `EntitlementEventHandler<C, S, N>`, with `PreparedEntitlements<C>` now public, and
  `MembershipEvictionHandler<P, N>`.
- `PlatformClock` is implemented for `Arc<T>`.

## baukit-test

`IdentityErasureAdapter` methods return `impl Future<Output = Result<.., Self::Error>> + Send + 'a`, and
`run_worker(&self)` returns `impl Future<Output = Result<(), Self::Error>> + Send`. Write them as
`async fn` and drop `Box::pin`. `InMemoryApiTokenStore::with_service()` returns
`(Arc<Self>, ApiTokenService<Self>)`.

`DataSubjectConformanceAdapter` drops `#[async_trait]` as well. Delete the attribute from your adapter
impl and keep its `async fn` methods. The trait now returns `impl Future + Send`, and nothing else
changes.

## Generated code

The templates follow the same shape, including their own ports in `<app>-ports` and the services in
`<app>-services`. `templates/common/CHANGELOG.md` lists what a generated product copies.
