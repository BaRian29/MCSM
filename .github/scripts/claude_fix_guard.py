#!/usr/bin/env python3
"""Garde-fous avant la fusion automatique d'une correction de Claude sur une PR Dependabot.

Tout est déduit de git et de l'API GitHub, jamais d'un texte écrit par Claude ou par des tiers :

- historique : des commits Dependabot vérifiés, puis exactement un commit de claude[bot]
  vérifié, en tête de la pull request ;
- fichiers : ce commit ne modifie que du code Rust des crates (ni manifeste, ni Cargo.lock,
  ni script de compilation, ni .github/) ;
- dépendances : entre la base et la pull request, chaque crate de Cargo.lock change seulement
  de version corrective, ou mineure à partir de 1.0, et reste sur crates.io.

Usage dans la CI : BASE, HEAD et COMMITS (JSON de l'API « list commits » de la PR) dans
l'environnement (avec `--lock-only`, pour une mise à jour Dependabot sans correction : BASE et HEAD,
seul Cargo.lock est contrôlé) ; écrit safe=true|false dans $GITHUB_OUTPUT et les raisons sur stderr.
"""

import json
import os
import re
import subprocess
import sys

CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
SEMVER = re.compile(r"^(\d+)\.(\d+)\.(\d+)$")
FIELD = re.compile(r'^(name|version|source) = "([^"\\]*)"$')


def lock_packages(text):
    """name -> liste triée de (version, source) d'un Cargo.lock.

    Lecture directe du format généré par Cargo (sans tomllib, absent avant Python 3.11) :
    une table [[package]] par crate, avec name, version et source sur des lignes à elles.
    """
    packages, current = {}, None

    def flush():
        if current is not None:
            if "name" not in current or "version" not in current:
                raise ValueError(f"paquet incomplet dans Cargo.lock : {current}")
            packages.setdefault(current["name"], []).append(
                (current["version"], current.get("source")))

    for line in text.splitlines():
        line = line.strip()
        if line.startswith("["):
            flush()
            current = {} if line == "[[package]]" else None
        elif current is not None and (field := FIELD.match(line)):
            current[field[1]] = field[2]
    flush()
    return {name: sorted(v) for name, v in packages.items()}


def compatible(old, new):
    """Corrective, ou mineure d'une version ≥ 1.0 (pour une 0.x, 0.3 → 0.4 casse l'API)."""
    a, b = SEMVER.match(old), SEMVER.match(new)
    if not a or not b:  # préversion ou numéro inhabituel : relecture
        return False
    if a[1] != b[1]:
        return False
    return a[1] != "0" or a[2] == b[2]


def lock_problems(old_text, new_text):
    old, new = lock_packages(old_text), lock_packages(new_text)
    problems = []
    for name, versions in new.items():
        before = old.get(name, [])
        added = [v for v in versions if v not in before]
        removed = [v for v in before if v not in versions]
        for version, source in added:
            if source is not None and source != CRATES_IO:
                problems.append(f"{name} {version} ne vient pas de crates.io ({source})")
        if not added:
            continue
        if not removed:  # nouvelle crate (ou nouvelle version en double) : comme Dependabot
            continue
        if len(added) != 1 or len(removed) != 1:
            problems.append(f"{name} : plusieurs versions changent à la fois")
        elif not compatible(removed[0][0], added[0][0]):
            problems.append(f"{name} {removed[0][0]} → {added[0][0]} n'est pas une mise à jour sûre")
    return problems


def file_problems(paths):
    problems = []
    for path in paths:
        if not re.fullmatch(r"crates/[^/]+/(src|tests|benches|examples)/.+\.rs", path):
            problems.append(f"fichier hors du code Rust des crates : {path}")
    if not paths:
        problems.append("le commit de Claude ne modifie aucun fichier")
    return problems


def commit_problems(commits, head):
    if len(commits) < 2:
        return ["il faut au moins un commit Dependabot suivi d'un commit de Claude"]
    problems = []
    *deps, last = commits
    if last.get("sha") != head:
        problems.append("le dernier commit de la pull request n'est pas celui vérifié par la CI")
    for commit, login in [(c, "dependabot[bot]") for c in deps] + [(last, "claude[bot]")]:
        sha = commit.get("sha", "?")[:12]
        author = (commit.get("author") or {}).get("login")
        if author != login:
            problems.append(f"commit {sha} de {author}, attendu {login}")
        if not commit.get("commit", {}).get("verification", {}).get("verified"):
            problems.append(f"commit {sha} sans signature vérifiée")
    return problems


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def main():
    base, head = os.environ["BASE"], os.environ["HEAD"]
    problems = []
    if "--lock-only" not in sys.argv[1:]:
        problems += commit_problems(json.loads(os.environ["COMMITS"]), head)
        problems += file_problems(
            git("diff", "--name-only", "--no-renames", f"{head}^", head).split())
    problems += lock_problems(git("show", f"{base}:Cargo.lock"), git("show", f"{head}:Cargo.lock"))
    for problem in problems:
        print(f"::warning::{problem}", file=sys.stderr)
    safe = "false" if problems else "true"
    with open(os.environ.get("GITHUB_OUTPUT", "/dev/stdout"), "a") as out:
        out.write(f"safe={safe}\n")
    print(f"fusion automatique : {safe}", file=sys.stderr)


if __name__ == "__main__":
    main()
