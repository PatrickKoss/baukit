# Replace, restore or lose a root key

## Meaning

The root key wraps the data keys in PostgreSQL, and the data keys seal the secrets of the product. Each
environment has its own root key in `deploy/gitops/<environment>/runtime-secret.enc.yaml`, Secret
`<app>-data-keys`, as `current` and `previous`. Use this page in four cases:

- [Planned change](#planned-change): the root key is older than 365 days. `BaukitRootKeyTooOld` fires then.
- [Suspected leak](#suspected-leak): someone else may have the root key.
- [Restore from an older backup](#restore-from-an-older-backup): the backup is from before the last change.
- [Lost root key](#lost-root-key): nobody has the value any more.

## Impact

A root key change has no downtime. The processes read the file again, wrap the data keys with the new key
and need no restart. Without the root key that wrapped them, the data keys and every secret they seal
stay closed.

## First checks

How long the current root key has wrapped the data keys. `BaukitRootKeyTooOld` compares this with 365 days:

```promql triage id=root-key-age expect="> 0"
max(data_key_root_key_age_seconds{service="<service>", environment="<environment>"})
```

Which root keys the file holds, how old they are, and whether the previous one may go. This needs no private
key:

```sh
git fetch
baukit keys status deploy/gitops/<environment>/runtime-secret.enc.yaml --backup-retention-days <days>
```

Whether the current pair opens every data key. Do not change a root key while this is above zero, except to
put a missing one back:

```promql triage id=root-key-unopenable expect="== 0"
max(data_key_unopenable_keys{service="<service>", environment="<environment>"})
```

## Fix

### Planned change

1. Update your branch to the deployed one. Make the private age key of the environment available to SOPS, for
   example with `SOPS_AGE_KEY_FILE`. The change moves an encrypted value, and SOPS cannot do that with the
   public recipient alone.
2. Create the key. The command prints no key and writes only the encrypted file:

   ```sh
   baukit keys new deploy/gitops/<environment>/runtime-secret.enc.yaml
   ```

   It refuses when the file still has an older previous key. `baukit keys status` gives the date from which
   that key may go. Pass `--drop-previous` after that date.
3. Commit and merge. Until then, another run of `baukit keys new` changes nothing.
4. Wait until the data keys are wrapped with the new root key. The number is at least the number of rows in
   `baukit_data_keys`:

   ```promql
   sum(increase(data_key_state_changes_total{service="<service>", environment="<environment>", change="rewrapped"}[1h]))
   ```

   The age of the root key then starts again at zero.

5. Leave `previous` as it is. It opens the backups from before the change. The next planned change replaces it.

### Suspected leak

A new root key does not protect a data key that the other person already opened. Replace both.

1. If the private age key leaked too, replace the recipient first, in `deploy/gitops/.sops.yaml` and with
   `sops updatekeys` in each file. Otherwise the new root key is readable at once.
2. Do steps 1 to 4 of the planned change. If the command asks for `--drop-previous`, first check that the last
   root key change is fully rewrapped. Then pass it, and write down the commit that still holds the key you push
   out. Backups may need it.
3. Make new data keys, once for each ring:

   ```sh
   curl -X POST http://localhost:9090/admin/keys/rotate \
     -H "Authorization: Bearer $OPS_ADMIN_TOKEN" -H 'content-type: application/json' \
     -d '{"ring":"<ring>"}'
   ```

   The service seals every row again. The old data key is gone about a day later. Ring `erasure_hashes` is
   different: the new key only hashes new erasures, and the old key stays while a fence names it. Whoever has
   that key can check whether a subject they know was erased.
4. Whoever has the old root key can still read every database copy from before this change. If such a copy may
   have leaked, treat its secrets as known: end the sessions, and have users connect their accounts again.

### Restore from an older backup

1. Find the root key of the backup's time. The log of the restored service names the data key that does not open.
   If `previous` is the right key, the service opens the backup without any change, and you are done.
2. Otherwise find the commit from before the backup:

   ```sh
   git log --format='%h %cs %s' -- deploy/gitops/<environment>/runtime-secret.enc.yaml
   ```

3. Open both versions in an editor that writes no plaintext copy of its own. Copy the old `current` into
   today's `previous`. An old version may need the age key of its time:

   ```sh
   git show <commit>:deploy/gitops/<environment>/runtime-secret.enc.yaml |
     sops decrypt --input-type yaml --output-type yaml | less
   sops edit deploy/gitops/<environment>/runtime-secret.enc.yaml
   ```

4. Commit and merge. The service opens the data keys with `previous` and wraps them with `current`.
5. Check that `data_key_unopenable_keys` is zero.

### Lost root key

Look for the value before you give it up. Do not restart or delete anything yet.

- The cluster still has the Secret `<app>-data-keys`, also when nobody can open the SOPS file any more.
- The git history has every earlier version of the file, for whoever has the age key of that time.

If one of them has the key, put it back as `previous` or `current` and stop here.

If nobody has it, the sealed data is lost for good. No backup helps, because every backup needs a root key.
These rows cannot be opened:

- browser sessions, so every user has to sign in again,
- stored credentials of other services, so every user has to connect those accounts again,
- secrets of suite links and sign-ins in progress, so the links have to be made again,
- every other row that the product seals with a ring of its own.

The fences of erased subjects stop working too, because nobody can compute their hashes again. A token from
before an erasure would open a new, empty profile for that person. Data that no ring seals is not affected.
Then start over:

1. Stop the API, the worker and any writer outside the chart, such as a script or a product CronJob.
2. Finish the open erasures by hand. The jobs hold the account ids in plain text. Delete each account at the
   identity provider:

   ```sql
   SELECT id, payload->>'subject' AS subject, payload->>'providerId' AS provider
   FROM job_outbox
   WHERE job_type = 'identity.account.delete'
     AND (payload->>'operationId')::uuid IN (SELECT id FROM erasure_operations WHERE state <> 'completed');
   ```

3. Replace the signing keys of the identity provider and sign every user out. This ends the tokens that the
   fences rejected.
4. List the tables with rows that name a key:

   ```sql
   SELECT conrelid::regclass FROM pg_constraint
   WHERE contype = 'f' AND confrelid = 'baukit_data_keys'::regclass;
   ```

5. In one transaction, delete the jobs of step 2, the rows of those tables that name a key and then all rows of
   `baukit_data_keys`. The foreign keys refuse the last step while such a row is left.
6. Write the output of `openssl rand -base64 32` into both `current` and `previous` with `sops edit`, commit and
   merge.
7. Start the processes. They create the first data key of each ring.

## Escalation

Product team. For a leak or a lost key, also the owner of the age keys and whoever handles security incidents,
because users may have to be told.
