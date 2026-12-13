//! Assistant de création d'un serveur sur le PC hôte.

mod catalog;
#[cfg(test)]
mod tests;

use std::num::NonZeroU16;

use egui::RichText;
use mcsm_core::control::Request;
use mcsm_core::install::{CreateSpec, FlavorRequest};
use mcsm_core::model::{FlavorKind, Patchline};
use mcsm_core::modrinth::Hit;
use mcsm_core::tr;

use crate::host::Host;
use crate::pack::PackFile;
use crate::task::Live;
use crate::theme;

#[derive(Default)]
pub struct Wizard {
    draft: Option<Draft>,
}

#[derive(Debug, Clone, Copy, Hash)]
enum Step {
    Version,
    Settings,
}

enum Source {
    Minecraft(Minecraft),
    Hytale(Patchline),
    Modpack(Modpack),
    File(FilePack),
    /// Horizon (Minecraft 26.3 en Rust) : vérifier les comptes Minecraft des joueurs ?
    Horizon {
        online_mode: bool,
    },
}

/// `.mrpack` reçu par « Ouvrir avec MCSM », ou téléchargé depuis un lien par le téléphone.
#[derive(Default)]
struct FilePack {
    url: String,
    task: mcsm_widgets::Task<PackFile>,
    pack: Option<PackFile>,
    error: Option<String>,
}

impl FilePack {
    /// Vrai quand un modpack lisible est prêt.
    fn show(&mut self, ui: &mut egui::Ui) -> bool {
        match self.task.take() {
            Some(Ok(pack)) => {
                self.pack = Some(pack);
                self.error = None;
            }
            Some(Err(error)) => self.error = Some(error),
            None => {}
        }
        ui.heading(tr!("Fichier .mrpack", ".mrpack file"));
        if let Some(pack) = &self.pack {
            ui.label(RichText::new(&pack.info.name).strong());
            ui.label(format!(
                "{} · Minecraft {} · {}",
                pack.info.version,
                pack.info.mc_version,
                pack.size_label()
            ));
            ui.label(theme::muted(&pack.file_name));
            if ui
                .button(tr!("Choisir un autre fichier", "Choose another file"))
                .clicked()
            {
                self.pack = None;
            }
            return self.pack.is_some();
        }
        ui.label(tr!(
            "Depuis Fichiers ou les téléchargements du navigateur, ouvre le .mrpack avec MCSM (ou Partager → MCSM). Si MCSM était déjà ouvert, ferme-le d'abord depuis les applications récentes : Android ne lui transmet le fichier qu'au lancement.",
            "From Files or the browser downloads, open the .mrpack with MCSM (or Share → MCSM). If MCSM was already open, close it first from recent apps: Android only hands it the file at launch."
        ));
        ui.add_space(6.0);
        ui.label(tr!(
            "Ou colle le lien de téléchargement (https) : le téléphone le télécharge puis l'envoie au PC.",
            "Or paste the download link (https): the phone downloads it, then sends it to the PC."
        ));
        ui.add(
            egui::TextEdit::singleline(&mut self.url)
                .hint_text("https://…/pack.mrpack")
                .desired_width(f32::INFINITY),
        );
        let running = self.task.is_running();
        let url = self.url.trim().to_owned();
        if ui
            .add_enabled(
                !running && url.starts_with("https://"),
                theme::button(tr!("Télécharger", "Download")),
            )
            .clicked()
        {
            self.error = None;
            self.task = mcsm_widgets::Task::spawn(ui.ctx(), move || PackFile::download(&url));
        }
        if running {
            ui.spinner();
        }
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(theme::ERR));
        }
        false
    }
}

#[derive(Default)]
struct Modpack {
    query: String,
    version: String,
    results: Option<Live<Vec<Hit>>>,
    selected: Option<usize>,
}

struct Minecraft {
    flavor: FlavorKind,
    snapshots: bool,
    versions: Live<Vec<String>>,
    version: String,
    loaders: Live<Loaders>,
    loader: Option<String>,
}

#[derive(serde::Deserialize)]
struct Loaders {
    loader_versions: Vec<String>,
}

