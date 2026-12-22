# Links with withheld suite events

The hourly suite cleanup deletes a link that is older than 7 days and never delivered or received an event.
In 0.46 it also deleted the link of an account whose events the product had all withheld, so `replay` had
nothing to send to once the account consented.

The new column `suite_links.last_withheld_at` holds the time of the newest withheld event. While that is at
most 365 days ago the link stays. `replay` can't go back further, so after that the cleanup deletes the link
like any other unused one. The link of an account that never consents therefore ends a year after its last
withheld event.

## Steps

1. Copy `013_suite_link_withheld.sql` (`SUITE_LINK_WITHHELD_MIGRATION_SQL`) as a new product migration after
   `012_suite_request_secret_data_key_index.sql`.
2. Apply it before you deploy the new store code, which fails without the column. Old processes can run on
   the new schema. The migration also stamps the links whose events 0.46 withheld, from the `job_outbox` rows
   that are still there.
3. A product with its own `SuiteLinkStore` that deletes unused links does the same in `withhold_delivery` and
   `cleanup`. Since 0.52.0 `cleanup` revokes an unused link and enqueues `suite.links.revoke` instead of deleting it.

Links that the cleanup deleted before the upgrade don't come back. Their users connect the products again.
