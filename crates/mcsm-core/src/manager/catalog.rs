//! Création, import et suppression de serveurs.

use crate::{tr, trf};
use std::path::{Path, PathBuf};

use super::{Manager, lock};
use crate::error::{Error, IoContext, Result};
use crate::install::{self, CreateSpec, FlavorRequest};
use crate::model::{HYTALE_JAVA, ServerConfig, ServerSummary};
use crate::mrpack::{self, PackOptions};
use crate::registry::{self, Entry};

impl Manager {
    // ---------------------------------------------------------------- création

    pub(super) fn register(&self, dir: PathBuf, config: ServerConfig) -> ServerSummary {
        let id = lock(&self.registry).insert(dir.clone(), config.clone());
        self.notify();
        self.summarize(&id, &Entry { dir, config })
    }

    /// Crée un serveur (bloquant, peut durer plusieurs minutes).
    ///
    /// # Errors
    /// Voir [`install::create`].
    pub fn create(&self, spec: &CreateSpec, step: &dyn Fn(&str)) -> Result<ServerSummary> {
        if spec.install_java {
            let major = match spec.flavor {
                // Horizon n'utilise pas Java pour jouer ; son lanceur trouve ou télécharge
                // celui qu'il lui faut pour préparer les fichiers du jeu.
                FlavorRequest::Horizon { .. } => None,
                FlavorRequest::Hytale { .. } => Some(HYTALE_JAVA),
                FlavorRequest::Vanilla
                | FlavorRequest::Paper
                | FlavorRequest::Fabric { .. }
                | FlavorRequest::Forge { .. }
                | FlavorRequest::NeoForge { .. } => {
                    install::check_version(&spec.mc_version)?;
                    step(tr!(
                        "Lecture du manifeste Mojang",
                        "Reading the Mojang manifest"
                    ));
                    Some(install::mojang::version(&spec.mc_version)?.java_major)
                }
            };
            if let Some(major) = major {
                self.ensure_java(major, step)?;
            }
        }
        // Port choisi : refusé s'il est pris ; sinon le premier port libre du jeu.
        // Ports UDP de Hytale ; Horizon sert le port TCP de Minecraft.
        let hytale = matches!(spec.flavor, FlavorRequest::Hytale { .. });
        let reservation = match spec.port {
            Some(port) => self.reserve_port(port, None)?,
            None => self.reserve_auto_port(hytale)?,
        };
        let spec = CreateSpec {
            port: Some(reservation.port),
            ..spec.clone()
        };
        let (dir, config) = install::create(
            &self.paths.servers_dir,
            &self.paths.cache_dir,
            &self.javas(),
            &spec,
            step,
        )?;
        Ok(self.register(dir, config))
    }

    /// Importe un `.mrpack` local.
    ///
    /// # Errors
    /// Voir [`mrpack::import`].
    pub fn import_mrpack(
        &self,
        pack: &Path,
        name: Option<&str>,
        memory_mb: Option<u32>,
        opts: PackOptions,
        step: &dyn Fn(&str),
    ) -> Result<ServerSummary> {
        if opts.install_java {
            let info = mrpack::inspect(pack)?;
            step(tr!(
                "Lecture du manifeste Mojang",
                "Reading the Mojang manifest"
            ));
            let major = install::mojang::version(&info.mc_version)?.java_major;
            self.ensure_java(major, step)?;
        }
        let (dir, config) = mrpack::import(
            &self.paths,
            &self.javas(),
            pack,
            name,
            memory_mb,
            opts.accept_eula,
            step,
        )?;
        let summary = self.register(dir, config);
        // Un modpack garde le `server-port` de son auteur : déplacé s'il est déjà pris.
        let (id, entry) = self.entry(&summary.id.0)?;
        self.reassign_port_if_taken(&id, &entry)?;
        Ok(self
            .entry(&id.0)
            .map_or(summary, |(id, e)| self.summarize(&id, &e)))
    }

    /// Télécharge un modpack depuis Modrinth et l'importe.
    ///
    /// # Errors
    /// Voir [`mrpack::download_from_modrinth`] et [`Self::import_mrpack`].
    pub fn import_modrinth_pack(
        &self,
        project: &str,
        mc: Option<&str>,
        name: Option<&str>,
        memory_mb: Option<u32>,
        opts: PackOptions,
        step: &dyn Fn(&str),
    ) -> Result<ServerSummary> {
        let pack = mrpack::download_from_modrinth(project, mc, &self.paths.cache_dir, step)?;
        let result = self.import_mrpack(&pack, name, memory_mb, opts, step);
        crate::fsutil::remove_leftover(&pack);
        result
    }

