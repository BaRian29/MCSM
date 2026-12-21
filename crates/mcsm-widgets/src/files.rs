//! Fichiers d'un serveur : parcourir, lire, modifier, créer et supprimer, sur PC et téléphone.
//!
//! L'hôte reste seul juge : chemins confinés, texte ≤ 1 Mio, `mcsm.toml`, `libraries/` et
//! identifiants Hytale protégés, écriture réservée aux codes Admin, ancienne version copiée
//! dans l'historique. Ce composant n'ajoute que des garde-fous d'interface : un fichier modifié
//! ailleurs depuis son ouverture n'est jamais écrasé, et un nouveau fichier ne remplace rien.
use std::path::Path;

use egui::Ui;
use mcsm_core::control::Request;
use mcsm_core::files::{FileEntry, FileText, MAX_BYTES};
use mcsm_core::{tr, trf};
use serde_json::Value;

use crate::Task;

#[derive(Default)]
pub struct Files {
    task: Task<Outcome>,
    /// Dossier affiché, relatif au serveur (vide : racine).
    dir: String,
    entries: Option<Vec<FileEntry>>,
    open: Option<Open>,
    new_name: String,
    confirm_delete: bool,
    message: Option<Result<String, String>>,
    /// Serveur affiché : un changement de serveur repart de la racine.
    server: String,
}

/// Fichier ouvert dans l'éditeur.
struct Open {
    path: String,
    /// Contenu à l'ouverture (vide pour un nouveau fichier), comparé avant d'écrire.
    original: String,
    text: String,
    new: bool,
    /// Faux : fichier hors UTF-8 (Latin-1…), affiché en lecture seule pour ne pas l'abîmer.
    utf8: bool,
}

enum Outcome {
    Listed(String, Vec<FileEntry>),
    Opened(FileText),
    Saved(String, String),
    Deleted(String),
}

/// Nom d'un nouveau fichier : un seul élément, sans chemin ni fichier caché.
fn valid_new_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && name.chars().count() <= 100
        && !name.starts_with('.')
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

fn parent(dir: &str) -> String {
    dir.rsplit_once('/')
        .map_or_else(String::new, |(up, _)| up.to_owned())
}

fn name_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Lecture seule quel que soit le rôle (l'hôte refuserait l'écriture).
fn locked(path: &str) -> bool {
    let rel = Path::new(path);
    mcsm_core::files::is_protected(rel) || mcsm_core::files::is_secret(rel)
}

fn size_label(bytes: u64) -> String {
    match bytes {
        0..1024 => trf!("{bytes} o", "{bytes} B"),
        1024..1_048_576 => trf!("{} Kio", "{} KiB", bytes / 1024),
        _ => trf!("{} Mio", "{} MiB", bytes / 1_048_576),
    }
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| error.to_string())
}

/// Écrit seulement si le fichier n'a pas changé depuis son ouverture (ou, pour un nouveau
/// fichier, s'il n'existe toujours pas).
fn save(
    call: &dyn Fn(Request) -> mcsm_core::Result<Value>,
    server: &str,
    open: &Open,
) -> Result<Outcome, String> {
    let text = |e: mcsm_core::Error| e.to_string();
    if open.new {
        let listing: Vec<FileEntry> = decode(
            call(Request::ListFiles {
                server: server.to_owned(),
                path: Some(parent(&open.path)).filter(|p| !p.is_empty()),
                recursive: false,
            })
            .map_err(text)?,
        )?;
        if listing.iter().any(|e| e.path == open.path) {
            return Err(trf!(
                "« {} » existe déjà",
                "“{}” already exists",
                name_of(&open.path)
            ));
        }
    } else {
        let now: FileText = decode(
            call(Request::ReadFile {
                server: server.to_owned(),
                path: open.path.clone(),
            })
            .map_err(text)?,
        )?;
        if now.content != open.original {
            return Err(tr!(
                "Le fichier a changé depuis son ouverture : ferme-le et rouvre-le avant d'enregistrer.",
                "The file changed since you opened it: close and reopen it before saving."
            )
            .to_owned());
        }
    }
    call(Request::WriteFile {
        server: server.to_owned(),
        path: open.path.clone(),
        content: open.text.clone(),
    })
    .map_err(text)?;
    Ok(Outcome::Saved(open.path.clone(), open.text.clone()))
}

