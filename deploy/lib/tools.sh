# shellcheck shell=sh
# Sourced by deploy validators. Usage: baukit_use_tools <repo-root> <tool>...
# Puts $BAUKIT_TOOLS_DIR/bin (default <repo-root>/.tools/bin) first on PATH, and the Python packages
# among the tools, such as pyyaml, first on PYTHONPATH. Exits 2 when a tool is missing or not at the
# version pinned in deploy/tools.toml.

# Prints the folder of a pinned Python package. Its name carries the version, the pinned hashes and the
# ABI of python3, so interpreters and pins never share one.
# Usage: baukit_python_lib <manifest> <tools-dir> <package>
baukit_python_lib() {
    python3 - "$@" <<'PY'
import hashlib
import pathlib
import sys
import sysconfig
import tomllib

manifest, tools_dir, name = sys.argv[1:]
tool = tomllib.loads(pathlib.Path(manifest).read_text(encoding="utf-8"))["tools"][name]
digest = hashlib.sha256("\n".join(tool["requirements"]).encode()).hexdigest()[:12]
abi = sysconfig.get_config_var("SOABI")
print(pathlib.Path(tools_dir).absolute() / "lib" / name / f"{tool['version']}-{digest}-{abi}")
PY
}

baukit_use_tools() {
    baukit_tools_root=$1
    shift
    baukit_tools_dir=${BAUKIT_TOOLS_DIR:-$baukit_tools_root/.tools}
    baukit_tools_bin=$baukit_tools_dir/bin
    baukit_tools_found=$(python3 - "$baukit_tools_root" "$baukit_tools_dir" "$@" <<'PY'
import pathlib
import sys
import tomllib

root = pathlib.Path(sys.argv[1])
tools_dir = pathlib.Path(sys.argv[2])
tools = tomllib.loads((root / "deploy/tools.toml").read_text(encoding="utf-8"))["tools"]
for name in sys.argv[3:]:
    if "requirements" in tools.get(name, {}):
        print("package", name)
        continue
    marker = tools_dir / "markers" / name
    binary = tools_dir / "bin" / name
    pinned = tools[name]["version"] if name in tools else None
    installed = marker.read_text(encoding="utf-8").split(" ")[0] if marker.is_file() else None
    if pinned is None or installed != pinned or not binary.is_file():
        print("stale", name)
    else:
        print("binary", name)
PY
    ) || exit 2
    baukit_tools_stale=
    baukit_tools_libs=
    baukit_tools_binaries=0
    while read -r baukit_tools_kind baukit_tools_name; do
        case $baukit_tools_kind in
            binary) baukit_tools_binaries=1 ;;
            stale) baukit_tools_stale="$baukit_tools_stale,$baukit_tools_name" ;;
            package)
                baukit_tools_lib=$(baukit_python_lib \
                    "$baukit_tools_root/deploy/tools.toml" "$baukit_tools_dir" "$baukit_tools_name") || exit 2
                if [ -d "$baukit_tools_lib" ]; then
                    baukit_tools_libs="$baukit_tools_libs$baukit_tools_lib:"
                else
                    baukit_tools_stale="$baukit_tools_stale,$baukit_tools_name"
                fi
                ;;
        esac
    done <<EOF
$baukit_tools_found
EOF
    if [ -n "$baukit_tools_stale" ]; then
        baukit_tools_list=${baukit_tools_stale#,}
        printf 'ERROR: pinned tools missing or outdated in %s: %s\n' "$baukit_tools_dir" "$baukit_tools_list" >&2
        printf 'Run: scripts/install-deploy-tools.sh --only %s\n' "$baukit_tools_list" >&2
        exit 2
    fi
    if [ "$baukit_tools_binaries" -eq 1 ]; then
        PATH=$baukit_tools_bin:$PATH
        export PATH
    fi
    if [ -n "$baukit_tools_libs" ]; then
        PYTHONPATH=${baukit_tools_libs%:}${PYTHONPATH:+:$PYTHONPATH}
        export PYTHONPATH
    fi
}

# Prints the version deploy/tools.toml pins for a tool. Usage: baukit_tool_version <repo-root> <tool>
baukit_tool_version() {
    python3 - "$1" "$2" <<'PY'
import pathlib
import sys
import tomllib

manifest = pathlib.Path(sys.argv[1], "deploy/tools.toml").read_text(encoding="utf-8")
tool = tomllib.loads(manifest)["tools"].get(sys.argv[2])
if tool is None:
    sys.exit(f"ERROR: deploy/tools.toml pins no tool named {sys.argv[2]}")
print(tool["version"])
PY
}
