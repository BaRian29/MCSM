use super::*;

/// Petit mod réel du registre, signé par son auteur (clé publiée dans l'index).
const HMOD: &[u8] = include_bytes!("flesh_to_leather-1.0.0.hmod");
const META: &str = include_str!("flesh_to_leather.json");

fn meta() -> serde_json::Value {
    serde_json::from_str(META).unwrap()
}

#[test]
fn a_registry_signature_is_verified_and_any_change_is_refused() {
    let m = meta();
    let key = m["key"].as_str().unwrap();
    let signature = m["signature"].as_str().unwrap();
    verify_minisign(key, signature, HMOD).unwrap();
    let mut changed = HMOD.to_vec();
    let last = changed.len() - 1;
    changed[last] ^= 1;
    assert!(verify_minisign(key, signature, &changed).is_err());
    // Commentaire de confiance modifié : la signature globale ne tient plus.
    let forged = signature.replace("flesh_to_leather 1.0.0", "flesh_to_leather 9.9.9");
    assert!(verify_minisign(key, &forged, HMOD).is_err());
    // Une autre clé (identifiant différent) est refusée.
    let other = "RWRttajEKBlqCX05SU8n2DNz3cTwvv8GswjqdY7J/lXCzdSRwI/6GG4d";
    assert!(verify_minisign(other, signature, HMOD).is_err());
}

#[test]
fn the_package_manifest_names_the_project() {
    let manifest = manifest(HMOD).unwrap();
    assert_eq!(manifest.id, "flesh_to_leather");
    assert_eq!(manifest.version, "1.0.0");
    assert_eq!(manifest.side.as_deref(), Some("both"));
    assert!(super::manifest(b"not a zip").is_err());
}

#[test]
fn enabled_list_keeps_other_lines_and_rejects_odd_ids() {
    let text = "# réglages\nmod.zoom:false\nmod.other:true\n";
    let out = with_enabled(text, &["zoom".into(), "new_mod".into(), "../x".into()]);
    assert_eq!(
        out,
        "# réglages\nmod.zoom:true\nmod.other:true\nmod.new_mod:true\n"
    );
    assert_eq!(with_enabled("", &[]), "");
    assert_eq!(
        file_name("flesh_to_leather", "1.0.0"),
        "flesh_to_leather-1.0.0.hmod"
    );
    assert_eq!(file_name("x", "../../a b"), "x-....ab.hmod");
}

fn index() -> Index {
    serde_json::from_value(serde_json::json!({
        "projects": [
            {"id": "flesh_to_leather", "kind": "mod", "name": "Flesh to Leather", "summary": "Smelt rotten flesh",
             "downloads": 5, "versions": [{"version": "1.0.0", "side": "both", "game": "26.3",
               "file": {"name": "a.hmod", "url": "https://github.com/horizon-rust/horizon-mods/releases/download/x/a.hmod", "size": 812, "sha256": "aa"}}]},
            {"id": "minimap", "kind": "mod", "name": "Minimap", "downloads": 50, "versions": [{"version": "1", "side": "client", "game": "26.3",
               "file": {"name": "m.hmod", "url": "https://github.com/horizon-rust/horizon-mods/releases/download/x/m.hmod", "size": 1, "sha256": "bb"}}]},
            {"id": "gamma", "kind": "native-mod", "name": "Gamma", "versions": [{"version": "1", "game": "26.3",
               "file": {"name": "g.hmod", "url": "https://github.com/horizon-rust/horizon-mods/releases/download/x/g.hmod", "size": 1, "sha256": "cc"}}]},
            {"id": "gone", "kind": "mod", "name": "Gone flesh", "versions": [{"version": "1", "side": "both", "game": "26.3",
               "file": {"name": "x.hmod", "url": "https://github.com/horizon-rust/horizon-mods/releases/download/x/x.hmod", "size": 1, "sha256": "dd"}}]}
        ],
        "revoked": [{"id": "gone", "reason": "taken down"}]
    }))
    .unwrap()
}

#[test]
fn search_offers_only_server_side_content_mods_that_are_not_revoked() {
    let index = index();
    let hits: Vec<String> = index.search("").into_iter().map(|h| h.project_id).collect();
    assert_eq!(hits, ["flesh_to_leather"]);
    assert_eq!(index.search("FLESH")[0].title, "Flesh to Leather");
    assert_eq!(index.search("zzz"), []);
    assert_eq!(index.revoked("gone", "dd"), Some("taken down"));
}

#[test]
fn client_native_and_revoked_mods_are_refused_before_any_download() {
    let index = index();
    for id in ["minimap", "gamma", "gone"] {
        let p = index.project(id).unwrap();
        let v = p.latest().unwrap();
        assert!(fetch_version(&index, p, v).is_err(), "{id}");
    }
}