impl Files {
    fn complete(&mut self, outcome: Result<Outcome, String>) {
        match outcome {
            Ok(Outcome::Listed(dir, entries)) => {
                self.dir = dir;
                self.entries = Some(entries);
            }
            Ok(Outcome::Opened(file)) => {
                self.confirm_delete = false;
                self.open = Some(Open {
                    path: file.path,
                    original: file.content.clone(),
                    text: file.content,
                    new: false,
                    utf8: file.utf8,
                });
            }
            Ok(Outcome::Saved(path, content)) => {
                if let Some(open) = self.open.as_mut().filter(|o| o.path == path) {
                    open.original = content;
                    open.new = false;
                }
                self.entries = None;
                self.message = Some(Ok(trf!(
                    "{} enregistré. Redémarre le serveur pour qu'il relise sa configuration.",
                    "{} saved. Restart the server so it re-reads its configuration.",
                    name_of(&path)
                )));
            }
            Ok(Outcome::Deleted(path)) => {
                self.open = None;
                self.entries = None;
                self.message = Some(Ok(trf!(
                    "{} supprimé (copie gardée dans l'historique)",
                    "{} deleted (copy kept in the history)",
                    name_of(&path)
                )));
            }
            Err(error) => self.message = Some(Err(error)),
        }
    }

    /// Affiche l'onglet. `can_write` : le code permet d'écrire (Admin, ou PC local).
    pub fn show(
        &mut self,
        ui: &mut Ui,
        server: &str,
        can_write: bool,
        call: impl Fn(Request) -> mcsm_core::Result<Value> + Send + 'static,
    ) {
        if self.server != server {
            *self = Self {
                server: server.to_owned(),
                ..Self::default()
            };
        }
        if let Some(result) = self.task.take() {
            self.complete(result);
        }
        let mut job: Option<Job> = None;
        // Après une erreur, attendre un geste (« Actualiser ») plutôt que de réessayer en boucle.
        let failed = matches!(self.message, Some(Err(_)));
        if self.entries.is_none() && !self.task.is_running() && !failed {
            job = Some(Job::List(self.dir.clone()));
        }
        if let Some(message) = &self.message {
            match message {
                Ok(text) => ui.label(text),
                Err(text) => ui.colored_label(ui.visuals().error_fg_color, text),
            };
        }
        let busy = self.task.is_running();
        if busy {
            ui.spinner();
        }
        ui.add_enabled_ui(!busy, |ui| {
            if self.open.is_some() {
                self.editor(ui, can_write, &mut job);
            } else {
                self.browser(ui, can_write, &mut job);
            }
        });
        if let Some(job) = job {
            self.start(ui, job, call);
        }
    }

    fn start(
        &mut self,
        ui: &Ui,
        job: Job,
        call: impl Fn(Request) -> mcsm_core::Result<Value> + Send + 'static,
    ) {
        // Une simple relecture du dossier garde le message (« enregistré », « supprimé »).
        if !matches!(job, Job::List(_)) {
            self.message = None;
        }
        let server = self.server.clone();
        let open = self.open.as_ref().map(|o| Open {
            path: o.path.clone(),
            original: o.original.clone(),
            text: o.text.clone(),
            new: o.new,
            utf8: o.utf8,
        });
        self.task = Task::spawn(ui.ctx(), move || {
            let text = |e: mcsm_core::Error| e.to_string();
            match job {
                Job::List(dir) => {
                    let entries = decode(
                        call(Request::ListFiles {
                            server,
                            path: Some(dir.clone()).filter(|d| !d.is_empty()),
                            recursive: false,
                        })
                        .map_err(text)?,
                    )?;
                    Ok(Outcome::Listed(dir, entries))
                }
                Job::Read(path) => decode(call(Request::ReadFile { server, path }).map_err(text)?)
                    .map(Outcome::Opened),
                Job::Save => {
                    open.map_or_else(|| Err(String::new()), |open| save(&call, &server, &open))
                }
                Job::Delete(path) => {
                    call(Request::DeleteFile {
                        server,
                        path: path.clone(),
                    })
                    .map_err(text)?;
                    Ok(Outcome::Deleted(path))
                }
            }
        });
    }

