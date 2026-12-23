# shellcheck shell=bash
# Sourced by platform-up.sh and platform-lifecycle.sh. Flux multi-tenancy lockdown:
# components/flux-lockdown holds the patches, these helpers render and verify them.

flux_lockdown_components=source-controller,kustomize-controller,helm-controller,notification-controller
flux_lockdown_controllers=(source-controller kustomize-controller helm-controller notification-controller)
flux_lockdown_images=(
  ghcr.io/fluxcd/source-controller:v1.10.3@sha256:bd319b86a104e1e9ead3b72031f6c34effb667d05392e5ac6dda2b3ada53637d
  ghcr.io/fluxcd/kustomize-controller:v1.10.3@sha256:1602681c9415de22d3dd9164b9e12713716e82856e1010c383b5f6dd3d5ccf4d
  ghcr.io/fluxcd/helm-controller:v1.7.3@sha256:c242ddc0cc273b3c9c40081e67245c5f3e943f24276792938a3185418f9d4ebd
  ghcr.io/fluxcd/notification-controller:v1.10.2@sha256:74d21c931e072ab5ec8880f4b83a1cc3d243e530b20633183deea125a1069098
)
flux_lockdown_expected_args=(
  "kustomize-controller --no-cross-namespace-refs=true"
  "kustomize-controller --no-remote-bases=true"
  "kustomize-controller --default-service-account=default"
  "kustomize-controller --override-manager=flux"
  "helm-controller --no-cross-namespace-refs=true"
)

flux_lockdown_render_clean_up() {
  trap '' HUP INT TERM
  rm -rf -- "$work"
}
flux_lockdown_render_clean_up_and_exit() {
  flux_lockdown_render_clean_up
  trap - EXIT
  exit "$1"
}

# Usage: flux_lockdown_render <platform-dir> <flux-version>. Prints the patched install manifests.
flux_lockdown_render() (
  local platform_dir=$1
  local version=$2
  local work
  work=$(mktemp -d)
  trap flux_lockdown_render_clean_up EXIT
  trap 'flux_lockdown_render_clean_up_and_exit 129' HUP
  trap 'flux_lockdown_render_clean_up_and_exit 130' INT
  trap 'flux_lockdown_render_clean_up_and_exit 143' TERM
  flux install --version="$version" --components="$flux_lockdown_components" \
    --network-policy=false --export >"$work/gotk-components.yaml"
  cp -R "$platform_dir/components/flux-lockdown" "$work/flux-lockdown"
  cat >"$work/kustomization.yaml" <<YAML
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - gotk-components.yaml
components:
  - flux-lockdown
YAML
  kustomize build "$work"
)

# Usage: flux_lockdown_wait. Waits for every installed controller to roll out.
flux_lockdown_wait() {
  local controller
  for controller in "${flux_lockdown_controllers[@]}"; do
    kubectl -n flux-system rollout status "deployment/$controller" --timeout=5m
  done
}

# Usage: flux_lockdown_missing. Prints one "<controller> <flag>" line per lockdown flag the live
# controllers lack, one "<controller> image <ref>" line per controller not running its pinned
# image, one "<controller> cpu limit" line per controller whose live container keeps a CPU limit,
# and "flux-system serviceAccountName" when the bootstrap Kustomization exists without
# spec.serviceAccountName=kustomize-controller.
flux_lockdown_missing() {
  local entry controller flag args
  for entry in "${flux_lockdown_expected_args[@]}"; do
    controller=${entry%% *}
    flag=${entry#* }
    args=$(kubectl -n flux-system get deployment "$controller" \
      -o jsonpath='{range .spec.template.spec.containers[0].args[*]}{@}{"\n"}{end}' 2>/dev/null) || args=
    grep -qxF -- "$flag" <<<"$args" || printf '%s %s\n' "$controller" "$flag"
  done
  local image live_image
  for image in "${flux_lockdown_images[@]}"; do
    controller=${image##*/}
    controller=${controller%%:*}
    live_image=$(kubectl -n flux-system get deployment "$controller" \
      -o jsonpath='{.spec.template.spec.containers[0].image}' 2>/dev/null) || live_image=
    [[ $live_image == "$image" ]] || printf '%s image %s\n' "$controller" "$image"
  done
  local cpu_limit
  for controller in "${flux_lockdown_controllers[@]}"; do
    cpu_limit=$(kubectl -n flux-system get deployment "$controller" \
      -o jsonpath='{.spec.template.spec.containers[0].resources.limits.cpu}' 2>/dev/null) || cpu_limit=
    [[ -z $cpu_limit ]] || printf '%s cpu limit %s\n' "$controller" "$cpu_limit"
  done
  local sync_sa
  if sync_sa=$(kubectl -n flux-system get kustomizations.kustomize.toolkit.fluxcd.io flux-system \
    -o jsonpath='{.spec.serviceAccountName}' 2>/dev/null); then
    [[ $sync_sa == kustomize-controller ]] || printf 'flux-system serviceAccountName\n'
  fi
}

# Usage: flux_lockdown_verify <platform-dir>. Fails with the missing flags and the fix.
flux_lockdown_verify() {
  local platform_dir=$1
  local missing
  missing=$(flux_lockdown_missing)
  if [[ -n $missing ]]; then
    printf 'ERROR: Flux multi-tenancy lockdown is incomplete:\n%s\n' "$missing" >&2
    printf 'Add the patches and images in %s/components/flux-lockdown/kustomization.yaml to the GitOps\n' \
      "$platform_dir" >&2
    printf 'repository flux-system/kustomization.yaml and run up again.\n' >&2
    return 1
  fi
  printf 'Flux multi-tenancy lockdown is active.\n'
}
