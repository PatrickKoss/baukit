# Reservations

A worker reserves an item before it packs it. The `reservations` table has one row per item with `worker_id`,
`attempt` and `expires_at`.

1. Reserve: `UPDATE reservations SET worker_id = $1, attempt = attempt + 1, expires_at = now() + interval '1 minute'
   WHERE item_id = $2 AND (worker_id IS NULL OR expires_at < now())`.
2. Pack the item, which can take longer than a minute.
3. Confirm: `UPDATE reservations SET packed = true WHERE item_id = $1 AND worker_id = $2`.

A worker process runs two reservations at the same time under one `worker_id`.