    fn browser(&mut self, ui: &mut Ui, can_write: bool, job: &mut Option<Job>) {
        ui.horizontal_wrapped(|ui| {
            ui.strong(if self.dir.is_empty() {
                "/".to_owned()
            } else {
                format!("/{}", self.dir)
            });
            if !self.dir.is_empty()
                && ui
                    .button(tr!("⬆ Dossier parent", "⬆ Parent folder"))
                    .clicked()
            {
                *job = Some(Job::List(parent(&self.dir)));
            }
            if ui.button(tr!("⟳ Actualiser", "⟳ Refresh")).clicked() {
                self.message = None;
                *job = Some(Job::List(self.dir.clone()));
            }
        });
        if can_write {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_name)
                        .hint_text(tr!("nouveau-fichier.yml", "new-file.yml"))
                        .char_limit(100),
                );
                let path = join(&self.dir, self.new_name.trim());
                let ok = valid_new_name(&self.new_name) && !locked(&path);
                if ui
                    .add_enabled(ok, egui::Button::new(tr!("Nouveau fichier", "New file")))
                    .clicked()
                {
                    self.new_name.clear();
                    self.message = None;
                    self.open = Some(Open {
                        path,
                        original: String::new(),
                        text: String::new(),
                        new: true,
                        utf8: true,
                    });
                }
            });
        }
        let Some(entries) = &self.entries else {
            return;
        };
        if entries.is_empty() {
            ui.small(tr!("Dossier vide.", "Empty folder."));
        }
        let row = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_salt("files")
            .auto_shrink([false, true])
            .show_rows(ui, row, entries.len(), |ui, range| {
                for entry in entries.get(range).unwrap_or_default() {
                    let name = name_of(&entry.path);
                    if entry.dir {
                        if ui.button(format!("📁 {name}")).clicked() {
                            *job = Some(Job::List(entry.path.clone()));
                        }
                        continue;
                    }
                    let size = entry.size.unwrap_or_default();
                    let readable = usize::try_from(size).is_ok_and(|s| s <= MAX_BYTES);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(readable, egui::Button::new(format!("📄 {name}")))
                            .clicked()
                        {
                            *job = Some(Job::Read(entry.path.clone()));
                        }
                        ui.small(size_label(size));
                    });
                }
            });
    }

    fn editor(&mut self, ui: &mut Ui, can_write: bool, job: &mut Option<Job>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let writable = can_write && !locked(&open.path) && open.utf8;
        let changed = open.text != open.original || open.new;
        ui.horizontal_wrapped(|ui| {
            ui.strong(&open.path);
            if !writable {
                ui.small(tr!("(lecture seule)", "(read-only)"));
            }
            if !open.utf8 {
                ui.small(tr!(
                    "Fichier hors UTF-8 : les caractères « � » ne sont pas dans le fichier, il ne peut pas être modifié ici.",
                    "Not a UTF-8 file: the “�” characters aren't in the file, it can't be edited here."
                ));
            }
        });
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            if writable
                && ui
                    .add_enabled(changed, egui::Button::new(tr!("Enregistrer", "Save")))
                    .clicked()
            {
                *job = Some(Job::Save);
            }
            let label = if changed && writable {
                tr!("Fermer sans enregistrer", "Close without saving")
            } else {
                tr!("Fermer", "Close")
            };
            close = ui.button(label).clicked();
            if writable && !open.new && ui.button(tr!("Supprimer…", "Delete…")).clicked() {
                self.confirm_delete = true;
            }
        });
        if self.confirm_delete {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    trf!("Supprimer {} ?", "Delete {}?", name_of(&open.path)),
                );
                if ui.button(tr!("Oui, supprimer", "Yes, delete")).clicked() {
                    self.confirm_delete = false;
                    *job = Some(Job::Delete(open.path.clone()));
                } else if ui.button(tr!("Annuler", "Cancel")).clicked() {
                    self.confirm_delete = false;
                }
            });
        }
        egui::ScrollArea::vertical()
            .id_salt("file_text")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut open.text)
                        .code_editor()
                        .interactive(writable)
                        .char_limit(MAX_BYTES)
                        .desired_width(f32::INFINITY)
                        .desired_rows(12),
                );
            });
        if close {
            self.open = None;
            self.confirm_delete = false;
            self.message = None;
            if self.entries.is_none() {
                *job = Some(Job::List(self.dir.clone()));
            }
        }
    }
}

