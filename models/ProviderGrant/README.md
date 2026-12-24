# M-16 ProviderGrant

The refresh token of one connected provider, the renewals that use it, and an owner who can disconnect and
connect again. The provider accepts a refresh token once. When it sees an older one of the same grant, it
takes the caller for a thief and revokes the grant. Any answer can get lost and any process can die.

## The protocol

1. Claim the connection. The claim belongs to one renewal and ends after a while by itself.
2. Read the stored token and its version. A token that is known as refused ends the renewal here.
3. Record the request, which extends the claim, and only then ask the provider.
4. Store the new token if the vault still holds the version that was read. A failed write is repeated. The
   request is not.
5. End the claim. After a refusal, write down which token the provider refused.

When the answer is lost, the next renewal sends the same token again. That works with a provider that did
not get the request or accepts a repeat. A provider with reuse detection refuses it, and the connection
shows "connect again".

## What maps to what

| Model | Code |
|---|---|
| `vault`, `Store` | the credentials row and `VersionedCredentialVault::replace_version` |
| `claim`, `Claim` | `RenewalStore::claim` with the short lease |
| `Ask` | `RenewalStore::record_request`, which extends the lease only for the run that holds the claim |
| `Grant`, `Refuse`, `Unreached` | the token endpoint. `heard = FALSE` is a lost or unreadable answer |
| `refused` | the `refused` column with the digest of the tokens |
| `End` | `RenewalStore::end` |
| `Kill` | the process dies. A dropped job handler is not one: the renewal runs in its own task |
| `Disconnect` | `TokenRenewals::disconnect` |
| `Connect` | the product stores the tokens of a new consent with `CredentialVault::store` |

## Invariants

- `OneRequestPerToken`: two requests never carry one token at the same time, and none goes out while an
  answer to that token waits for its store.
- `NoRequestAfterStore`: a token is not sent after its successor was stored.
- `DisconnectStays`: a renewal does not bring a removed connection back.
- `NoOlderToken`: the vault holds the newest token that it ever got, or none.
- `RefusalIsVisible`: a stored token that the provider refused is known as refused.
- `NoEndlessRetry`: a token that is known as refused is not sent again.

## Configs

| Config | Expect |
|---|---|
| `ProviderGrant.cfg` | pass |
| `ProviderGrant_no_claim_current.cfg` | violation of `OneRequestPerToken`: two renewals send the same token |
| `ProviderGrant_disconnect_undone_current.cfg` | violation of `DisconnectStays`: a plain store brings the connection back |
| `ProviderGrant_older_token_current.cfg` | violation of `NoOlderToken`: a plain store replaces the token of a new consent |
| `ProviderGrant_endless_retry_current.cfg` | violation of `NoEndlessRetry`: nobody writes down the refusal |

## Limits

- A run that asks keeps its claim until it ends or dies. In the code this holds because the renewal gives up
  20 seconds before the lease of its request ends. A process that stands still for longer than that breaks
  the assumption.
- The pause before a repeat and its growth are time, which the model leaves out. The tests with a paused clock
  cover them.
- `Connect` makes the token and stores it in one step.

## Trace validation

`provider_grant_trace_matches_the_model` in `baukit-integrations` runs callers of two `TokenRenewals` on one
in-memory vault and store, against a provider with reuse detection. It drops callers, kills runs, loses
answers of the provider and of the stores, disconnects and connects in a seeded random order. The ports write
the lines, so the renewal code itself stays free of them.

| Golden | Verdict |
|---|---|
| `lost_answer_then_connect_again.ndjson` | accepted. The process dies with the answer, the repeat is refused, and a new consent works |
| `disconnect_undone_rejected_at_6.ndjson` | rejected at the store that brings a removed connection back |
| `refused_token_sent_again_rejected_at_13.ndjson` | rejected at the request with a refused token |
| `two_requests_at_once_rejected_at_4.ndjson` | rejected at the claim of the second run, while the first run asks |
