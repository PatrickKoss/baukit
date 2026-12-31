#!/usr/bin/env bash
set -euo pipefail

# The tests below run these scripts themselves and must not write into this step's counts.
counts_file=${BAUKIT_GATE_COUNTS:-}
unset BAUKIT_GATE_COUNTS
test_report_dir=${BAUKIT_GATE_TEST_REPORT_DIR:-}
unset BAUKIT_GATE_TEST_REPORT_DIR

platform_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd -- "$platform_dir/../.." && pwd)
cache_dir="$platform_dir/.helm-cache"

# shellcheck source=deploy/lib/tools.sh
. "$repo_root/deploy/lib/tools.sh"
# shellcheck source=deploy/lib/chart-pull.sh
. "$repo_root/deploy/lib/chart-pull.sh"
if ! command -v python3 >/dev/null 2>&1; then
  printf 'ERROR: required platform validation tool is missing: python3\n' >&2
  exit 2
fi
baukit_use_tools "$repo_root" kustomize kubeconform helm flux kyverno

schema_dir="$cache_dir/crd-schemas"
# generate.py builds the schemas of the built-in kinds from this pinned _definitions.json.
kubernetes_schema_commit=2bfaff3898a7a4fa4e4760da3d2656211c9b4c71
kubernetes_definitions_sha256=ce5535db873c37e5e16a1e8e4b4fa0a17bf3cdd3847394e135aeaff3bfcfc9a3
kubernetes_definitions="$cache_dir/kubernetes-definitions-$kubernetes_schema_commit.json"
kubernetes_definitions_url=${BAUKIT_KUBERNETES_DEFINITIONS_URL:-https://raw.githubusercontent.com/yannh/kubernetes-json-schema/$kubernetes_schema_commit/master/_definitions.json}
crd_schema_template="$schema_dir/{{ .ResourceKind }}_{{ .ResourceAPIVersion }}.json"
builtin_schema_template="$schema_dir/{{ .ResourceKind }}{{ .KindSuffix }}.json"

# Every kind needs a schema from generate.py, so a kind without one is an error and nothing is
# downloaded here.
run_kubeconform() {
  kubeconform -strict -summary \
    -schema-location "$crd_schema_template" \
    -schema-location "$builtin_schema_template" \
    "$@"
}

# Fetches the pinned definitions into the cache unless present. A cached or fetched file whose
# sha256 differs from the pin fails, and a fetched one is not kept.
ensure_kubernetes_definitions() {
  if [[ ! -s $kubernetes_definitions ]]; then
    printf '==> fetching kubernetes-json-schema definitions %s\n' "$kubernetes_schema_commit" >&2
    mkdir -p "$cache_dir"
    local download
    download=$(mktemp "$kubernetes_definitions.download.XXXXXX")
    if ! curl -fsSL --retry 3 --retry-all-errors -o "$download" "$kubernetes_definitions_url"; then
      rm -f -- "$download"
      printf 'ERROR: kubernetes-json-schema definitions are not cached and could not be fetched\n' >&2
      return 1
    fi
    if ! printf '%s  %s\n' "$kubernetes_definitions_sha256" "$download" | sha256sum --check --quiet >&2; then
      rm -f -- "$download"
      printf 'ERROR: fetched kubernetes-json-schema definitions do not match the pinned sha256\n' >&2
      return 1
    fi
    mv -- "$download" "$kubernetes_definitions"
  fi
  if ! printf '%s  %s\n' "$kubernetes_definitions_sha256" "$kubernetes_definitions" | sha256sum --check --quiet >&2; then
    printf 'ERROR: %s does not match its pinned sha256\n' "$kubernetes_definitions" >&2
    return 1
  fi
}

# Consumers call this to get the verified definitions path for schemas/generate.py.
if [[ ${1:-} == --kubernetes-definitions ]]; then
  ensure_kubernetes_definitions || exit 1
  printf '%s\n' "$kubernetes_definitions"
  exit
fi

# Checks a consumer's overlays: validate.sh --target REPO_ROOT --rendered DIR OVERLAY_DIR...
# Kustomizations with sourceRef GitRepository/flux-system resolve under REPO_ROOT, those with
# GitRepository/baukit under this checkout. An overlay's reconciliation.yaml gets the ordering checks.
if [[ ${1:-} == --target ]]; then
  target_root=${2:?--target needs the consumer repository root}
  [[ ${3:-} == --rendered && -n ${4:-} && $# -ge 5 ]] || {
    printf 'usage: %s --target REPO_ROOT --rendered DIR OVERLAY_DIR...\n' "$0" >&2
    exit 2
  }
  target_rendered=$4
  shift 4
  target_reconciliations=()
  for overlay in "$@"; do
    [[ -f $overlay/kustomization.yaml ]] || {
      printf 'ERROR: %s is not a kustomize overlay\n' "$overlay" >&2
      exit 2
    }
    if [[ -f $overlay/reconciliation.yaml ]]; then
      target_reconciliations+=("$overlay/reconciliation.yaml")
    fi
  done
  source_roots=(--source-root "flux-system=$target_root")
  status=0
  printf '==> exclusive bases\n'
  PYTHONDONTWRITEBYTECODE=1 python3 "$platform_dir/lint/check_exclusive_bases.py" "$@" || status=1
  printf '==> flux dependencies\n'
  for overlay in "$@"; do
    kustomize build "$overlay" |
      PYTHONDONTWRITEBYTECODE=1 python3 "$platform_dir/lint/check_flux_depends.py" /dev/stdin || status=1
  done
  if ((${#target_reconciliations[@]})); then
    printf '==> monitor CRD ordering\n'
    PYTHONDONTWRITEBYTECODE=1 python3 "$platform_dir/lint/check_monitor_order.py" \
      --rendered "$target_rendered" "${source_roots[@]}" "${target_reconciliations[@]}" || status=1
    printf '==> admission ordering\n'
    PYTHONDONTWRITEBYTECODE=1 python3 "$platform_dir/lint/check_admission_order.py" \
      --kustomize "$(command -v kustomize)" "${source_roots[@]}" "${target_reconciliations[@]}" || status=1
  fi
  exit "$status"
fi

if [[ ${1:-} == --kubeconform ]]; then
  shift
  if [[ ! -f $schema_dir/.inputs.sha256 ]]; then
    printf 'ERROR: no generated CRD schemas in %s; run %s first\n' "$schema_dir" "$0" >&2
    exit 2
  fi
  run_kubeconform "$@"
  exit
fi

render_output=""
pre_rendered=""
while (($# > 0)); do
  case "$1" in
    --render-to)
      (($# >= 2)) || { printf 'ERROR: --render-to needs a directory\n' >&2; exit 2; }
      render_output=$2
      shift 2
      ;;
    --render-to=*)
      render_output=${1#--render-to=}
      shift
      ;;
    --rendered)
      (($# >= 2)) || { printf 'ERROR: --rendered needs a directory\n' >&2; exit 2; }
      pre_rendered=$2
      shift 2
      ;;
    --rendered=*)
      pre_rendered=${1#--rendered=}
      shift
      ;;
    *)
      printf 'usage: %s [--render-to DIR | --rendered DIR]\n' "$0" >&2
      exit 2
      ;;
  esac
done

if [[ -n $render_output && -n $pre_rendered ]]; then
  printf 'ERROR: --render-to and --rendered cannot be combined\n' >&2
  exit 2
fi

if [[ -z $render_output && -z $pre_rendered && -n ${BAUKIT_PLATFORM_RENDERED_DIR:-} ]]; then
  pre_rendered=$BAUKIT_PLATFORM_RENDERED_DIR
fi

if [[ -n $pre_rendered ]]; then
  if [[ ! -d $pre_rendered ]] || [[ -z $(find "$pre_rendered" -maxdepth 1 -type f -name '*.yaml' -print -quit) ]]; then
    printf 'ERROR: rendered platform directory is missing or empty: %s\n' "$pre_rendered" >&2
    exit 2
  fi
fi

if [[ -z $render_output ]]; then
  baukit_use_tools "$repo_root" pyyaml
fi

pinned_flux_version=v$(baukit_tool_version "$repo_root" flux)
tools_root=${BAUKIT_TOOLS_DIR:-$repo_root/.tools}
max_jobs=${BAUKIT_GATE_WORKERS:-$(nproc 2>/dev/null || echo 4)}
case "$max_jobs" in
  ''|*[!0-9]*|0) max_jobs=4 ;;
esac

mkdir -p "$cache_dir/repository-cache"
export HELM_REPOSITORY_CONFIG="$cache_dir/repositories.yaml"
export HELM_REPOSITORY_CACHE="$cache_dir/repository-cache"

work_dir=$(mktemp -d)
bg_pids=()
clean_up() {
  trap '' HUP INT TERM
  local running
  mapfile -t running < <(jobs -p)
  ((${#running[@]} == 0)) || {
    kill "${running[@]}" 2>/dev/null || true
    wait "${running[@]}" 2>/dev/null || true
  }
  rm -rf -- "$work_dir"
}
clean_up_and_exit() {
  clean_up
  trap - EXIT
  exit "$1"
}
trap clean_up EXIT
trap 'clean_up_and_exit 129' HUP
trap 'clean_up_and_exit 130' INT
trap 'clean_up_and_exit 143' TERM

if [[ -n $pre_rendered ]]; then
  rendered_dir=$pre_rendered
else
  rendered_dir="$work_dir/rendered"
  mkdir -p "$rendered_dir"
fi

strip_yaml_quotes() {
  local value=$1
  if [[ $value == \"*\" && $value == *\" ]]; then
    value=${value#\"}
    value=${value%\"}
  elif [[ $value == \'*\' && $value == *\' ]]; then
    value=${value#\'}
    value=${value%\'}
  fi
  printf '%s' "$value"
}

metadata_field() {
  local document=$1
  local key=$2
  awk -v wanted="$key" '
    $0 == "metadata:" { in_metadata = 1; next }
    in_metadata && /^[^ ]/ { exit }
    in_metadata && index($0, "  " wanted ":") == 1 {
      value = substr($0, length(wanted) + 4)
      sub(/^[[:space:]]+/, "", value)
      print value
      exit
    }
  ' "$document"
}

spec_url() {
  local document=$1
  awk '
    $0 == "spec:" { in_spec = 1; next }
    in_spec && index($0, "  url:") == 1 {
      value = substr($0, 7)
      sub(/^[[:space:]]+/, "", value)
      print value
      exit
    }
  ' "$document"
}

chart_field() {
  local document=$1
  local key=$2
  awk -v wanted="$key" '
    $0 == "  chart:" { in_chart = 1; next }
    in_chart && $0 == "    spec:" { in_chart_spec = 1; next }
    in_chart_spec && index($0, "      " wanted ":") == 1 {
      value = substr($0, length(wanted) + 9)
      sub(/^[[:space:]]+/, "", value)
      print value
      exit
    }
  ' "$document"
}

source_ref_field() {
  local document=$1
  local key=$2
  awk -v wanted="$key" '
    $0 == "      sourceRef:" { in_source_ref = 1; next }
    in_source_ref && index($0, "        " wanted ":") == 1 {
      value = substr($0, length(wanted) + 11)
      sub(/^[[:space:]]+/, "", value)
      print value
      exit
    }
    in_source_ref && $0 !~ /^        / && $0 !~ /^[[:space:]]*$/ { exit }
  ' "$document"
}

spec_ref_field() {
  local document=$1
  local key=$2
  awk -v wanted="$key" '
    $0 == "  ref:" { in_ref = 1; next }
    in_ref && index($0, "    " wanted ":") == 1 {
      value = substr($0, length(wanted) + 7)
      sub(/^[[:space:]]+/, "", value)
      print value
      exit
    }
    in_ref && $0 !~ /^    / { exit }
  ' "$document"
}

chart_ref_field() {
  local document=$1
  local key=$2
  awk -v wanted="$key" '
    $0 == "  chartRef:" { in_chart_ref = 1; next }
    in_chart_ref && index($0, "    " wanted ":") == 1 {
      value = substr($0, length(wanted) + 7)
      sub(/^[[:space:]]+/, "", value)
      print value
      exit
    }
    in_chart_ref && $0 !~ /^    / { exit }
  ' "$document"
}

# Checks out config/crd of the commit that the gateway-api GitRepository pins, unless cached. Git
# verifies the content against the commit hash.
ensure_gateway_api() {
  local source_file="$platform_dir/gateway-api/git-repository.yaml"
  local commit url checkout
  commit=$(spec_ref_field "$source_file" commit)
  url=$(spec_url "$source_file")
  if [[ ! $commit =~ ^[0-9a-f]{40}$ ]]; then
    printf 'ERROR: %s pins no commit\n' "$source_file" >&2
    return 1
  fi
  gateway_api_dir="$cache_dir/gateway-api-$commit"
  [[ -d $gateway_api_dir ]] && return 0
  printf '==> fetching %s at %s\n' "$url" "$commit"
  checkout="$work_dir/gateway-api"
  if ! git init --quiet --bare "$checkout.git" ||
    ! git -C "$checkout.git" fetch --quiet --depth 1 "$url" "$commit" ||
    ! mkdir "$checkout" ||
    ! git -C "$checkout.git" archive "$commit" config/crd | tar -x -C "$checkout"; then
    printf 'ERROR: Gateway API %s is not cached and could not be fetched\n' "$commit" >&2
    return 1
  fi
  mv -- "$checkout" "$gateway_api_dir"
}

# Pulls one chart archive to $4 unless it is cached. An OCI pull must report the pinned digest $5.
fetch_chart() {
  local release_label=$1
  local chart_reference=$2
  local chart_version=$3
  local chart_source=$4
  local expected_digest=$5
  local pull_dir pull_log pulled_chart
  [[ -s $chart_source ]] && return 0
  pull_dir="$work_dir/pull-${chart_source##*/}"
  pull_log="$pull_dir.log"
  mkdir -p "$pull_dir"
  printf '==> %s: cache miss; fetching %s %s\n' "$release_label" "$chart_reference" "$chart_version"
  if ! baukit_pull_chart "$chart_reference" "$chart_version" "$pull_dir" "$pull_log"; then
    printf 'ERROR: %s chart %s %s is not cached and could not be fetched\n' \
      "$release_label" "$chart_reference" "$chart_version" >&2
    return 1
  fi
  if [[ -n $expected_digest ]] && ! grep -qx "Digest: $expected_digest" "$pull_log"; then
    printf 'ERROR: %s pulled %s %s, but its digest is not the pinned %s\n' \
      "$release_label" "$chart_reference" "$chart_version" "$expected_digest" >&2
    return 1
  fi
  pulled_chart=$(find "$pull_dir" -maxdepth 1 -type f -name '*.tgz' -print -quit)
  if [[ -z $pulled_chart ]]; then
    printf 'ERROR: Helm reported success but produced no chart for %s\n' "$release_label" >&2
    return 1
  fi
  mv -- "$pulled_chart" "$chart_source"
}

extract_values() {
  local document=$1
  local destination=$2
  awk '
    $0 == "  values:" { in_values = 1; next }
    in_values {
      if ($0 !~ /^    / && $0 !~ /^[[:space:]]*$/) {
        exit
      }
      sub(/^    /, "")
      print
    }
  ' "$document" >"$destination"
  if [[ ! -s $destination ]]; then
    printf '{}\n' >"$destination"
  fi
}

split_documents() {
  local rendered=$1
  local destination=$2
  mkdir -p "$destination"
  awk -v output_dir="$destination" '
    BEGIN { document = 1 }
    /^---[[:space:]]*$/ { document++; next }
    {
      output = sprintf("%s/document-%04d.yaml", output_dir, document)
      print > output
    }
  ' "$rendered"
}

wait_job_slot() {
  local limit=$1
  while (($(jobs -rp | wc -l) >= limit)); do
    wait -n 2>/dev/null || true
  done
}

render_one_base() {
  local base=$1 out_counts=$2 base_name rendered documents local_status=0 charts=0
  local document repository_name repository_namespace repository_url repository_key
  local release_name release_namespace chart_name chart_version source_kind source_name
  local source_namespace values_file chart_source repository_id cache_key repository_alias chart_digest
  base_name=${base##*/}
  rendered="$rendered_dir/base-$base_name.yaml"
  documents="$work_dir/$base_name-documents"
  printf '==> %s: kustomize build\n' "$base_name"
  if ! kustomize build "$base" >"$rendered"; then
    printf '0 0\n' >"$out_counts"
    return 1
  fi

  split_documents "$rendered" "$documents"
  declare -A repositories=()
  declare -A oci_urls=() oci_tags=() oci_digests=()

  for document in "$documents"/*.yaml; do
    [[ -s $document ]] || continue
    if grep -qx 'kind: HelmRepository' "$document"; then
      repository_name=$(strip_yaml_quotes "$(metadata_field "$document" name)")
      repository_namespace=$(strip_yaml_quotes "$(metadata_field "$document" namespace)")
      repository_url=$(strip_yaml_quotes "$(spec_url "$document")")
      if [[ -z $repository_name || -z $repository_url ]]; then
        printf 'ERROR: %s contains an incomplete HelmRepository\n' "$base_name" >&2
        local_status=1
        continue
      fi
      repositories["$repository_namespace/$repository_name"]=$repository_url
    elif grep -qx 'kind: OCIRepository' "$document"; then
      repository_key="$(strip_yaml_quotes "$(metadata_field "$document" namespace)")/$(strip_yaml_quotes "$(metadata_field "$document" name)")"
      oci_urls["$repository_key"]=$(strip_yaml_quotes "$(spec_url "$document")")
      oci_tags["$repository_key"]=$(strip_yaml_quotes "$(spec_ref_field "$document" tag)")
      oci_digests["$repository_key"]=$(strip_yaml_quotes "$(spec_ref_field "$document" digest)")
    fi
  done

  for document in "$documents"/*.yaml; do
    [[ -s $document ]] || continue
    grep -qx 'kind: HelmRelease' "$document" || continue

    release_name=$(strip_yaml_quotes "$(metadata_field "$document" name)")
    release_namespace=$(strip_yaml_quotes "$(metadata_field "$document" namespace)")
    chart_name=$(strip_yaml_quotes "$(chart_field "$document" chart)")
    chart_version=$(strip_yaml_quotes "$(chart_field "$document" version)")
    source_kind=$(strip_yaml_quotes "$(source_ref_field "$document" kind)")
    source_name=$(strip_yaml_quotes "$(source_ref_field "$document" name)")
    source_namespace=$(strip_yaml_quotes "$(source_ref_field "$document" namespace)")
    if [[ -z $source_kind ]]; then
      source_kind=$(strip_yaml_quotes "$(chart_ref_field "$document" kind)")
      source_name=$(strip_yaml_quotes "$(chart_ref_field "$document" name)")
      source_namespace=$(strip_yaml_quotes "$(chart_ref_field "$document" namespace)")
    fi
    source_namespace=${source_namespace:-$release_namespace}
    values_file="$work_dir/$base_name-${document##*/}-values.yaml"
    extract_values "$document" "$values_file"

    if [[ $source_kind == OCIRepository ]]; then
      repository_key="$source_namespace/$source_name"
      repository_url=${oci_urls[$repository_key]:-}
      chart_name=${repository_url##*/}
      chart_version=${oci_tags[$repository_key]:-}
    fi

    if [[ -z $release_name || -z $chart_name || -z $source_kind ]]; then
      printf 'ERROR: %s contains an incomplete HelmRelease chart reference\n' "$base_name" >&2
      local_status=1
      continue
    fi

    chart_source=""
    case $source_kind in
      HelmRepository)
        if [[ -z $chart_version ]]; then
          printf 'ERROR: %s/%s does not pin a chart version\n' "$base_name" "$release_name" >&2
          local_status=1
          continue
        fi
        repository_key="$source_namespace/$source_name"
        repository_url=${repositories[$repository_key]:-}
        if [[ -z $repository_url ]]; then
          printf 'ERROR: %s/%s references missing HelmRepository %s\n' \
            "$base_name" "$release_name" "$repository_key" >&2
          local_status=1
          continue
        fi

        repository_id=$(printf '%s' "$repository_url" | cksum | awk '{print $1}')
        cache_key=$(printf '%s-%s-%s' "$chart_name" "$chart_version" "$repository_id" | tr -c 'A-Za-z0-9._-' '_')
        chart_source="$cache_dir/$cache_key.tgz"
        repository_alias="baukit-$repository_id"
        if [[ ! -s $chart_source ]]; then
          local fetch_rc=0
          (
            flock 9
            if [[ ! -s $chart_source ]]; then
              if ! helm repo add "$repository_alias" "$repository_url" --force-update >/dev/null 2>&1; then
                printf 'ERROR: %s/%s cannot reach HelmRepository %s\n' "$base_name" "$release_name" "$repository_url" >&2
                exit 1
              fi
              fetch_chart "$base_name/$release_name" "$repository_alias/$chart_name" "$chart_version" "$chart_source" ""
            fi
          ) 9>"$work_dir/helm-fetch.lock" || fetch_rc=$?
          if ((fetch_rc != 0)); then
            local_status=1
            continue
          fi
        fi
        ;;
      OCIRepository)
        chart_digest=${oci_digests[$repository_key]:-}
        if [[ -z $repository_url || $repository_url != oci://* || -z $chart_version || $chart_digest != sha256:* ]]; then
          printf 'ERROR: %s/%s needs OCIRepository %s with an oci:// url, ref.tag and ref.digest\n' \
            "$base_name" "$release_name" "$repository_key" >&2
          local_status=1
          continue
        fi
        repository_id=$(printf '%s@%s' "$repository_url" "$chart_digest" | cksum | awk '{print $1}')
        cache_key=$(printf '%s-%s-%s' "$chart_name" "$chart_version" "$repository_id" | tr -c 'A-Za-z0-9._-' '_')
        chart_source="$cache_dir/$cache_key.tgz"
        if [[ ! -s $chart_source ]]; then
          local fetch_rc=0
          (
            flock 9
            [[ -s $chart_source ]] || fetch_chart "$base_name/$release_name" "$repository_url" "$chart_version" "$chart_source" "$chart_digest"
          ) 9>"$work_dir/helm-fetch.lock" || fetch_rc=$?
          if ((fetch_rc != 0)); then
            local_status=1
            continue
          fi
        fi
        ;;
      GitRepository)
        if [[ $chart_name != ./* ]]; then
          printf 'ERROR: %s/%s GitRepository chart must be a repository-relative ./ path\n' \
            "$base_name" "$release_name" >&2
          local_status=1
          continue
        fi
        chart_source="$repo_root/${chart_name#./}"
        if [[ ! -f $chart_source/Chart.yaml ]]; then
          printf 'ERROR: local chart for %s/%s not found at %s\n' \
            "$base_name" "$release_name" "$chart_source" >&2
          local_status=1
          continue
        fi
        ;;
      *)
        printf 'ERROR: %s/%s uses unsupported chart source kind %s\n' \
          "$base_name" "$release_name" "$source_kind" >&2
        local_status=1
        continue
        ;;
    esac

    printf '==> %s/%s: helm lint and template\n' "$base_name" "$release_name"
    if ! helm lint "$chart_source" --values "$values_file" >/dev/null ||
      ! helm template "$release_name" "$chart_source" \
        --namespace "${release_namespace:-default}" \
        --include-crds \
        --api-versions monitoring.coreos.com/v1 \
        --api-versions monitoring.coreos.com/v1/ServiceMonitor \
        --api-versions monitoring.coreos.com/v1/PodMonitor \
        --api-versions monitoring.coreos.com/v1/PrometheusRule \
        --values "$values_file" >"$rendered_dir/chart-$base_name-$release_name.yaml"; then
      local_status=1
      continue
    fi
    if ! PYTHONDONTWRITEBYTECODE=1 python3 "$platform_dir/lint/post_render.py" --release "$document" \
      --rendered "$rendered_dir/chart-$base_name-$release_name.yaml" --kustomize "$(command -v kustomize)"; then
      local_status=1
      continue
    fi
    ((charts += 1))
  done

  printf '1 %d\n' "$charts" >"$out_counts"
  return "$local_status"
}

render_one_overlay() {
  local overlay=$1 out_counts=$2 overlay_name applied_paths applied_file applied_path local_status=0 count=0
  overlay_name="overlays/${overlay##*/}"
  printf '==> %s: kustomize build\n' "$overlay_name"
  if ! kustomize build "$overlay" >"$rendered_dir/overlay-${overlay##*/}.yaml"; then
    printf '0\n' >"$out_counts"
    return 1
  fi
  ((count += 1))
  if ! applied_paths="$(PYTHONDONTWRITEBYTECODE=1 python3 "$platform_dir/lint/flux_applied.py" \
    --source-root "gateway-api=$gateway_api_dir" "$rendered_dir/overlay-${overlay##*/}.yaml" | tr '\0' '\n')"; then
    printf '%d\n' "$count" >"$out_counts"
    return 1
  fi
  if [[ -n $applied_paths ]]; then
    applied_file="$rendered_dir/overlay-${overlay##*/}-applied.yaml"
    : >"$applied_file"
    while IFS= read -r applied_path; do
      printf '==> %s applies %s: kustomize build\n' "$overlay_name" "${applied_path#"$platform_dir"/}"
      { printf -- '---\n'; kustomize build "$applied_path"; } >>"$applied_file" || local_status=1
    done <<<"$applied_paths"
    ((count += 1))
  fi
  printf '%d\n' "$count" >"$out_counts"
  return "$local_status"
}

status=0
rendered_bases=0
rendered_charts=0
rendered_overlays=0
overlays=()
if [[ -d "$platform_dir/overlays" ]]; then
  mapfile -d '' overlays < <(
    find "$platform_dir/overlays" -mindepth 1 -maxdepth 1 -type d \
      -exec test -f '{}/kustomization.yaml' \; -print0 | sort -z
  )
fi

if [[ -n $pre_rendered ]]; then
  rendered_bases=$(find "$rendered_dir" -maxdepth 1 -type f -name 'base-*.yaml' | wc -l)
  rendered_charts=$(find "$rendered_dir" -maxdepth 1 -type f -name 'chart-*.yaml' | wc -l)
  rendered_overlays=$(find "$rendered_dir" -maxdepth 1 -type f -name 'overlay-*.yaml' | wc -l)
else
  ensure_gateway_api || exit 1

  mapfile -d '' bases < <(
    find "$platform_dir" -mindepth 1 -maxdepth 1 -type d ! -name overlays \
      -exec test -f '{}/kustomization.yaml' \; -print0 | sort -z
  )

  if ((${#bases[@]} == 0)); then
    printf 'ERROR: no platform bases found under %s\n' "$platform_dir" >&2
    exit 1
  fi

  render_job_idx=0
  render_kinds=()
  for base in "${bases[@]}"; do
    idx=$render_job_idx
    render_kinds+=("base")
    wait_job_slot "$max_jobs"
    (
      rc=0
      render_one_base "$base" "$work_dir/render-$idx.counts" \
        >"$work_dir/render-$idx.out" 2>"$work_dir/render-$idx.err" || rc=$?
      printf '%d\n' "$rc" >"$work_dir/render-$idx.rc"
    ) &
    bg_pids+=("$!")
    ((render_job_idx += 1))
  done

  for overlay in "${overlays[@]}"; do
    idx=$render_job_idx
    render_kinds+=("overlay")
    wait_job_slot "$max_jobs"
    (
      rc=0
      render_one_overlay "$overlay" "$work_dir/render-$idx.counts" \
        >"$work_dir/render-$idx.out" 2>"$work_dir/render-$idx.err" || rc=$?
      printf '%d\n' "$rc" >"$work_dir/render-$idx.rc"
    ) &
    bg_pids+=("$!")
    ((render_job_idx += 1))
  done

  universes=(
    "tenant universe|$platform_dir/lint/tenant-universe|overlay-tenant-universe.yaml"
    "product gateway universe|$platform_dir/lint/product-gateway-universe|overlay-product-gateway-universe.yaml"
    "tenant database universe|$platform_dir/lint/tenant-database-universe|overlay-tenant-database-universe.yaml"
    "tenant database certificate universe|$platform_dir/lint/tenant-database-certificate-universe|overlay-tenant-database-certificate-universe.yaml"
  )
  for spec in "${universes[@]}"; do
    IFS='|' read -r label src dest <<<"$spec"
    idx=$render_job_idx
    render_kinds+=("overlay")
    wait_job_slot "$max_jobs"
    (
      rc=0
      {
        printf '==> %s: kustomize build\n' "$label"
        if kustomize build "$src" >"$rendered_dir/$dest"; then
          printf '1\n' >"$work_dir/render-$idx.counts"
        else
          printf '0\n' >"$work_dir/render-$idx.counts"
          rc=1
        fi
      } >"$work_dir/render-$idx.out" 2>"$work_dir/render-$idx.err" || rc=$?
      printf '%d\n' "$rc" >"$work_dir/render-$idx.rc"
    ) &
    bg_pids+=("$!")
    ((render_job_idx += 1))
  done

  # shellcheck source=deploy/platform/flux-lockdown.sh
  . "$platform_dir/flux-lockdown.sh"
  idx=$render_job_idx
  render_kinds+=("flux")
  wait_job_slot "$max_jobs"
  (
    rc=0
    if ! flux_lockdown_render "$platform_dir" "$pinned_flux_version" \
      >"$rendered_dir/install-flux-lockdown.yaml" 2>"$work_dir/render-$idx.err"; then
      printf 'ERROR: the Flux lockdown install did not render\n' >&2
      rc=1
    fi
    printf '%d\n' "$rc" >"$work_dir/render-$idx.rc"
  ) >"$work_dir/render-$idx.out" &
  bg_pids+=("$!")
  ((render_job_idx += 1))

  for pid in "${bg_pids[@]}"; do
    wait "$pid" || true
  done
  bg_pids=()

  for ((idx = 0; idx < render_job_idx; idx++)); do
    [[ ! -s $work_dir/render-$idx.out ]] || cat "$work_dir/render-$idx.out"
    [[ ! -s $work_dir/render-$idx.err ]] || cat "$work_dir/render-$idx.err" >&2
    rc=$(cat "$work_dir/render-$idx.rc" 2>/dev/null || echo 1)
    if [[ ${render_kinds[$idx]} == flux && $rc -ne 0 ]]; then
      exit 1
    fi
    ((rc == 0)) || status=1
    if [[ ${render_kinds[$idx]} == base && -s $work_dir/render-$idx.counts ]]; then
      read -r b_cnt c_cnt <"$work_dir/render-$idx.counts"
      ((rendered_bases += ${b_cnt:-0}))
      ((rendered_charts += ${c_cnt:-0}))
    elif [[ ${render_kinds[$idx]} == overlay && -s $work_dir/render-$idx.counts ]]; then
      read -r o_cnt <"$work_dir/render-$idx.counts"
      ((rendered_overlays += ${o_cnt:-0}))
    fi
  done

  if [[ -n $render_output ]]; then
    ensure_kubernetes_definitions || exit 1
    mkdir -p "$render_output"
    cp -- "$rendered_dir"/*.yaml "$render_output"/
    exit "$status"
  fi
fi

flux_manifest="$work_dir/flux-install-$pinned_flux_version.yaml"
flux install --export >"$flux_manifest"
ensure_kubernetes_definitions || exit 1

# The Flux install carries its own CRDs, which the flux_manifest schemas already cover.
mapfile -d '' rendered_files < <(find "$rendered_dir" -type f -name '*.yaml' ! -name 'install-*' -print0 | sort -z)

printf '==> schemas\n'
if ! PYTHONDONTWRITEBYTECODE=1 python3 "$platform_dir/schemas/generate.py" --output "$schema_dir" \
  --kubernetes-definitions "$kubernetes_definitions" \
  "$flux_manifest" "${rendered_files[@]}"; then
  exit 1
fi

check_job_idx=0
run_check_job() {
  local name=$1
  shift
  local idx=$check_job_idx
  wait_job_slot "$max_jobs"
  (
    rc=0
    {
      printf '==> %s\n' "$name"
      "$@"
    } >"$work_dir/check-$idx.out" 2>"$work_dir/check-$idx.err" || rc=$?
    printf '%d\n' "$rc" >"$work_dir/check-$idx.rc"
  ) &
  bg_pids+=("$!")
  ((check_job_idx += 1))
}

run_builtin_check() {
  local name=$1 kind=$2
  shift 2
  local idx=$check_job_idx
  wait_job_slot "$max_jobs"
  (
    rc=0
    (
      printf '==> %s\n' "$name"
      case "$kind" in
        kubeconform)
          run_kubeconform "${rendered_files[@]}" | tee "$work_dir/kubeconform-summary"
          ;;
        flux-deps)
          dep_rc=0
          for overlay in "${overlays[@]}"; do
            overlay_render="$rendered_dir/overlay-${overlay##*/}"
            cluster_files=("$overlay_render.yaml")
            [[ ! -f $overlay_render-applied.yaml ]] || cluster_files+=("$overlay_render-applied.yaml")
            PYTHONDONTWRITEBYTECODE=1 python3 "$platform_dir/lint/check_flux_depends.py" "${cluster_files[@]}" || dep_rc=1
          done
          PYTHONDONTWRITEBYTECODE=1 python3 "$platform_dir/lint/check_flux_depends.py" \
            "$platform_dir/e2e/overlay/reconciliation.yaml" || dep_rc=1
          exit "$dep_rc"
          ;;
        netpol-matrix)
          netpol_suite="$platform_dir/e2e/tests/netpol"
          mat_rc=0
          PYTHONDONTWRITEBYTECODE=1 python3 "$netpol_suite/check_matrix.py" --rendered "$rendered_dir" \
            --kustomize "$(command -v kustomize)" || mat_rc=1
          PYTHONDONTWRITEBYTECODE=1 python3 "$netpol_suite/check_matrix.py" --rendered "$rendered_dir" \
            --kustomize "$(command -v kustomize)" --matrix "$netpol_suite/posthog-matrix.yaml" \
            --extra-path "$platform_dir/posthog" || mat_rc=1
          exit "$mat_rc"
          ;;
        storage-limits)
          stor_rc=0
          PYTHONDONTWRITEBYTECODE=1 python3 "$platform_dir/lint/check_retention_size.py" \
            --kustomize "$(command -v kustomize)" || stor_rc=1
          PYTHONDONTWRITEBYTECODE=1 python3 "$platform_dir/lint/check_upstream_rules.py" \
            --rendered "$rendered_dir" || stor_rc=1
          exit "$stor_rc"
          ;;
        kyverno-policies)
          policies_started=$SECONDS
          pol_rc=0
          sh "$repo_root/scripts/kyverno-policies.sh" all --rendered "$rendered_dir" --scope all \
            --crds "$flux_manifest" --report "$repo_root/.ci-gate/platform-kyverno-policies.txt" \
            --policy-report "$repo_root/.ci-gate/platform-kyverno-policy-report.json" || pol_rc=1
          printf 'In-cluster kyverno policies took %ds.\n' "$((SECONDS - policies_started))"
          exit "$pol_rc"
          ;;
        falco-rules)
          if ! falco_output=$("$platform_dir/falco/validate-rules.sh" 2>&1); then
            printf '%s\n' "$falco_output" >&2
            exit 1
          fi
          sed -n '/: Ok$/p' <<<"$falco_output"
          ;;
        unittests)
          if [[ -n $test_report_dir ]]; then
            mkdir -p "$work_dir/unittest-$idx"
            BAUKIT_GATE_TEST_REPORT_DIR="$work_dir/unittest-$idx" PYTHONDONTWRITEBYTECODE=1 \
              python3 "$repo_root/scripts/unittest_runner.py" \
              --start "$1" --jobs "$2" --tools-dir "$tools_root"
          else
            PYTHONDONTWRITEBYTECODE=1 python3 "$repo_root/scripts/unittest_runner.py" \
              --start "$1" --jobs "$2" --tools-dir "$tools_root"
          fi
          ;;
      esac
    ) >"$work_dir/check-$idx.out" 2>"$work_dir/check-$idx.err" || rc=$?
    printf '%d\n' "$rc" >"$work_dir/check-$idx.rc"
  ) &
  bg_pids+=("$!")
  ((check_job_idx += 1))
}

kustomize_bin=$(command -v kustomize)

run_builtin_check "in-cluster kyverno policies" kyverno-policies
run_builtin_check "unit tests: lint/ci-policies" unittests "$platform_dir/lint/ci-policies" "$max_jobs"
run_builtin_check "unit tests: e2e" unittests "$platform_dir/e2e" "$max_jobs"
run_builtin_check "unit tests: lint" unittests "$platform_dir/lint" "$max_jobs"
run_builtin_check "unit tests: redis-ha" unittests "$platform_dir/redis-ha" 1
run_builtin_check "kubeconform (${#rendered_files[@]} files)" kubeconform
run_builtin_check "falco rules" falco-rules
run_check_job "flux convention policies" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/ci-policies/run_ci_policies.py" --rendered "$rendered_dir" \
  --chart-cache "$cache_dir" --report "$repo_root/.ci-gate/platform-ci-policies.txt"
run_check_job "conventions" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/check_conventions.py" --rendered "$rendered_dir" --chart-cache "$cache_dir"
run_builtin_check "netpol probe matrix" netpol-matrix
run_builtin_check "unit tests: falco" unittests "$platform_dir/falco" 2
run_check_job "exclusive bases" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/check_exclusive_bases.py" "$platform_dir"/overlays/*/ "$platform_dir/e2e/overlay"
run_builtin_check "flux dependencies" flux-deps
run_check_job "monitor CRD ordering" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/check_monitor_order.py" --rendered "$rendered_dir" \
  "$platform_dir/overlays/local/reconciliation.yaml" \
  "$platform_dir/overlays/baremetal/reconciliation.yaml" \
  "$platform_dir/overlays/hetzner/reconciliation.yaml" \
  "$platform_dir/e2e/overlay/reconciliation.yaml"
run_check_job "admission ordering" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/check_admission_order.py" --kustomize "$kustomize_bin" \
  "$platform_dir/overlays/local/reconciliation.yaml" \
  "$platform_dir/overlays/baremetal/reconciliation.yaml" \
  "$platform_dir/overlays/hetzner/reconciliation.yaml" \
  "$platform_dir/e2e/overlay/reconciliation.yaml"
run_check_job "prometheus scrape ports" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/check_scrape_ports.py" --rendered "$rendered_dir"
run_check_job "collector replicas" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/check_collector_replicas.py" --rendered "$rendered_dir"
run_check_job "service graph version" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/check_service_graph.py" --rendered "$rendered_dir"
run_check_job "dropped series" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/check_dropped_series.py" --rendered "$rendered_dir"
run_check_job "tenant write access" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/check_tenant_rbac.py" --rendered "$rendered_dir"
run_check_job "helm test network policies" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/check_helm_test_netpol.py" --rendered "$rendered_dir"
run_check_job "chart sources" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/check_chart_sources.py" --rendered "$rendered_dir"
run_builtin_check "storage limits" storage-limits
run_check_job "alertmanager routing" env PYTHONDONTWRITEBYTECODE=1 python3 \
  "$platform_dir/lint/check_alertmanager_config.py" --rendered "$rendered_dir" --kustomize "$kustomize_bin"
run_builtin_check "unit tests: schemas" unittests "$platform_dir/schemas" 2
run_builtin_check "unit tests: emulator-slots" unittests "$platform_dir/emulator-slots" 1
run_builtin_check "unit tests: netpol-ipset-check" unittests "$platform_dir/netpol-ipset-check" 1
run_builtin_check "unit tests: e2e/tests/netpol" unittests "$platform_dir/e2e/tests/netpol" 2

for pid in "${bg_pids[@]}"; do
  wait "$pid" || true
done
bg_pids=()

for ((idx = 0; idx < check_job_idx; idx++)); do
  [[ ! -s $work_dir/check-$idx.out ]] || cat "$work_dir/check-$idx.out"
  [[ ! -s $work_dir/check-$idx.err ]] || cat "$work_dir/check-$idx.err" >&2
  rc=$(cat "$work_dir/check-$idx.rc" 2>/dev/null || echo 1)
  ((rc == 0)) || status=1
done

if [[ -n $test_report_dir ]]; then
  mkdir -p "$test_report_dir"
  : >"$test_report_dir/unittest-durations.txt"
  for ((idx = 0; idx < check_job_idx; idx++)); do
    [[ ! -s $work_dir/unittest-$idx/unittest-durations.txt ]] || \
      cat "$work_dir/unittest-$idx/unittest-durations.txt" >>"$test_report_dir/unittest-durations.txt"
  done
fi

checked_objects=0
if [[ -f $work_dir/kubeconform-summary ]]; then
  valid=$(sed -n 's/^Summary: .* Valid: \([0-9]*\),.*/\1/p' "$work_dir/kubeconform-summary")
  checked_objects=${valid:-0}
fi

printf 'Platform validation: %d bases, %d charts, %d overlays rendered; %d objects schema-checked.\n' \
  "$rendered_bases" "$rendered_charts" "$rendered_overlays" "$checked_objects"
if [[ -n "$counts_file" ]]; then
  printf 'checked %d renders\nchecked %d objects\n' \
    "$((rendered_bases + rendered_charts + rendered_overlays))" "$checked_objects" >>"$counts_file"
fi
clean_up_and_exit "$status"