enum Job {
    List(String),
    Read(String),
    Save,
    Delete(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_test::{frame, tap};
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    type Disk = Arc<Mutex<BTreeMap<String, String>>>;

    /// Hôte factice : un dossier en mémoire, avec les réponses du vrai protocole.
    fn host(disk: &Disk) -> impl Fn(Request) -> mcsm_core::Result<Value> + Send + Clone + 'static {
        let disk = Arc::clone(disk);
        #[expect(
            clippy::significant_drop_tightening,
            reason = "Le verrou couvre toute la requête, comme un vrai hôte."
        )]
        move |req| {
            let mut files = disk.lock().unwrap();
            let missing = || mcsm_core::Error::Invalid("absent".into());
            match req {
                Request::ListFiles { path, .. } => {
                    let dir = path.unwrap_or_default();
                    let mut out: BTreeMap<String, FileEntry> = BTreeMap::new();
                    for (name, content) in files.iter() {
                        let rest = if dir.is_empty() {
                            Some(name.as_str())
                        } else {
                            name.strip_prefix(&format!("{dir}/"))
                        };
                        let Some(rest) = rest else { continue };
                        let (child, is_dir) = rest
                            .split_once('/')
                            .map_or((rest, false), |(d, _)| (d, true));
                        let path = join(&dir, child);
                        out.insert(
                            path.clone(),
                            FileEntry {
                                path,
                                dir: is_dir,
                                size: (!is_dir).then(|| u64::try_from(content.len()).unwrap()),
                            },
                        );
                    }
                    Ok(serde_json::to_value(out.into_values().collect::<Vec<_>>()).unwrap())
                }
                Request::ReadFile { path, .. } => {
                    let content = files.get(&path).ok_or_else(missing)?.clone();
                    Ok(json!({"path": path, "size": content.len(), "content": content}))
                }
                Request::WriteFile { path, content, .. } => {
                    files.insert(path, content);
                    Ok(json!({}))
                }
                Request::DeleteFile { path, .. } => {
                    files.remove(&path).ok_or_else(missing)?;
                    Ok(json!({}))
                }
                _ => Err(missing()),
            }
        }
    }

    fn wait_for(ctx: &egui::Context, label: &str, render: &mut impl FnMut(&mut Ui)) {
        let since = std::time::Instant::now();
        while !frame(ctx, vec![], &mut *render)
            .iter()
            .any(|(t, _)| t == label)
        {
            assert!(since.elapsed().as_secs() < 5, "{label} n'apparaît pas");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn admin_browses_into_a_folder_and_deletes_a_file_after_confirmation() {
        let disk: Disk = Arc::new(Mutex::new(BTreeMap::from([
            ("config/a.yml".to_owned(), "x: 1".to_owned()),
            ("server.properties".to_owned(), "motd=hi".to_owned()),
        ])));
        let ctx = egui::Context::default();
        let mut files = Files::default();
        let call = host(&disk);
        let mut render = |ui: &mut Ui| files.show(ui, "test", true, call.clone());
        for label in [
            "📁 config",
            "📄 a.yml",
            tr!("Supprimer…", "Delete…"),
            tr!("Oui, supprimer", "Yes, delete"),
        ] {
            wait_for(&ctx, label, &mut render);
            tap(&ctx, label, &mut render);
        }
        wait_for(
            &ctx,
            &trf!(
                "{} supprimé (copie gardée dans l'historique)",
                "{} deleted (copy kept in the history)",
                "a.yml"
            ),
            &mut render,
        );
        assert_eq!(
            disk.lock().unwrap().keys().collect::<Vec<_>>(),
            ["server.properties"]
        );
    }

    #[test]
    fn viewer_reads_but_cannot_save_or_delete() {
        let disk: Disk = Arc::new(Mutex::new(BTreeMap::from([(
            "server.properties".to_owned(),
            "motd=hi".to_owned(),
        )])));
        let ctx = egui::Context::default();
        let mut files = Files::default();
        let call = host(&disk);
        let mut render = |ui: &mut Ui| files.show(ui, "test", false, call.clone());
        wait_for(&ctx, "📄 server.properties", &mut render);
        tap(&ctx, "📄 server.properties", &mut render);
        wait_for(&ctx, tr!("(lecture seule)", "(read-only)"), &mut render);
        let labels = frame(&ctx, vec![], &mut render);
        for hidden in [
            tr!("Enregistrer", "Save"),
            tr!("Supprimer…", "Delete…"),
            tr!("Nouveau fichier", "New file"),
        ] {
            assert!(!labels.iter().any(|(t, _)| t == hidden), "{hidden}");
        }
    }

    #[test]
    fn saving_never_overwrites_changes_made_elsewhere_or_an_existing_file() {
        let disk: Disk = Arc::new(Mutex::new(BTreeMap::from([(
            "server.properties".to_owned(),
            "motd=ailleurs".to_owned(),
        )])));
        let call = host(&disk);
        let edited = Open {
            path: "server.properties".into(),
            original: "motd=hi".into(),
            text: "motd=moi".into(),
            new: false,
            utf8: true,
        };
        assert!(save(&call, "test", &edited).is_err());
        let created = Open {
            original: String::new(),
            new: true,
            ..edited
        };
        assert!(save(&call, "test", &created).is_err());
        assert_eq!(disk.lock().unwrap()["server.properties"], "motd=ailleurs");
        let fresh = Open {
            path: "notes.txt".into(),
            ..created
        };
        assert!(save(&call, "test", &fresh).is_ok());
        let unchanged = Open {
            path: "server.properties".into(),
            original: "motd=ailleurs".into(),
            text: "motd=moi".into(),
            new: false,
            utf8: true,
        };
        assert!(save(&call, "test", &unchanged).is_ok());
        let written = disk.lock().unwrap().clone();
        assert_eq!(written["notes.txt"], "motd=moi");
        assert_eq!(written["server.properties"], "motd=moi");
    }

    #[test]
    fn new_file_names_stay_in_the_current_folder() {
        assert!(valid_new_name("motd.txt"));
        for bad in ["", " ", ".env", "../x", "a/b", "a\\b", "a\nb"] {
            assert!(!valid_new_name(bad), "{bad:?}");
        }
        assert_eq!(join("", "a.yml"), "a.yml");
        assert_eq!(join("config", "a.yml"), "config/a.yml");
        assert_eq!(parent("config/sub"), "config");
        assert_eq!(parent("config"), "");
        assert!(locked("mcsm.toml"));
        assert!(locked("libraries/x.txt"));
        assert!(locked("auth.enc"));
        assert!(!locked("server.properties"));
    }
}
