## Shared agent rules (baukit)

`baukit check agent-docs` keeps this block identical to `lint/agent-rules.md` in baukit.
Edit it there, not here.

### Done means the gate passed

- Run the repo gate before you call a task done. Rust tests run with `-- --include-ignored`, so the
  Docker-gated tests run too. A red gate is never "unrelated" until you have read the failure.
- `baukit check` must pass. Every rule it enforces is listed below.
- You may waive a `baukit check` finding when you can show that it is false. Write the reason into the waiver
  and name the waiver in your final message. A lower level, an excluded path or a higher limit needs a yes
  from a person.

### The baukit checkout

- Skills write `<baukit>` for the checkout of the product's baukit version. It is
  `${XDG_CACHE_HOME:-$HOME/.cache}/baukit/checkouts/v<template_version>`, with `template_version` from
  `baukit.toml`. The strict gate clones it. If it is missing, run
  `git clone --branch v<template_version> --depth 1 https://github.com/PatrickKoss/baukit.git <baukit>`.
- With `source = "path"` under `[dependencies.baukit]`, `<baukit>` is the parent of `path`. In the baukit
  repository it is the repository root. Read it, never edit it.

### Code

- Production code does not panic. `unwrap`, `expect`, `panic!`, indexing and lossy `as` casts are lint
  errors outside tests. Propagate the error or encode the invariant in the type (`let ... else`, `get`,
  `try_from`). `unwrap_or_default` or `.ok()` on a failure that is a bug is not a fix.
- Suppressions carry a reason that names the invariant. Use `#[expect(lint, reason = "...")]`, not
  `#[allow]`. Comment forms (`eslint-disable`, `ast-grep-ignore`, `@ts-expect-error`, `# noqa: CODE`,
  `# nosec`) need `-- reason`, `//nolint:linter` needs `// reason`; `@ts-ignore` is forbidden. The counts in `baukit-check.toml` only go down.
- No bulk suppression: no `eslint-suppressions.json` or `--suppress-all`, no clippy `-A`/`--cap-lints`
  in gate scripts, no lint set to `allow` in `[lints]` or `.cargo/config.toml` rustflags, no eslint rule
  set to `off`/`warn` outside `@baukit/eslint-config`, no golangci `disable`/`exclude` settings.
  Only the mutated builds of `make mutants` cap lints (`cap_lints` in `backend/.cargo/mutants.toml`),
  because a mutated body leaves unused variables, and a denied warning would keep the tests from running.
- No file grows past 1000 lines (Rust) or 500 lines (TS). Allowlisted files may not grow at all: split them.
- Domain logic stays free of frameworks. I/O sits behind a port with an adapter, and services orchestrate.
- TypeScript parses untrusted data with guards (`@baukit/type-guards`), never `as unknown as T`.
- TypeScript keeps every failure. Load data with `useAsyncData`, run actions with `useAsyncAction`, and name
  why a failure does not matter with `ignoreFailure` (`@baukit/async`). An empty `catch` is a lint error.
- Errors that callers tell apart are a `CodedError`. Users read a translated text, never `error.message`.
- Days come from `@baukit/localization-core`, never from the first 10 characters of a timestamp.

### Ownership and dispatch

- Signatures borrow unless the function stores or consumes the value: `&str`, `&[T]`, `&Path`, not
  `String`, `Vec<T>`, `PathBuf`. Return `Cow<'_, str>` when only some paths allocate.
- A parameter that takes any implementation is `impl Trait` or a generic `T: Trait`, never `&dyn Trait`.
- Services are generic over their ports, with bounds on the impl blocks. A type alias names each assembled
  service, and a trait with associated types bundles many ports (`SuitePorts` in baukit-suite).
- A test program builds the router with one test port set, and a swapped fake is an enum variant.
- Port methods return `impl Future<Output = T> + Send`. No `#[async_trait]`, no `Pin<Box<dyn Future>>`.
- A runtime choice between known implementations is an enum that implements the port by matching
  (`ProviderVerifier`, `SharedRateLimitStore`, `SelectedPolicy`, `EitherHandler`), not `Arc<dyn Port>`.
- Type erasure is only for heterogeneous collections: an object-safe `Dyn*` trait with a blanket impl,
  stored as `Box<dyn Dyn*>` or `Arc<dyn Dyn*>` (`DynReadinessCheck` in baukit-ops). Boxed futures live only there.
- Write `x.clone()` or `Arc::clone(&x)`, never `Clone::clone(&x)`. No `Rc<RefCell<_>>`: give the value one owner.

### Security

- SQL on tenant data puts the owner in the WHERE: `WHERE owner_id = $1 AND id = $2`. Loading by id and
  comparing the owner in Rust is a finding. Every route that takes an id gets a test where a second
  principal is denied.
- Every route sits inside the rate limiter, including unauthenticated callbacks, webhooks and
  `/platform/*` routes merged late.
- Outbound HTTP goes through `baukit-egress`. Do not build a raw `reqwest::Client`.
- Types holding secrets never derive `Debug`. Use `secrecy` or a redacting impl. Never log a token.
- Browser code never writes a token to `localStorage`, `sessionStorage`, IndexedDB or caches.
- New dependencies must pass `cargo deny` and `osv-scanner`. Actions are pinned by commit SHA.
- `docs/threat-model.md` lists every trust boundary. When you add a boundary (route, webhook, integration,
  queue, file upload), update it with the `baukit-threat-model` skill and test the controls with
  `baukit-security-testing`.
