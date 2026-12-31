#!/usr/bin/env bash
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" || "$(uname -m)" != "arm64" ]]; then
  echo "macOS build dependency setup requires an Apple Silicon Mac." >&2
  exit 1
fi

workspace="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
manifest="$workspace/engines/manifest.macos.json"
# FFmpeg invokes clang directly. Brush and COLMAP use pinned releases. Avoid
# updating Homebrew or installing a compiler cache when no formula is needed.
core_commit="$(node -e '
  const { buildTools, runtimeFormulae, homebrewCoreCommit } = require(process.argv[1]).buildEnvironment;
  if (!Array.isArray(buildTools) || !Array.isArray(runtimeFormulae)) throw new Error("Invalid build dependencies");
  if (buildTools.length || runtimeFormulae.length) {
    if (!/^[0-9a-f]{40}$/i.test(homebrewCoreCommit)) throw new Error("Invalid Homebrew/core revision");
    process.stdout.write(homebrewCoreCommit.toLowerCase());
  }
' "$manifest")"
if [[ -z "$core_commit" ]]; then
  echo "No Homebrew formulae required by the macOS engine manifest."
  exit 0
fi
build_tools=()
while IFS= read -r formula; do
  build_tools+=("$formula")
done < <(node -e 'for (const item of require(process.argv[1]).buildEnvironment.buildTools) console.log(item)' "$manifest")
runtime_formulae=()
while IFS= read -r formula; do
  runtime_formulae+=("$formula")
done < <(node -e 'for (const item of require(process.argv[1]).buildEnvironment.runtimeFormulae) console.log(item)' "$manifest")

# Keep the Homebrew executable and Formula DSL in sync before checking out the
# pinned homebrew/core revision. Runner images can ship an older Homebrew with
# newer or locally modified formula files, which makes valid formula DSL fail.
unset HOMEBREW_NO_AUTO_UPDATE HOMEBREW_NO_INSTALL_FROM_API
brew tap --force homebrew/core
core_repository="$(brew --repo homebrew/core)"
brew update-reset "$(brew --repository)" "$core_repository"
brew update --force

export HOMEBREW_NO_AUTO_UPDATE=1
export HOMEBREW_NO_INSTALL_FROM_API=1
git -C "$core_repository" fetch origin "$core_commit" --depth=1
# GitHub's macOS runner image can contain tracked Homebrew formula changes
# (for example Formula/r/rustup.rb). The runner is disposable, so discard
# those image-local changes before pinning homebrew/core for reproducibility.
git -C "$core_repository" checkout --force --detach "$core_commit"
if ((${#build_tools[@]})); then
  brew install "${build_tools[@]}"
fi

# The macOS Alpha targets the same macOS 15 generation as the pinned runner,
# so pinned arm64 bottles are valid build inputs. Runtime dylibs are copied into
# the application and rewritten to @rpath by build-engines-macos.sh; end users
# do not need Homebrew or access to the system PATH.
if ((${#runtime_formulae[@]})); then
  brew install "${runtime_formulae[@]}"
fi
