#!/usr/bin/env bash

# Usage: build-test-plugins.sh [--only NAME[,NAME...]] [library-prefix library-extension]
#
# Builds and stages the libraries that tests load at runtime: every plugin and
# every fixture, or with --only the named ones. A name is a plugin package,
# `plugins` (all of them), `host-sdk-fixtures` or `instance-host-fixture`.

set -euo pipefail

only="plugins,host-sdk-fixtures,instance-host-fixture"
if [[ "${1:-}" == "--only" ]]; then
    only="${2:-}"
    if [[ -z "$only" ]]; then
        echo "--only needs at least one name" >&2
        exit 2
    fi
    shift 2
fi

if [[ $# -eq 0 ]]; then
    case "$(uname -s)" in
        Linux*) prefix="lib"; ext="so" ;;
        Darwin*) prefix="lib"; ext="dylib" ;;
        MINGW* | MSYS* | CYGWIN*) prefix=""; ext="dll" ;;
        *) echo "Unsupported platform: $(uname -s)" >&2; exit 1 ;;
    esac
elif [[ $# -eq 2 ]]; then
    prefix="$1"
    ext="$2"
else
    echo "Usage: $0 [--only NAME[,NAME...]] [library-prefix library-extension]" >&2
    exit 2
fi

metadata="$(cargo metadata --locked --no-deps --format-version 1)"
target_dir="$(printf '%s' "$metadata" | python3 -c 'import json,sys; sys.stdout.write(json.load(sys.stdin)["target_directory"].replace("\\", "/"))')"
plugin_package_names="$(printf '%s' "$metadata" | python3 -c '
import json,sys
packages = json.load(sys.stdin)["packages"]
names = sorted(p["name"] for p in packages
               if "drasi-plugin" in (p.get("metadata") or {}))
if not names:
    sys.exit("No plugins found in workspace metadata")
# Git Bash reads LF-delimited names, including on Windows.
sys.stdout.reconfigure(newline="\n")
print("\n".join(names))
')"
build_dir="$target_dir/debug"
plugin_dir="$build_dir/plugins"
mkdir -p "$plugin_dir/examples"

plugins=()
host_sdk_fixtures=false
instance_host_fixture=false
IFS=, read -r -a names <<< "$only"
for name in "${names[@]}"; do
    case "$name" in
        plugins)
            while IFS= read -r plugin; do
                plugins+=("$plugin")
            done <<< "$plugin_package_names"
            ;;
        host-sdk-fixtures) host_sdk_fixtures=true ;;
        instance-host-fixture) instance_host_fixture=true ;;
        *)
            if ! grep -Fxq -- "$name" <<< "$plugin_package_names"; then
                echo "--only: \`$name\` is not a plugin package or a fixture set" >&2
                exit 2
            fi
            plugins+=("$name")
            ;;
    esac
done

stage() {
    local source="$1" destination="$2"
    if [[ ! -s "$source" ]]; then
        echo "Expected plugin not found or empty: $source" >&2
        exit 1
    fi
    # Replace the library by renaming a new file over it, never by writing
    # into it: macOS kills any process that later loads a signed library
    # whose file changed in place while another process had it loaded
    # ("Code Signature Invalid").
    cp "$source" "$destination.staging"
    mv -f "$destination.staging" "$destination"
    echo "Verified $destination"
}

# Each build uses the profile (Cargo.toml) of the test builds it matches, so
# that the plugin crates, whose outputs Cargo keeps once per profile, are not
# rebuilt between this script and the tests. Each library is built with its
# dynamic-plugin feature in `test-plugins` and staged at once.
# (`${plugins[@]+...}`: Bash 3.2 on macOS treats an empty array as unset.)
for plugin in ${plugins[@]+"${plugins[@]}"}; do
    cargo build --locked --profile test-plugins --lib -p "$plugin" --features "$plugin/dynamic-plugin"
    artifact="${prefix}${plugin//-/_}.${ext}"
    stage "$target_dir/test-plugins/$artifact" "$plugin_dir/$artifact"
done

# The fixtures are examples. The Host SDK's are built without features, as the
# `test-host-base` tests build them; the Instance Host's with the workspace
# selection, as the `dev` workspace tests build it.
if $host_sdk_fixtures; then
    cargo build --locked --profile test-host-base -p drasi-host-sdk --examples
    for fixture in recovery_fixture position_policy_metadata_fixture \
        bootstrap_coordination_metadata_fixture bootstrap_coordination_partial_fixture \
        activation_credentials_fixture custom_query_fixture scheduling_fixture worker_failure_fixture; do
        artifact="${prefix}${fixture}.${ext}"
        stage "$target_dir/test-host-base/examples/$artifact" "$plugin_dir/examples/$artifact"
    done
fi
if $instance_host_fixture; then
    cargo build --locked --workspace --exclude drasi-host-sdk --example instance_host_fixture
    artifact="${prefix}instance_host_fixture.${ext}"
    stage "$build_dir/examples/$artifact" "$plugin_dir/examples/$artifact"
fi
