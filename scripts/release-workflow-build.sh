#!/usr/bin/env bash
set -euo pipefail

manifest=target/release-workflow/dist-manifest.json
action=${1:?expected build, print-local, print-global, or copy}
shift

case "$action" in
  build)
    mkdir -p "$(dirname "$manifest")"
    windows=false
    for arg in "$@"; do
      if [[ "$arg" == --target=x86_64-pc-windows-msvc ]]; then
        windows=true
      fi
    done
    if "$windows" && [[ "${RUSTFLAGS:-}" != -Clink-arg=/Brepro || -n "${CARGO_ENCODED_RUSTFLAGS+x}" ]]; then
      echo "expected deterministic MSVC linker flags" >&2
      exit 1
    fi
    dist build "$@" > "$manifest"
    if "$windows"; then
      python scripts/windows_dist.py "$manifest"
    fi
    ;;
  print-local)
    test "$#" -eq 0
    dist print-upload-files-from-manifest --manifest "$manifest"
    ;;
  print-global)
    test "$#" -eq 0
    jq --raw-output '.upload_files[]' "$manifest"
    ;;
  copy)
    test "$#" -eq 0
    cp "$manifest" "${BUILD_MANIFEST_NAME:?BUILD_MANIFEST_NAME is required}"
    ;;
  *)
    echo "unknown release build action: $action" >&2
    exit 2
    ;;
esac
