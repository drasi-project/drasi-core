#!/usr/bin/env bash
# Install the pinned cargo-nextest release into Cargo's bin directory.
#
# CI jobs that run through the shared drasi-project/.github Rust unit-test
# workflow cannot add an install step, so their test command calls this script.
# The release archive is verified against the checksum pinned below.

set -euo pipefail

version="0.9.152"

case "$(uname -s)-$(uname -m)" in
    Linux-x86_64)
        target="x86_64-unknown-linux-gnu"
        sha256="d039b43c3e0958441b6ad0a39c8884d018b3d2e8fb9928f209074b1100b5e17a" ;;
    Linux-aarch64 | Linux-arm64)
        target="aarch64-unknown-linux-gnu"
        sha256="ca1f81a5b86533eb45ab97e0064aa88e925e53aab9a698ca6331a7cad1f85f07" ;;
    Darwin-*)
        target="universal-apple-darwin"
        sha256="2fadf57df4243e691f088ee3bff4f4ab9af16da0c95a1db84b5cb1685e098a76" ;;
    *)
        echo "No pinned cargo-nextest archive for $(uname -s)-$(uname -m)" >&2
        exit 1 ;;
esac

bin_dir="${CARGO_HOME:-$HOME/.cargo}/bin"
if command -v cargo-nextest > /dev/null \
    && [[ "$(cargo-nextest nextest --version 2> /dev/null | head -n 1)" == "cargo-nextest $version"* ]]; then
    echo "cargo-nextest $version already installed"
    exit 0
fi

mkdir -p "$bin_dir"
archive="$bin_dir/.cargo-nextest-$version-$target.tar.gz"
trap 'rm -f "$archive"' EXIT
curl --proto '=https' --tlsv1.2 -fsSL --retry 3 -o "$archive" \
    "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-$version/cargo-nextest-$version-$target.tar.gz"

if command -v sha256sum > /dev/null; then
    actual="$(sha256sum "$archive" | cut -d' ' -f1)"
else
    actual="$(shasum -a 256 "$archive" | cut -d' ' -f1)"
fi
if [[ "$actual" != "$sha256" ]]; then
    echo "cargo-nextest archive checksum mismatch: expected $sha256, got $actual" >&2
    exit 1
fi

tar -xzf "$archive" -C "$bin_dir" cargo-nextest
"$bin_dir/cargo-nextest" nextest --version
