#!/usr/bin/env bash
# Même délai pour Cargo et les deux écosystèmes suivis par Dependabot.
set -euo pipefail

days=4
age=$(yq -oy -er '.registry.global-min-publish-age' .cargo/config.toml)
policy=$(yq -oy -er '.resolver.incompatible-publish-age // "deny"' .cargo/config.toml)
if [[ $age != "$days days" || $policy != deny ]]; then
    echo "Cargo doit refuser les versions de moins de $days jours (actuellement $age, $policy)." >&2
    exit 1
fi

for ecosystem in cargo github-actions; do
    cooldown=$(ecosystem="$ecosystem" yq -er '
        .updates[] | select(.package-ecosystem == strenv(ecosystem) and .directory == "/")
        | .cooldown.default-days
    ' .github/dependabot.yml)
    if [[ $cooldown != "$days" ]]; then
        echo "Dependabot ($ecosystem) doit attendre $days jours (actuellement $cooldown)." >&2
        exit 1
    fi
done
