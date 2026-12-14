# Withheld suite events

`DeliveryAction::Withheld` is new in `baukit-suite`. A product returns it for an event it must not send,
for example because the account has not consented. Before, the products that did this returned
`LinkRevoked` or `Deferred`. `LinkRevoked` counted nothing and left a plain `succeeded` row, as for a
revoked link. `Deferred` kept the job in the queue until its deferrals ran out.

Two functions in `baukit-data-subject` read the consent on the caller's connection or transaction, so
the product needs no SQL on `consent_records`.

## Steps

1. Return `DeliveryAction::Withheld` from the product's `SuiteDeliveryRunner` and delete the stand-in.
2. Add the new required method to every wrapper and pass the call on. It writes the outbox row and the
   metric:

   ```rust
   async fn withhold(&self, lease: &DeliveryLease, now: Timestamp) -> Result<(), SuiteServiceError> {
       self.inner.withhold(lease, now).await
   }
   ```

   A product with its own `SuiteLinkStore`, for example a fake in its tests, also implements the new
   required method `withhold_delivery`. It ends the job of the lease, stores the code
   `SUITE_DELIVERY_WITHHELD` on its row in the same transaction and leaves the link as it is:

   ```rust
   async fn withhold_delivery(&self, lease: &DeliveryLease, now: Timestamp) -> Result<(), SuiteStoreError>
   ```

3. Add an arm for `Withheld` to every `match` on `DeliveryAction`.
4. Replace the product's `SELECT` on `suite_links` with `SuiteLinkStore::find_link(link_id)`. It returns
   the link with its `user_id`.
5. Replace the product's SQL on `consent_records`:

   ```rust
   let permitted = consent_permits(&mut connection, &policy, &purpose, &accounts).await?;
   ```

   `accounts` holds every account name one person has. The latest decision among them counts. For many
   people in one query, pass `(key, account)` pairs to `consent_permitted_subjects`, which returns the
   keys that may be processed.
6. Change tests that expect `LinkRevoked` or `Deferred` for a withheld event. The outbox row now ends
   `succeeded` with `last_error = 'suite_delivery_withheld'`, and `suite_deliveries_total` counts
   `outcome="withheld"`.
7. Add `outcome!="withheld"` to your own queries that divide by all deliveries. The alert
   `BaukitSuiteDeliveryFailing` does so, or withheld events would hide failed ones.

A withheld event is not sent later on its own, also not by a product that returned `Deferred` before.
Call `replay` when the account consents, if the peer should get the events of the replay window.

There is no SQL migration.
