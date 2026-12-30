# Release an image together with its settings

This guide is for products that Flux and Flagger release with the chart `baukit-app`. It has two procedures. Use the
first when a release renames or removes a setting. Use the second when old and new processes must never run at the same
time. The names fit the generated `deploy/gitops`. `<app>` is the name of the HelmRelease.

## What each process gets

The chart writes `config.overrides`, `api.env`, `worker.env` and the `mcp` values as plain variables into the pod
template that also names the image. A setting and an image that arrive in one Helm upgrade therefore change together.

| Process | When it changes |
|---|---|
| migrate Job | first, before Helm changes any Deployment. When it fails, the upgrade stops there |
| worker, CronJobs | in the Helm upgrade, without a canary. For a moment an old and a new worker run side by side |
| `<app>-api` | in the Helm upgrade. These are the canary pods |
| `<app>-api-primary` | keeps the old image and the old variables until Flagger promotes the canary |

If only one half arrives, one image meets a setting that it does not know:

- When the image refuses the setting, as with a renamed key, the migrate Job reads the same configuration and stops the
  upgrade. Nothing changes in the cluster, and the upgrade works once the other half arrives.
- With `migration.enabled: false` nothing stops it. The API canary crashes and Flagger goes back after
  `canary.progressDeadlineSeconds`. New worker pods crash beside the old one. With `worker.singleInstance: true` no
  worker runs, because Kubernetes stops the old one first. The pods of CronJobs fail.
- When the image accepts the setting but cannot work with it, the migrate Job does not help. An example is
  `backing.postgres.dedicated.urlSecretRef`. An old image then logs in as `<product>_app` before the migration has given
  that role any rights, and its worker gets `permission denied` for each statement.

## Order

Three files belong together. They patch the same HelmRelease or name its chart:

- the setting, in `deploy/gitops/<environment>/environment.yaml` or in a component of that environment. Don't put it
  into `base/`, because testing and production get the image at different times.
- the image tags, in `deploy/gitops/<environment>/release.yaml`
- the chart version, in `deploy/gitops/base/chart-source.yaml`. The new chart runs the old images and the old values
  with the same pods as before, so it may arrive earlier.

Setting and tags have to reach Flux in the same push. They can be two commits, because Flux reads only the last commit
of the branch. Nobody else pushes `main` in between.

**The release tool runs on your machine.** Commit the setting and don't push it. Then run `scripts/release.sh` for
testing or `scripts/promote.sh` for production. The script adds the commit with the tags and pushes both.

**A workflow writes the tags.** The generated `release.yml` starts after a push to `main`, and `promote.yml` when you
start it. Both push the tags later than your merge, so a setting in the merge arrives too early. Hold the HelmRelease
back:

```sh
kubectl -n <namespace> patch helmrelease <app> --field-manager=release-stop --type merge -p '{"spec":{"suspend":true}}'
# Merge the setting. Wait until the workflow has pushed release.yaml and Flux has applied that commit.
kubectl -n <namespace> get helmrelease <app> -o yaml   # spec.values has the new tags and the new setting
flux -n <namespace> resume helmrelease <app>
```

Don't use `flux suspend` here. The platform runs kustomize-controller with `--override-manager=flux`. Flux then removes
each field that the `flux` command or a plain `kubectl` wrote, the next time it applies the commit. The HelmRelease
would start with the push that it has to wait for. A field manager with another name keeps `suspend`.

Without the pause, the setting has to wait for the commit with the tags. Leave it out of the merge and let the script
on your machine write the tags, as above. Make sure that no workflow has pushed them before you.

**A setting in a Secret.** Flagger gives `<app>-api-primary` a copy of each Secret and refreshes it only at a
promotion. The worker, the CronJobs and the migrate Job read the original, and a changed Secret alone starts a canary
with the old image. So don't edit the Secret. Create one with a new name and change the reference in the same push as
the tags. Delete the old one after the promotion.

### When the chart arrives later than the values

The chart comes from a GitRepository object of its own, so Helm can run once with the new values and the old chart. The
0.51.4 chart refuses `backing.postgres.dedicated.urlSecretRef` and `backing.postgres.shared.migration` with
`additional properties ... not allowed`. That is before the migrate Job, and Flux tries again with the new chart. Values
without these two give the same pods with both charts. Then Helm may run twice, and the second migrate Job finds nothing
to do. You need no order for this case.

## Going back

- **Flagger goes back by itself.** Only the API returns. `<app>-api-primary` never left the old image and the old
  setting. The worker and the CronJobs stay on the new image, and the migrations stay applied.
- **Flux goes back after a failed upgrade.** Helm restores the last release, so image and setting return together. The
  migrate Job does not run.
- **You go back through Git.** Revert the commit with the tags and the commit with the setting in one push. If you
  revert only the tags, the old image gets the new setting. Leave the chart version as it is.

  If the release had migrations, also set `migration.enabled: false` for this HelmRelease in the same push. The old
  migrate image does not have the new files and stops with `Error: VersionMissing(<number>)`. A seed Job that calls the
  migrator stops in the same way, so set `seed.enabled: false` too. Remove both values with the next release.
  [Undo a release with migrations](../guide/undo-release-with-migrations.md) has the steps and the checks.