impl Default for Minecraft {
    fn default() -> Self {
        Self {
            flavor: FlavorKind::Fabric,
            snapshots: false,
            versions: Live::once(),
            version: String::new(),
            loaders: Live::once(),
            loader: None,
        }
    }
}

struct Draft {
    source: Source,
    step: Step,
    name: String,
    memory_mb: u32,
    port: String,
    install_java: bool,
    eula: bool,
}

impl Wizard {
    /// Assistant ouvert sur un `.mrpack` reçu au lancement.
    pub fn with_pack(pack: PackFile) -> Self {
        Self {
            draft: Some(Draft::new(Source::File(FilePack {
                pack: Some(pack),
                ..FilePack::default()
            }))),
        }
    }

    /// Retour à l'étape précédente ; faux pour refermer l'assistant.
    pub fn back(&mut self) -> bool {
        let Some(draft) = &mut self.draft else {
            return false;
        };
        match draft.step {
            Step::Version => self.draft = None,
            Step::Settings => draft.step = Step::Version,
        }
        true
    }

    /// `horizon` : l'hôte sait créer des serveurs Horizon.
    pub fn show(&mut self, ui: &mut egui::Ui, host: &Host, horizon: bool) -> Option<Request> {
        let step = self.draft.as_ref().map(|draft| draft.step);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("create", step))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let Some(draft) = &mut self.draft else {
                            self.draft = choose(ui, horizon).map(Draft::new);
                            return None;
                        };
                        match draft.step {
                            Step::Version => {
                                draft.version(ui, host);
                                None
                            }
                            Step::Settings => draft.settings(ui),
                        }
                    })
                    .inner
            })
            .inner
    }
}

fn choice(ui: &mut egui::Ui, label: &str, description: &str) -> bool {
    let button = ui.add_sized([ui.available_width(), theme::TOUCH], theme::button(label));
    ui.label(theme::muted(description));
    button.clicked()
}

fn choose(ui: &mut egui::Ui, horizon: bool) -> Option<Source> {
    ui.heading(tr!("Nouveau serveur", "New server"));
    if choice(
        ui,
        "Minecraft",
        "Java Edition · Vanilla, Paper, Fabric, Forge, NeoForge",
    ) {
        return Some(Source::Minecraft(Minecraft::default()));
    }
    ui.separator();
    if choice(
        ui,
        "Hytale",
        tr!(
            "Serveur dédié officiel · compte Hytale requis",
            "Official dedicated server · Hytale account required"
        ),
    ) {
        return Some(Source::Hytale(Patchline::Release));
    }
    ui.separator();
    if horizon
        && choice(
            ui,
            "Horizon",
            tr!(
                "Minecraft 26.3 en Rust, sans Java · compte Microsoft qui possède Minecraft requis une fois",
                "Minecraft 26.3 in Rust, no Java · a Microsoft account that owns Minecraft is needed once"
            ),
        )
    {
        return Some(Source::Horizon { online_mode: true });
    }
    if horizon {
        ui.separator();
    }
    if choice(
        ui,
        tr!("Modpack Modrinth", "Modrinth modpack"),
        tr!(
            "Rechercher un modpack Minecraft compatible serveur.",
            "Find a server-compatible Minecraft modpack."
        ),
    ) {
        return Some(Source::Modpack(Modpack::default()));
    }
    ui.separator();
    choice(
        ui,
        tr!("Fichier .mrpack", ".mrpack file"),
        tr!(
            "Un modpack reçu sur le téléphone, ou un lien de téléchargement.",
            "A modpack received on the phone, or a download link."
        ),
    )
    .then(|| Source::File(FilePack::default()))
}

impl Draft {
    const fn new(source: Source) -> Self {
        Self {
            source,
            step: Step::Version,
            name: String::new(),
            memory_mb: 4096,
            port: String::new(),
            install_java: true,
            eula: false,
        }
    }