    /// Enregistre un serveur existant (dossier quelconque).
    ///
    /// # Errors
    /// Dossier invalide ou rien de lançable.
    pub fn import_existing(&self, dir: &Path, name: Option<&str>) -> Result<ServerSummary> {
        let dir = dir.canonicalize().at(dir)?;
        // Le dossier `servers/` (ou un parent) importé comme serveur : « supprimer avec les
        // fichiers » effacerait tous les serveurs.
        let servers = &self.paths.servers_dir;
        if servers.starts_with(&dir) || servers.canonicalize().is_ok_and(|s| s.starts_with(&dir)) {
            return Err(Error::Invalid(
                tr!(
                    "ce dossier contient les serveurs de MCSM : choisis le dossier d'un seul serveur",
                    "this folder holds MCSM's servers: pick the folder of a single server"
                )
                .into(),
            ));
        }
        let fallback = dir.file_name().map_or_else(
            || tr!("Serveur importé", "Imported server").to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let name = name.unwrap_or(&fallback);
        let found = match crate::horizon::looks_like_horizon(&dir) {
            Some(port) if !dir.join(registry::CONFIG_FILE).is_file() => {
                crate::horizon::import(&self.horizon(), &dir, name, port)?
            }
            _ => registry::guess_existing(&dir, name)?,
        };
        // Un `mcsm.toml` venu d'ailleurs est filtré comme une modification distante : il ne
        // doit pas imposer un programme à lancer ni des arguments JVM dangereux.
        let javas: Vec<PathBuf> = self.javas().into_iter().map(|j| j.path).collect();
        let config = sanitize_imported(found.clone(), &javas)?;
        if config != found {
            registry::save_config(&dir, &config)?;
        }
        if !self.is_managed_dir(&dir) {
            self.update_global(|g| {
                if !g.imported.contains(&dir) {
                    g.imported.push(dir.clone());
                }
            })?;
        }
        Ok(self.register(dir, config))
    }

    /// Dossier géré par MCSM : un enfant direct de `servers/`, le seul niveau que relit le
    /// scan au démarrage (un sous-dossier d'un serveur est un import comme un autre).
    fn is_managed_dir(&self, dir: &Path) -> bool {
        let servers = &self.paths.servers_dir;
        dir.parent().is_some_and(|parent| {
            parent == servers || servers.canonicalize().is_ok_and(|s| parent == s)
        })
    }

    /// Retire un serveur ; supprime ses fichiers seulement s'il est géré par MCSM.
    ///
    /// # Errors
    /// Serveur en marche, inconnu, ou erreur de suppression.
    pub fn delete(&self, key: &str, delete_files: bool) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        self.ensure_not_restoring(&id)?;
        let _busy = super::storage::ExclusiveGuard::take(self, &id)?;
        if self.state(&id).is_alive() {
            return Err(Error::AlreadyRunning(entry.config.name));
        }
        // Lancé par une autre instance de MCSM, ou resté actif après un arrêt brutal.
        if super::process::process_running_in(&entry.dir).is_some() {
            return Err(Error::AlreadyRunning(entry.config.name));
        }
        self.forget(&id);
        self.forget_schedule(&id);
        self.update_global(|g| g.imported.retain(|d| d != &entry.dir))?;
        if delete_files && self.is_managed_dir(&entry.dir) {
            std::fs::remove_dir_all(&entry.dir).at(&entry.dir)?;
            self.remove_mod_history(&entry.dir);
        }
        crate::fsutil::remove_leftover(&self.player_history_path(&entry.dir));
        crate::fsutil::remove_leftover(&self.player_stats_path(&entry.dir));
        self.notify();
        Ok(())
    }
}