## Stop the old release before the new one starts

A canary runs old and new API pods side by side, and a worker rollout does the same. This order avoids both. The API
answers 503 from the moment you stop it until new primary pods are ready.

**Before the release.** The generated `base/helmrelease.yaml` sets `upgrade.remediation.retries: 3`. With it, Flux
answers a failed upgrade with the old release, and the old worker starts again beside the new API. Set
`spec.upgrade.remediation.retries: 0` in `environment.yaml` of the environment, in the same push as the tags. Then check
that no rollout is running:

```sh
kubectl -n <namespace> get helmrelease,canary   # Ready is True, and the canary is Succeeded or Initialized
kubectl -n <namespace> get hpa                  # note MINPODS of <app>-api-primary, if you have an HPA
```

1. Hold the HelmRelease back and let the push arrive, as in [Order](#order). Go on when `spec.values` has the new tags
   and `spec.upgrade.remediation.retries` is 0.

   ```sh
   kubectl -n <namespace> patch helmrelease <app> --field-manager=release-stop --type merge \
     -p '{"spec":{"suspend":true}}'
   # after the push has arrived:
   kubectl -n <namespace> get helmrelease <app> \
     -o custom-columns='SUSPEND:.spec.suspend,RETRIES:.spec.upgrade.remediation.retries,VALUES:.spec.values'
   ```

   `SUSPEND` must still be `true`. With `flux suspend` it would be empty, as [Order](#order) explains.

2. Stop the old processes. An HPA does nothing while its Deployment has 0 replicas. Also suspend each CronJob and stop
   each Deployment of your own that does the same work.

   ```sh
   kubectl -n <namespace> scale --replicas=0 \
     deployment/<app>-worker deployment/<app>-api-primary deployment/<app>-api
   kubectl -n <namespace> wait --for=delete pod --timeout=5m \
     -l 'baukit.dev/workload in (<app>-worker,<app>-api-primary,<app>-api)'
   kubectl -n <namespace> get pods -l 'baukit.dev/workload in (<app>-worker,<app>-api-primary,<app>-api)'
   ```

   The last command must list nothing. A pod in `Terminating` still works, so don't delete it with `--force`. If its
   node is gone, make sure that the machine is off before you go on.
3. Let Flagger promote without an analysis, because no old pod is there to take the traffic. Then start the release:

   ```sh
   kubectl -n <namespace> patch canary <app>-api --type merge -p '{"spec":{"skipAnalysis":true}}'
   flux -n <namespace> resume helmrelease <app>
   ```

   The migrate Job runs, Helm starts the new worker, and Flagger starts `<app>-api` with the new image and copies it to
   `<app>-api-primary`.
4. Wait until all three show the new image and the worker runs. Don't wait for the phase `Succeeded`, which the canary
   still has from the last release.

   ```sh
   kubectl -n <namespace> get deployment <app>-worker <app>-api <app>-api-primary \
     -o custom-columns='NAME:.metadata.name,IMAGE:.spec.template.spec.containers[0].image,REPLICAS:.spec.replicas'
   ```

   With an HPA, Flagger does not touch the number of primary pods. **Only when `<app>-api-primary` shows the new
   image**, scale it to the number you noted. Before that, the command starts the old image again.

   ```sh
   kubectl -n <namespace> scale deployment/<app>-api-primary --replicas=<minimum>
   kubectl -n <namespace> rollout status deployment/<app>-api-primary
   ```

   Without an HPA, Flagger sets the number itself. If the primary or the worker stays at 0 with the new image,
   scale it up by hand.
5. Clean up. Set `skipAnalysis` back and restore `retries` with the next push. Resume your CronJobs.

   ```sh
   kubectl -n <namespace> patch canary <app>-api --type merge -p '{"spec":{"skipAnalysis":false}}'
   ```

**How long it takes.** Add up the time that old pods need to end, at most 45 s for the API and 60 s for the worker with
the chart's defaults, then the migrate Job, the start of the worker, up to two times `canary.analysis.interval` with its
default of 1 minute, and the start of the primary pods. Flagger looks once per interval. The first time it starts the
canary pods, the second time it promotes them. If they are not ready by then, add one interval. A generated product
with idle pods and one migration needed about 2 minutes. With an HPA, add the time until you scale the primary. Expect
several minutes and announce them. Try it in testing first and measure it there.

**When the new release fails.** `<app>-api-primary` still has the old image, so leave it at 0 and fix the new release.
To return to the old one, stop everything new first with step 2, and check that the old code can still read what the
new one wrote. Then follow [Going back](#going-back).

If the canary is still `Progressing` when you scale `<app>-api` to 0, Flagger does not start it again. It takes 0 of 0
pods as ready and copies the next image to `<app>-api-primary`, although no pod has run it. The primary then stays at 0
until you scale it. Watch its first pod, because nothing has tested the image.
