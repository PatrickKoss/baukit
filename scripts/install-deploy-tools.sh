#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: scripts/install-deploy-tools.sh [--only name,...]

Installs the validator tools pinned in deploy/tools.toml into .tools/bin, and the Python packages into
.tools/lib, and verifies each sha256.
A tool whose installed version and checksum already match is skipped.

Environment:
  BAUKIT_TOOLS_MANIFEST  manifest path (default: deploy/tools.toml)
  BAUKIT_TOOLS_DIR       install root (default: .tools)
  BAUKIT_TOOLS_PLATFORM  platform id such as linux-amd64 (default: detected)
EOF
}

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
manifest=${BAUKIT_TOOLS_MANIFEST:-$repo_root/deploy/tools.toml}
tools_dir=${BAUKIT_TOOLS_DIR:-$repo_root/.tools}
only=""

# shellcheck source=deploy/lib/tools.sh
. "$repo_root/deploy/lib/tools.sh"

while (($# > 0)); do
  case "$1" in
    --only)
      [[ $# -ge 2 ]] || { usage >&2; exit 2; }
      only=$2
      shift 2
      ;;
    --only=*)
      only=${1#--only=}
      shift
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      printf 'ERROR: unknown argument: %s\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

detect_platform() {
  local os arch
  case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    *) os=$(uname -s) ;;
  esac
  case "$(uname -m)" in
    x86_64 | amd64) arch=amd64 ;;
    aarch64 | arm64) arch=arm64 ;;
    *) arch=$(uname -m) ;;
  esac
  printf '%s-%s\n' "$os" "$arch"
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

platform=${BAUKIT_TOOLS_PLATFORM:-$(detect_platform)}
work_dir=$(mktemp -d)
staging_dir=""
clean_up() {
  trap '' HUP INT TERM
  rm -rf -- "$work_dir" ${staging_dir:+"$staging_dir"}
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

plan=$(python3 - "$manifest" "$platform" "$only" "$work_dir" <<'PY'
import pathlib
import sys
import tomllib

manifest_path, platform, only, work_dir = sys.argv[1:5]
manifest = tomllib.loads(pathlib.Path(manifest_path).read_text(encoding="utf-8"))
tools = manifest.get("tools", {})
if platform not in manifest.get("platforms", []):
    sys.exit(f"ERROR: unsupported platform {platform}; {manifest_path} supports {', '.join(manifest.get('platforms', []))}")
selected = [name.strip() for name in only.split(",") if name.strip()] if only else list(tools)
unknown = [name for name in selected if name not in tools]
if unknown:
    sys.exit(f"ERROR: unknown tool(s): {', '.join(unknown)}; known: {', '.join(tools)}")

os_part, arch_part = platform.split("-", 1)
for name in selected:
    tool = tools[name]
    version = tool["version"]
    if "requirements" in tool:
        text = "\n".join(tool["requirements"]) + "\n"
        pathlib.Path(work_dir, f"{name}.requirements").write_text(text, encoding="utf-8")
        print("\t".join([name, version, "pip", "-", "-"]))
        continue
    digest = tool.get("sha256", {}).get(platform)
    if not digest:
        sys.exit(f"ERROR: {name} has no sha256 for platform {platform}")
    fields = {
        "version": version,
        "os": tool.get("os_names", {}).get(os_part, os_part),
        "arch": tool.get("arch_names", {}).get(arch_part, arch_part),
        "platform": tool.get("platform_names", {}).get(platform, platform),
    }
    url = tool["url"].format(**fields)
    member = tool["member"].format(**fields) if "member" in tool else "-"
    print("\t".join([name, version, url, digest, member]))
PY
)

bin_dir=$tools_dir/bin
marker_dir=$tools_dir/markers
mkdir -p "$bin_dir" "$marker_dir"

install_package() {
  local name=$1 version=$2 lib_dir=$3 pip=(python3 -m pip)
  if ! python3 -c 'import pip' 2>/dev/null; then
    if ! python3 -m venv "$work_dir/venv"; then
      printf 'ERROR: cannot install %s %s: %s has no pip and cannot create a venv with one\n' \
        "$name" "$version" "$(command -v python3)" >&2
      exit 1
    fi
    pip=("$work_dir/venv/bin/python3" -m pip)
  fi
  mkdir -p "${lib_dir%/*}"
  staging_dir=$(mktemp -d "${lib_dir%/*}/.staging.XXXXXX")
  if ! "${pip[@]}" install --quiet --disable-pip-version-check --no-deps --require-hashes \
    --only-binary :all: --target "$staging_dir/lib" --requirement "$work_dir/$name.requirements"; then
    printf 'ERROR: cannot install the Python package %s %s from PyPI into %s\n' "$name" "$version" "$lib_dir" >&2
    exit 1
  fi
  python3 - "$staging_dir/lib" "$lib_dir" <<'PY'
import os
import sys

source, target = sys.argv[1:]
try:
    os.rename(source, target)
except OSError:
    if not os.path.isdir(target):
        raise
PY
  rm -rf -- "$staging_dir"
  staging_dir=""
}

# Replaces the tool in one move, so a step that runs it at that moment never reads half a file.
install_tool() {
  staging_dir=$(mktemp -d "$tools_dir/.staging.XXXXXX")
  install -m 0755 "$1" "$staging_dir/tool"
  mv -f -- "$staging_dir/tool" "$bin_dir/$2"
  rm -rf -- "$staging_dir"
  staging_dir=""
}

install_download() {
  local name=$1 url=$2 expected=$3 member=$4
  local download=$work_dir/$name.download actual
  if ! curl --fail --silent --show-error --location --retry 3 --retry-all-errors --output "$download" "$url"; then
    printf 'ERROR: cannot download %s from %s\n' "$name" "$url" >&2
    exit 1
  fi
  actual=$(sha256_of "$download")
  if [[ "$actual" != "$expected" ]]; then
    printf 'ERROR: checksum mismatch for %s from %s\n  expected %s\n  actual   %s\n' \
      "$name" "$url" "$expected" "$actual" >&2
    exit 1
  fi
  if [[ "$member" == "-" ]]; then
    install_tool "$download" "$name"
    return
  fi
  mkdir -p "$work_dir/$name.extract"
  tar -xzf "$download" -C "$work_dir/$name.extract" "$member"
  install_tool "$work_dir/$name.extract/$member" "$name"
}

while IFS=$'\t' read -r name version source digest member; do
  if [[ "$source" == "pip" ]]; then
    lib_dir=$(baukit_python_lib "$manifest" "$tools_dir" "$name")
    if [[ -d "$lib_dir" ]]; then
      printf 'ok %s %s (already installed)\n' "$name" "$version"
      continue
    fi
    install_package "$name" "$version" "$lib_dir"
    printf 'installed %s %s\n' "$name" "$version"
    continue
  fi
  marker="$version $digest"
  if [[ -x "$bin_dir/$name" && -f "$marker_dir/$name" && "$(cat "$marker_dir/$name")" == "$marker" ]]; then
    printf 'ok %s %s (already installed)\n' "$name" "$version"
    continue
  fi
  rm -f -- "$marker_dir/$name"
  install_download "$name" "$source" "$digest" "$member"
  printf '%s\n' "$marker" >"$marker_dir/$name"
  printf 'installed %s %s\n' "$name" "$version"
done <<<"$plan"
