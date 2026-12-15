#!/bin/zsh -f
# Runs without network access or any installed development tools.
set -eu
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
umask 077
cd -- "${0:A:h}"

fail() {
  print -u2 -- "$1"
  exit 2
}

[[ "$(uname -m)" == arm64 && "$(sw_vers -productVersion | cut -d. -f1)" -ge 15 ]] ||
  fail "Requires Apple Silicon and macOS 15 or newer."
[[ -f SHA256SUMS && -x metal_check ]] || fail "Extract the complete ZIP before running."
print -- "OOOSplat • Metal    |    Verifying offline kit…"
shasum -a 256 --quiet -c SHA256SUMS || fail "Kit verification failed."

graph="bundle/models/moge2-vitb-normal/model.onnx"
if [[ ! -e "$graph" ]]; then
  [[ -f REUSE_MODEL && ! -L "$graph" && ! -L "bundle/models" && ! -L "${graph:h}" ]] ||
    fail "Missing model. Use the full offline ZIP."
  source_graph=""
  for app in /Applications/OOOSplat.app "$HOME/Applications/OOOSplat.app"; do
    source_file="$app/Contents/Resources/engines/inference/$graph"
    if [[ -f "$source_file" && ! -L "$source_file" && "$(shasum -a 256 "$source_file" | cut -d' ' -f1)" == "@MODEL_SHA@" ]]; then
      source_graph="$source_file"
      break
    fi
  done
  [[ -n "$source_graph" ]] || fail "No matching OOOSplat model found. Use the full offline ZIP."
  mkdir -p "${graph:h}"
  cp -n "$source_graph" "$graph"
fi
[[ -f "$graph" && ! -L "$graph" && "$(shasum -a 256 "$graph" | cut -d' ' -f1)" == "@MODEL_SHA@" ]] ||
  fail "Model checksum mismatch."

result_dir="$(mktemp -d "$PWD/Run-XXXXXXXX")"
print -- "Running CPU / Metal checks…"
rc=0
./metal_check "$result_dir/RESULT.json" || rc=$?
if [[ -s "$result_dir/RESULT.json" ]]; then
  print -- "Report: $result_dir/RESULT.json"
  if [[ "${OOOSPLAT_METAL_CHECK_NO_FINDER:-0}" != 1 ]]; then
    open -R "$result_dir/RESULT.json" || true
  fi
else
  fail "No report written (exit $rc)."
fi
exit "$rc"
