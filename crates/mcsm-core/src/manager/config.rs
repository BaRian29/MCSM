//! EULA, propriétés et réglages des serveurs.

use super::{Manager, Settings, is_hytale, lock};
use crate::error::{Error, IoContext, Result};
use crate::hytale;
use crate::properties::Properties;
use crate::registry;
use crate::trf;

/// Seul un fichier absent autorise à repartir d'une configuration vide.
fn read_config(file: &std::path::Path) -> Result<String> {
    match std::fs::read_to_string(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        result => result.at(file),
    }
}

impl Manager {
    // ---------------------------------------------------------------- configuration

    /// Accepte l'EULA Minecraft pour ce serveur.
    ///
    /// # Errors
    /// Serveur inconnu ou erreur d'écriture.
    pub fn accept_eula(&self, key: &str) -> Result<()> {
        let (_, entry) = self.entry(key)?;
        let file = entry.dir.join("eula.txt");
        crate::fsutil::write_atomic(
            &file,
            "# Acceptée via MCSM — https://aka.ms/MinecraftEULA\neula=true\n".as_bytes(),
            0o644,
        )
    }

    /// Contenu de `server.properties`.
    ///
    /// # Errors
    /// Serveur inconnu ou configuration illisible.
    pub fn properties(&self, key: &str) -> Result<Vec<(String, String)>> {
        let (_, entry) = self.entry(key)?;
        if is_hytale(&entry) {
            let text = read_config(&entry.dir.join(hytale::CONFIG))?;
            return if text.is_empty() {
                Ok(Vec::new())
            } else {
                hytale::json_properties(&text)
            };
        }
        let text = read_config(&entry.dir.join("server.properties"))?;
        Ok(Properties::parse(&text)
            .entries()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect())
    }

    /// Modifie des clés de `server.properties` (pris en compte au prochain démarrage).
    ///
    /// # Errors
    /// Serveur inconnu, clé invalide ou erreur d'écriture.
    pub fn set_properties(&self, key: &str, changes: &[(String, String)]) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        if let Some((bad, _)) = changes
            .iter()
            // `\r` termine aussi une ligne pour Java : il permettrait d'injecter une autre clé.
            .find(|(k, v)| {
                k.is_empty() || k.contains(['=', '\n', '\r']) || v.contains(['\n', '\r'])
            })
        {
            return Err(Error::Invalid(trf!(
                "propriété invalide : {bad:?}",
                "invalid property: {bad:?}"
            )));
        }
        if is_hytale(&entry) {
            let file = entry.dir.join(hytale::CONFIG);
            let text = read_config(&file)?;
            let out = hytale::apply_json_properties(&text, changes)?;
            crate::fsutil::write_atomic(&file, out.as_bytes(), 0o644)?;
            self.notify();
            return Ok(());
        }
        // `server.properties` : clés sans caractère spécial pour Java, valeurs sans contrôle
        // (la valeur est en plus échappée à l'écriture : un `\` final reste dans la valeur).
        if let Some((bad, _)) = changes.iter().find(|(k, v)| {
            !crate::properties::is_valid_key(k) || v.chars().any(|c| c.is_control() && c != '\t')
        }) {
            return Err(Error::Invalid(trf!(
                "propriété invalide : {bad:?} (clé sans espace ni = : # ! \\, valeur sur une seule ligne)",
                "invalid property: {bad:?} (key without space nor = : # ! \\, value on a single line)"
            )));
        }
        // Deux serveurs ne partagent jamais un port.
        if let Some((_, value)) = changes.iter().rev().find(|(k, _)| k == "server-port") {
            let port = value.trim().parse::<u16>().map_err(|_| {
                Error::Invalid(trf!(
                    "server-port : « {value} » n'est pas un port (1 à 65535)",
                    "server-port: “{value}” is not a port (1 to 65535)"
                ))
            })?;
            self.ensure_port_free(port, Some(&id))?;
        }
        let file = entry.dir.join("server.properties");
        let mut props = Properties::parse(&read_config(&file)?);
        for (k, v) in changes {
            props.set(k, v);
        }
        crate::fsutil::write_atomic(&file, props.render().as_bytes(), 0o644)?;
        self.notify();
        Ok(())
    }

    /// Met à jour mémoire / Java / arguments / redémarrage auto.
    ///
    /// # Errors
    /// Serveur inconnu ou erreur d'écriture.
    pub fn update_settings(&self, key: &str, settings: Settings) -> Result<()> {
        let (id, mut entry) = self.entry(key)?;
        entry.config.memory = settings.memory;
        entry.config.java_path = settings.java_path.filter(|p| !p.as_os_str().is_empty());
        entry.config.jvm_args = settings.jvm_args;
        entry.config.auto_restart = settings.auto_restart;
        registry::save_config(&entry.dir, &entry.config)?;
        if let Some(e) = lock(&self.registry).get_mut(&id) {
            e.config = entry.config;
        }
        self.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Paths;

    #[test]
    fn editing_unreadable_properties_preserves_the_original() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::rooted(root.path());
        let dir = paths.servers_dir.join("test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("server.jar"), []).unwrap();
        let file = dir.join("server.properties");
        let bytes = b"motd=\xff\n";
        std::fs::write(&file, bytes).unwrap();
        let manager = Manager::open(paths).unwrap();
        manager.import_existing(&dir, None).unwrap();
        let change = [("pvp".into(), "true".into())];
        assert!(manager.set_properties("test", &change).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        std::fs::remove_file(&file).unwrap();
        manager.set_properties("test", &change).unwrap();
        assert_eq!(std::fs::read_to_string(file).unwrap(), "pvp=true\n");
    }
}
