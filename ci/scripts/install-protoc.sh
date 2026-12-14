#!/usr/bin/env bash
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.
#
# Install the pinned, checksum-verified protoc and its standard includes in a
# plugin build container (the cross Dockerfiles and the manylinux build), so
# release builds don't use the distribution's older compiler. The version and
# Linux checksums are those of ci/install_protoc.py, which installs the same
# compiler on CI runners; ci/test_install_protoc.py checks that they agree.

set -euo pipefail

version="36.2"
prefix="${1:-/opt/protoc}"

# protoc runs on the build host, not the Rust compilation target.
case "$(uname -m)" in
  x86_64)
    arch="x86_64"
    sha256="121f6c7afe1d4d0e3ea6aab9432038599250134cbf4474cb1167d2c7decd4278"
    ;;
  aarch64 | arm64)
    arch="aarch_64"
    sha256="8b8f18bd2b30346efbc698dd5a73dd7c805f3ef8380f6dfc95c768f3f1852f6a"
    ;;
  *)
    echo "unsupported protoc host architecture: $(uname -m)" >&2
    exit 1
    ;;
esac

workdir="$(mktemp -d)"
trap 'rm -rf "${workdir}"' EXIT

curl --proto '=https' --tlsv1.2 --fail --location --silent --show-error \
  "https://github.com/protocolbuffers/protobuf/releases/download/v${version}/protoc-${version}-linux-${arch}.zip" \
  --output "${workdir}/protoc.zip"
echo "${sha256}  ${workdir}/protoc.zip" | sha256sum --check -
unzip -q -o "${workdir}/protoc.zip" -d "${prefix}"
installed="$("${prefix}/bin/protoc" --version)"
echo "${installed}"
if [ "${installed}" != "libprotoc ${version}" ]; then
  echo "unexpected protoc version: ${installed}" >&2
  exit 1
fi
