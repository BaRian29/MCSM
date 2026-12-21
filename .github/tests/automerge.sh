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

# Fusion automatique : uniquement les commits poussés par Dependabot lui-même, jamais ceux de Claude.
if [[ "$(yq '.jobs.automerge.if' "$workflow")" != *"github.actor == 'dependabot[bot]'"* ]]; then
    echo "Une correction de Claude ne doit pas être fusionnée sans relecture." >&2
    exit 1
fi

# Claude : seulement après un échec, sur une branche Dependabot du dépôt, poussée par Dependabot.
claude_if=$(yq '.jobs.claude.if' "$workflow")
for cond in "failure()" \
            "github.event.pull_request.user.login == 'dependabot[bot]'" \
            "github.actor == 'dependabot[bot]'" \
            "github.event.pull_request.head.repo.full_name == github.repository"; do
    if [[ "$claude_if" != *"$cond"* ]]; then
        echo "Le job claude doit exiger : $cond" >&2
        exit 1
    fi
done
if ! yq -o=json '.jobs.claude' "$workflow" | jq -e '
    ([.needs] | flatten | contains(["check", "msrv", "audit"])) and
    ([.steps[] | select(.uses // "" | startswith("anthropics/claude-code-action@"))] | length == 1) and
    ([.steps[] | select(.uses // "" | startswith("anthropics/claude-code-action@")) | .with] | .[0] |
        .allowed_bots == "dependabot[bot]" and
        (has("github_token") | not) and
        ((.claude_args // "") | test("bypassPermissions|dangerously|permission-mode|allowedTools") | not))
' >/dev/null; then
    echo "Claude : après les contrôles, Dependabot seul, sans droit d’exécuter le code de la pull request." >&2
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

# Les dépendances indirectes (Cargo.lock) suivent les mêmes règles, avec le script de la base, et
# la fusion relance les workflows de master, que GITHUB_TOKEN ne déclenche pas.
if ! yq -o=json '.jobs' "$workflow" | jq -e '
    .automerge as $a |
    ($a.steps[] | select(.id == "lock") | .run |
        contains("git show \"$BASE_SHA:.github/scripts/claude_fix_guard.py\"") and contains("--lock-only")) and
    ([$a.steps[] | select(.run // "" | test("gh (pr merge|workflow run)")) | .if] |
        length == 2 and all(. == "steps.decide.outputs.safe == '"'"'true'"'"' && steps.lock.outputs.safe == '"'"'true'"'"'")) and
    ([.automerge, .["claude-merge"]] | all(.permissions.actions == "write" and
        ([.steps[] | select(.run // "" | contains("gh workflow run"))] | length == 1)))
' >/dev/null; then
    echo "Fusion : Cargo.lock contrôlé, puis workflows de master relancés." >&2
    exit 1
fi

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

# Correction de Claude : relue seulement quand la CI repasse sur son propre commit.
review_if=$(yq '.jobs["claude-review"].if' "$workflow")
for cond in "github.actor == 'claude[bot]'" \
            "github.event.pull_request.user.login == 'dependabot[bot]'" \
            "github.event.pull_request.head.repo.full_name == github.repository"; do
    if [[ "$review_if" != *"$cond"* ]]; then
        echo "Le job claude-review doit exiger : $cond" >&2
        exit 1
    fi
done
if ! yq -o=json '.jobs' "$workflow" | jq -e '
    .["claude-review"] as $r |
    ([$r.needs] | flatten | contains(["check", "msrv", "audit"])) and
    ($r.permissions == {"contents": "read", "pull-requests": "read"}) and
    ($r.steps[] | select(.id == "guard") |
        (.run | contains("git show \"$BASE_SHA:.github/scripts/claude_fix_guard.py\"")) and
        (.run | contains("python3 -I \"$RUNNER_TEMP/guard.py\"")) and
        .env.BASE_SHA == "${{ github.event.pull_request.base.sha }}") and
    ($r.steps[] | select(.id == "review") |
        .if == "steps.guard.outputs.safe == '"'"'true'"'"'" and
        (.with.claude_args | test("--allowedTools Read,Grep,Glob\n")) and
        (.with.claude_args | test("--disallowedTools Bash,Edit,Write,")) and
        (.with.claude_args | test("bypassPermissions|dangerously|permission-mode") | not)) and
    (.["claude-merge"].needs == ["claude-review"]) and
    ([.["claude-merge"].steps[] | select(.run // "" | startswith("gh pr merge"))] | length == 1) and
    (.["claude-merge"].steps[] | select(.run // "" | startswith("gh pr merge")) |
        (.if | contains("needs.claude-review.outputs.guard == '"'"'true'"'"'")) and
        (.if | contains("fromJSON(needs.claude-review.outputs.verdict || '"'"'{}'"'"').safe == true")) and
        (.run | contains("--match-head-commit \"$HEAD_SHA\"")))
' >/dev/null; then
    echo "Correction de Claude : garde-fous de la base, relecture sans écriture, fusion du commit vérifié." >&2
    exit 1
fi
