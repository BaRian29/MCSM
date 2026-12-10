#!/usr/bin/env bash
# Une mise à jour locale et une proposition Dependabot appliquent le même délai.
set -euo pipefail

days=$(yq -er '.updates[] | select(.package-ecosystem == "cargo" and .directory == "/") | .cooldown.default-days' .github/dependabot.yml)
age=$(yq -oy -er '.registry.global-min-publish-age' .cargo/config.toml)
policy=$(yq -oy -er '.resolver.incompatible-publish-age // "deny"' .cargo/config.toml)
if [[ ! $days =~ ^[1-9][0-9]*$ || $age != "$days days" || $policy != deny ]]; then
    echo "Cargo ($age, $policy) et Dependabot ($days jours) doivent imposer le même délai." >&2
    exit 1
fi
