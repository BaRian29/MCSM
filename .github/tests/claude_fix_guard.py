#!/usr/bin/env python3
"""Garde-fous de fusion des corrections de Claude : cas sûrs et cas refusés."""

import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "scripts"))
import claude_fix_guard as guard  # noqa: E402

REG = guard.CRATES_IO


def lock(*packages):
    out = "version = 4\n"
    for name, version, *source in packages:
        out += f'\n[[package]]\nname = "{name}"\nversion = "{version}"\n'
        src = source[0] if source else REG
        if src:
            out += f'source = "{src}"\n'
    return out


def check(label, problems, expect_safe):
    if (not problems) != expect_safe:
        sys.exit(f"{label} : attendu {'sûr' if expect_safe else 'refusé'}, obtenu {problems}")


# Le vrai Cargo.lock du dépôt se lit sans tomllib (Python 3.10 de la CI) et donne les mêmes
# paquets que le lecteur TOML de référence quand il est disponible.
real = (pathlib.Path(__file__).resolve().parents[2] / "Cargo.lock").read_text()
packages = guard.lock_packages(real)
if packages.get("mcsm-core", [(None, "?")])[0][1] is not None or "serde" not in packages:
    sys.exit(f"Cargo.lock mal lu : {len(packages)} crates")
try:
    import tomllib
except ImportError:
    tomllib = None
if tomllib:
    expected = {}
    for pkg in tomllib.loads(real)["package"]:
        expected.setdefault(pkg["name"], []).append((pkg["version"], pkg.get("source")))
    if packages != {name: sorted(v) for name, v in expected.items()}:
        sys.exit("Cargo.lock : lecture différente de tomllib")

base = lock(("mcsm", "1.0.3", None), ("serde", "1.0.200"), ("egui", "0.38.1"), ("old", "2.0.0"))
check("corrective", guard.lock_problems(base, lock(("mcsm", "1.0.3", None), ("serde", "1.0.201"),
      ("egui", "0.38.2"), ("old", "2.0.0"))), True)
check("mineure ≥ 1.0 + nouvelle crate + crate retirée", guard.lock_problems(base, lock(
      ("mcsm", "1.0.3", None), ("serde", "1.1.0"), ("egui", "0.38.1"), ("new", "0.1.0"))), True)
check("mineure 0.x", guard.lock_problems(base, lock(("mcsm", "1.0.3", None),
      ("serde", "1.0.200"), ("egui", "0.39.0"), ("old", "2.0.0"))), False)
check("majeure", guard.lock_problems(base, lock(("mcsm", "1.0.3", None),
      ("serde", "2.0.0"), ("egui", "0.38.1"), ("old", "2.0.0"))), False)
check("préversion", guard.lock_problems(base, lock(("mcsm", "1.0.3", None),
      ("serde", "1.0.201-rc.1"), ("egui", "0.38.1"), ("old", "2.0.0"))), False)
check("source git", guard.lock_problems(base, lock(("mcsm", "1.0.3", None),
      ("serde", "1.0.201", "git+https://example.com/serde#abc"), ("egui", "0.38.1"),
      ("old", "2.0.0"))), False)
check("deux versions changent", guard.lock_problems(
      lock(("rand", "0.8.5"), ("rand", "0.9.1")), lock(("rand", "0.8.6"), ("rand", "0.9.2"))), False)

check("code Rust", guard.file_problems(["crates/mcsm-core/src/http.rs",
      "crates/mcsm/tests/ui.rs"]), True)
for path in ["Cargo.lock", "Cargo.toml", "crates/mcsm/Cargo.toml", "crates/mcsm/build.rs",
             ".github/workflows/ci.yml", ".github/scripts/claude_fix_guard.py",
             "crates/mcsm-android/build-apk.sh", ".cargo/config.toml", "AGENTS.md"]:
    check(path, guard.file_problems(["crates/mcsm/src/main.rs", path]), False)
check("aucun fichier", guard.file_problems([]), False)


def commit(sha, login, verified=True):
    return {"sha": sha, "author": {"login": login},
            "commit": {"verification": {"verified": verified}}}


dep, fix = commit("a1", "dependabot[bot]"), commit("b2", "claude[bot]")
check("Dependabot puis Claude", guard.commit_problems([dep, fix], "b2"), True)
check("deux commits Dependabot puis Claude",
      guard.commit_problems([dep, commit("a2", "dependabot[bot]"), fix], "b2"), True)
check("Claude seul", guard.commit_problems([fix], "b2"), False)
check("tête différente", guard.commit_problems([dep, fix], "c3"), False)
check("commit d'un humain", guard.commit_problems([dep, commit("b2", "BaRian29")], "b2"), False)
check("deux commits de Claude", guard.commit_problems([dep, commit("b1", "claude[bot]"), fix], "b2"), False)
check("signature absente", guard.commit_problems([dep, commit("b2", "claude[bot]", False)], "b2"), False)
check("Dependabot non signé", guard.commit_problems([commit("a1", "dependabot[bot]", False), fix], "b2"), False)
check("auteur inconnu", guard.commit_problems([{"sha": "a1", "author": None, "commit": {}}, fix], "b2"), False)

print("garde-fous de fusion de Claude : OK")