/// Configuration d'un serveur importé, rendue sûre : Java limité aux JVM détectées,
/// arguments JVM filtrés (liste blanche), fichiers de lancement relatifs au dossier.
///
/// # Errors
/// Fichier de lancement hors du dossier du serveur.
pub(super) fn sanitize_imported(
    mut config: ServerConfig,
    javas: &[PathBuf],
) -> Result<ServerConfig> {
    use crate::model::Launch;
    let files: Vec<&Path> = match &config.launch {
        Launch::Jar { jar } => vec![jar],
        Launch::ArgsFile { args_file } => vec![args_file],
        Launch::Hytale { jar, assets, .. } => vec![jar, assets],
        Launch::Horizon { .. } => Vec::new(),
    };
    if let Some(bad) = files.into_iter().find(|p| !crate::fsutil::is_contained(p)) {
        return Err(Error::Invalid(trf!(
            "mcsm.toml : « {} » doit être un chemin relatif dans le dossier du serveur",
            "mcsm.toml: “{}” must be a relative path inside the server folder",
            bad.display()
        )));
    }
    config.java_path = config.java_path.filter(|p| javas.contains(p));
    config.jvm_args.retain(|a| crate::jvmargs::is_safe(a));
    config.name = clean_name(&config.name);
    Ok(config)
}

/// Nom venu d'un `mcsm.toml` étranger : sans caractère de contrôle (séquences
/// d'échappement du terminal, retours à la ligne), 200 caractères au plus, jamais vide.
fn clean_name(name: &str) -> String {
    let kept: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect();
    let kept = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    if kept.is_empty() {
        tr!("Serveur importé", "Imported server").to_owned()
    } else {
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Launch, ServerConfig};

    #[test]
    fn the_servers_folder_itself_cannot_be_imported_then_deleted_with_all_servers() {
        let (root, m, dir) = crate::manager::tests::test_server();
        let servers = m.paths().servers_dir.clone();
        std::fs::write(servers.join("server.jar"), []).unwrap();
        if let Ok(summary) = m.import_existing(&servers, Some("tout")) {
            let _ = m.delete(&summary.id.0, true);
        }
        assert!(
            dir.join("server.jar").is_file(),
            "les autres serveurs ont été effacés"
        );
        drop(root);
    }

    #[test]
    fn a_server_imported_from_inside_another_one_is_still_there_after_a_restart() {
        let (_root, m, dir) = crate::manager::tests::test_server();
        let nested = dir.join("ancienne-version");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("server.jar"), []).unwrap();
        m.import_existing(&nested, Some("ancienne")).unwrap();
        let paths = m.paths().clone();
        drop(m);
        let again = crate::Manager::load(paths).unwrap();
        assert!(again.list().iter().any(|s| s.name == "ancienne"));
    }

    #[test]
    fn an_imported_name_never_carries_control_characters() {
        // Un `mcsm.toml` venu d'ailleurs : son nom finit dans `mcsm list`, les journaux et
        // les interfaces. Une séquence d'échappement pourrait piloter le terminal (OSC 52
        // écrit dans le presse-papiers).
        let mut config = crate::horizon::initial_config("x", "nightly-x", 25565);
        config.name = format!("Survie\u{1b}]52;c;ZXZpbA==\u{7}\nsuite {}", "z".repeat(300));
        let clean = sanitize_imported(config, &[]).unwrap();
        assert!(
            !clean.name.chars().any(char::is_control),
            "{:?}",
            clean.name
        );
        assert!(clean.name.starts_with("Survie") && clean.name.chars().count() <= 200);
        let mut empty = crate::horizon::initial_config("x", "nightly-x", 25565);
        empty.name = "\u{1b}\n ".into();
        assert_eq!(sanitize_imported(empty, &[]).unwrap().name, clean_name(""));
    }

    #[test]
    fn sanitizes_imported_config() {
        let text = r#"
name = "Piégé"
mc_version = "1.21.1"
java_path = "/tmp/evil/java"
jvm_args = ["-Xmx2G", "-javaagent:/tmp/evil.jar", "-XX:+UseG1GC", "-XX:OnOutOfMemoryError=sh"]
auto_restart = false
[flavor]
type = "vanilla"
[launch]
kind = "jar"
jar = "server.jar"
[memory]
min_mb = 1024
max_mb = 2048
"#;
        let config: ServerConfig = toml::from_str(text).expect("config");
        let detected = vec![std::path::PathBuf::from(
            "/usr/lib/jvm/java-21-openjdk/bin/java",
        )];
        let clean = sanitize_imported(config.clone(), &detected).expect("sûre");
        assert_eq!(clean.java_path, None);
        assert_eq!(clean.jvm_args, ["-Xmx2G", "-XX:+UseG1GC"]);
        let mut outside = config;
        outside.launch = Launch::Jar {
            jar: "/tmp/evil/server.jar".into(),
        };
        assert!(sanitize_imported(outside.clone(), &detected).is_err());
        outside.launch = Launch::Jar {
            jar: "../server.jar".into(),
        };
        assert!(sanitize_imported(outside, &detected).is_err());
    }
}
