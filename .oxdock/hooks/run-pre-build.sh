#!/usr/bin/env bash
# Run the pre-build hook: the workspace copy when the
# caller carries one, else this repo's copy beside this
# script (same fallback the prebuilt-containers action
# and release-smoke workflow share; one implementation).
#
# Env in: WORKSPACE_PATH (default: $PWD) for the
# workspace-copy lookup; OXDOCK_PRE_BUILD_ARTIFACT_DIR
# passes through to the hook unchanged.

set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
hook="${WORKSPACE_PATH:-$PWD}/.oxdock/hooks/pre-build.oxfile"
if [ ! -f "$hook" ]; then
  hook="$here/pre-build.oxfile"
fi
exec oxdock "$hook"