    fn version(&mut self, ui: &mut egui::Ui, host: &Host) {
        let ready = match &mut self.source {
            Source::Modpack(pack) => {
                if pack.show(ui, host) {
                    self.step = Step::Settings;
                }
                return;
            }
            Source::Minecraft(mc) => mc.show(ui, host),
            Source::File(file) => file.show(ui),
            Source::Horizon { online_mode } => {
                ui.heading("Horizon");
                ui.label(tr!(
                    "MCSM installe sur le PC le lanceur officiel d'Horizon et sa dernière version, vérifiés par la signature d'Horizon.",
                    "MCSM installs Horizon's official launcher and its latest release on the PC, checked against Horizon's signature."
                ));
                ui.label(tr!(
                    "Horizon ne fournit aucun fichier de Minecraft : la première fois, un lien Microsoft et un code s'affichent dans la tâche. Connecte-toi avec le compte qui possède Minecraft: Java Edition, puis les fichiers 26.3 sont téléchargés chez Mojang.",
                    "Horizon ships no Minecraft files: the first time, a Microsoft link and a code appear in the job. Sign in with the account that owns Minecraft: Java Edition, then the 26.3 files are downloaded from Mojang."
                ));
                ui.checkbox(
                    online_mode,
                    tr!(
                        "Vérifier les comptes Minecraft des joueurs (recommandé)",
                        "Check players' Minecraft accounts (recommended)"
                    ),
                );
                if !*online_mode {
                    ui.label(
                        RichText::new(tr!(
                            "Hors ligne, n'importe qui peut rejoindre sous n'importe quel pseudo.",
                            "Offline, anyone can join under any name."
                        ))
                        .color(theme::WARN),
                    );
                }
                true
            }
            Source::Hytale(channel) => {
                ui.heading("Hytale");
                ui.label(tr!("Canal de mise à jour", "Update channel"));
                ui.horizontal_wrapped(|ui| {
                    for p in Patchline::ALL {
                        ui.radio_value(channel, p, p.label());
                    }
                });
                ui.label(tr!(
                    "Ouvre le lien de la tâche de téléchargement et connecte-toi avec ton compte Hytale. Après le premier démarrage, authentifie le serveur depuis la console.",
                    "Open the link in the download job and sign in with your Hytale account. After the first start, authenticate the server from the console."
                ));
                ui.label(theme::muted(tr!(
                    "Java 25 · 4 Gio minimum · UDP",
                    "Java 25 · 4 GiB minimum · UDP"
                )));
                true
            }
        };
        if ui
            .add_enabled(ready, theme::primary(tr!("Suivant", "Next")))
            .clicked()
        {
            self.step = Step::Settings;
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui) -> Option<Request> {
        ui.heading(tr!("Réglages du serveur", "Server settings"));
        let hytale = matches!(self.source, Source::Hytale(_));
        let horizon = matches!(self.source, Source::Horizon { .. });
        let modpack = matches!(self.source, Source::Modpack(_) | Source::File(_));
        self.source.summary(ui);
        ui.label(tr!("Nom", "Name"));
        let hint = if modpack {
            tr!("Nom du modpack par défaut", "Defaults to the modpack name")
        } else {
            tr!("Mon serveur", "My server")
        };
        ui.add(
            egui::TextEdit::singleline(&mut self.name)
                .char_limit(64)
                .hint_text(hint)
                .desired_width(f32::INFINITY),
        );
        // Horizon n'est pas une JVM : pas de mémoire maximale à régler.
        if !horizon {
            ui.label(tr!("Mémoire maximale", "Maximum memory"));
            let min_mb = if hytale { 4096 } else { 1024 };
            ui.add(
                egui::Slider::new(&mut self.memory_mb, min_mb..=65_536)
                    .logarithmic(true)
                    .step_by(256.0)
                    .suffix(tr!(" Mio", " MiB")),
            );
        }
        if !modpack {
            ui.label(if hytale {
                tr!("Port UDP", "UDP port")
            } else {
                tr!("Port TCP", "TCP port")
            });
            ui.add(
                egui::TextEdit::singleline(&mut self.port)
                    .hint_text(tr!("Automatique", "Automatic"))
                    .desired_width(f32::INFINITY),
            );
        }
        let port = self.port.trim();
        let port = (!port.is_empty())
            .then(|| port.parse::<NonZeroU16>())
            .transpose();
        if port.is_err() {
            ui.label(
                RichText::new(tr!(
                    "Port attendu entre 1 et 65535.",
                    "Enter a port from 1 to 65535."
                ))
                .color(theme::ERR),
            );
        }
        if !horizon {
            ui.checkbox(
                &mut self.install_java,
                tr!(
                    "Télécharger Java sur l'hôte s'il manque (Adoptium, ~200 Mo)",
                    "Download Java on the host if missing (Adoptium, ~200 MB)"
                ),
            );
        }
        if !hytale {
            ui.hyperlink_to(
                tr!("Lire l'EULA de Mojang", "Read Mojang's EULA"),
                "https://aka.ms/MinecraftEULA",
            );
            ui.checkbox(
                &mut self.eula,
                tr!("J'accepte l'EULA Minecraft", "I accept the Minecraft EULA"),
            );
        }
        let name = self.name.trim();
        let ready = (modpack || !name.is_empty())
            && !name.chars().any(char::is_control)
            && port.is_ok()
            && (hytale || self.eula);
        if !ui
            .add_enabled(
                ready,
                theme::primary(tr!("Créer le serveur", "Create server")),
            )
            .clicked()
        {
            return None;
        }
        self.request(port.ok()?.map(NonZeroU16::get))
    }

    fn request(&self, port: Option<u16>) -> Option<Request> {
        let name = self.name.trim();
        let (mc_version, flavor) = match &self.source {
            Source::Modpack(pack) => {
                return Some(Request::ImportModpack {
                    project: pack.selection()?.project_id.clone(),
                    mc_version: catalog::optional_version(&pack.version).map(str::to_owned),
                    name: (!name.is_empty()).then(|| name.to_owned()),
                    memory_mb: Some(self.memory_mb),
                    accept_eula: self.eula,
                    install_java: self.install_java,
                });
            }
            Source::File(file) => {
                return Some(file.pack.as_ref()?.request(
                    (!name.is_empty()).then(|| name.to_owned()),
                    self.memory_mb,
                    self.eula,
                    self.install_java,
                ));
            }
            Source::Minecraft(mc) => (
                mc.version.clone(),
                FlavorRequest::from_kind(mc.flavor, mc.loader.clone())?,
            ),
            Source::Hytale(p) => ("latest".into(), FlavorRequest::Hytale { patchline: *p }),
            Source::Horizon { online_mode } => (
                mcsm_core::horizon::GAME_VERSION.into(),
                FlavorRequest::Horizon {
                    online_mode: *online_mode,
                },
            ),
        };
        // Horizon n'est pas une JVM : ni mémoire ni Java à envoyer.
        let jvm = !matches!(flavor, FlavorRequest::Horizon { .. });
        Some(Request::CreateServer(CreateSpec {
            name: name.to_owned(),
            mc_version,
            flavor,
            memory_mb: jvm.then_some(self.memory_mb),
            port,
            accept_eula: self.eula,
            install_java: jvm && self.install_java,
        }))
    }
}

impl Source {
    fn summary(&self, ui: &mut egui::Ui) {
        match self {
            Self::Modpack(pack) => {
                if let Some(hit) = pack.selection() {
                    ui.label(RichText::new(&hit.title).strong());
                }
                if let Some(version) = catalog::optional_version(&pack.version) {
                    ui.label(format!("Minecraft {version}"));
                }
            }
            Self::Minecraft(mc) => {
                ui.label(format!("Minecraft {} · {}", mc.version, mc.flavor.label()));
                if let Some(loader) = &mc.loader {
                    ui.label(theme::muted(loader));
                }
            }
            Self::Hytale(p) => {
                ui.label(format!("Hytale · {}", p.label()));
            }
            Self::Horizon { .. } => {
                ui.label(format!(
                    "Horizon · Minecraft {}",
                    mcsm_core::horizon::GAME_VERSION
                ));
            }
            Self::File(file) => {
                if let Some(pack) = &file.pack {
                    ui.label(RichText::new(&pack.info.name).strong());
                    ui.label(format!("Minecraft {}", pack.info.mc_version));
                }
            }
        }
    }
}
