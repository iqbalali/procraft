#!/usr/bin/env bash
set -euo pipefail

dir="${1:?usage: check-nightly-assets.sh <directory> <version>}"
version="${2:?usage: check-nightly-assets.sh <directory> <version>}"
for suffix in android-arm64.apk linux-x86_64.deb macos-universal.dmg ipados-unsigned.ipa; do
  file="$dir/procraft-$version-$suffix"
  if [ ! -s "$file" ]; then
    echo "::error::Missing or empty nightly installer: $file" >&2
    exit 1
  fi
done
