#!/usr/bin/env bash
# Vérifier la décision réelle du workflow, sans jeton ni appel à GitHub.
set -euo pipefail

workflow=.github/workflows/ci.yml
if ! yq -o=json '.jobs' "$workflow" | jq -e '
    .audit.uses == "./.github/workflows/audit.yml" and
    ([.automerge.needs] | flatten | contains(["check", "msrv", "audit"]))
' >/dev/null; then
    echo "La fusion doit attendre les tests, la version minimale de Rust et l’audit RustSec." >&2
    exit 1
fi

decision=$(yq -e '.jobs.automerge.steps[] | select(.id == "decide") | .run' "$workflow")
check() {
    local actual
    actual=$(DEPS="$2" GITHUB_OUTPUT=/dev/stdout bash -eu -c "$decision" | grep '^safe=')
    if [[ "$actual" != "safe=$1" ]]; then
        echo "Attendu safe=$1, obtenu $actual pour $2" >&2
        exit 1
    fi
}

patch='{"updateType":"version-update:semver-patch","prevVersion":"0.3.7"}'
minor='{"updateType":"version-update:semver-minor","prevVersion":"1.2.3"}'
unstable='{"updateType":"version-update:semver-minor","prevVersion":"0.3.4"}'
check true "[$patch]"
check true "[$patch,$minor]"
check false "[$patch,$unstable]"
check false '[{"updateType":"version-update:semver-major","prevVersion":"1.2.3"}]'
check false '[{"updateType":"version-update:semver-minor","prevVersion":""}]'
check false '[]'

# Simuler gh pour contrôler les arguments sans toucher à une vraie pull request.
gh() { echo "$*"; }
export -f gh
merge=$(yq -e '.jobs.automerge.steps[] | select(.run == "gh pr merge *")' "$workflow")
args=$(PR=42 HEAD_SHA=abc123 bash -eu -c "$(yq '.run' <<< "$merge")")
if [[ "$(yq '.env.HEAD_SHA' <<< "$merge")" != "\${{ github.event.pull_request.head.sha }}" ||
      " $args " != *" --match-head-commit abc123 "* ]]; then
    echo "La fusion doit cibler le commit vérifié par la CI." >&2
    exit 1
fi
