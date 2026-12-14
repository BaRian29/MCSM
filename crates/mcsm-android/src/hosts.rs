//! Hôtes appairés et appairage d'un nouvel hôte (empreinte TLS puis code de connexion).

use egui::{RichText, Stroke};
use mcsm_core::remote::{Client, Profile, Profiles};
use mcsm_core::{tr, trf};

use crate::app::Nav;
use crate::task::Task;
use crate::theme;

/// Étapes de l'appairage. Chaque étape ne porte que ce qu'elle connaît déjà.
enum Pairing {
    /// Saisie de l'adresse.
    Address {
        address: String,
        error: Option<String>,
    },
    /// Contact de l'hôte pour lire son empreinte.
    Probing {
        address: String,
        task: Task<(String, String)>,
    },
    /// Empreinte affichée : l'utilisateur la compare, choisit un nom et saisit le code.
    Code(Verified),
    /// Dérivation Argon2id du jeton et authentification.
    Authenticating {
        verified: Verified,
        task: Task<Profile>,
    },
}

/// Hôte joint et empreinte lue.
struct Verified {
    address: String,
    host: String,
    fingerprint: String,
    name: String,
    code: String,
    /// L'utilisateur a comparé l'empreinte avec celle affichée sur l'hôte. Sans cette
    /// vérification, un intermédiaire sur le réseau pourrait relayer l'appairage et
    /// récupérer le jeton : le code n'est envoyé qu'une fois la case cochée.
    compared: bool,
    error: Option<String>,
}

/// Écran des hôtes.
#[derive(Default)]
pub struct Hosts {
    pairing: Option<Pairing>,
    forget: Option<String>,
}

/// Ce que l'utilisateur a demandé pendant l'image.
enum Step {
    Probe,
    Pair,
    Cancel,
    Retry,
}

pub fn show(
    screen: &mut Hosts,
    ui: &mut egui::Ui,
    profiles: &Profiles,
    back: bool,
    received: Option<&str>,
) -> Nav {
    let ctx = ui.ctx().clone();
    if back {
        screen.pairing = None;
        screen.forget = None;
    }
    let mut nav = Nav::Stay;
    // À part : la liste des hôtes, dessinée ensuite, renvoie sa propre navigation.
    let mut language = None;
    egui::Panel::top("hosts_top")
        .frame(top_frame())
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("MCSM")
                        .heading()
                        .strong()
                        .color(theme::ACCENT),
                );
                ui.label(theme::muted(tr!(
                    // Court : la ligne tient à côté du bouton de langue.
                    "tes serveurs de jeu à distance",
                    "your game servers, remotely"
                )));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    language = theme::language_button(ui);
                });
            });
            if let Some(name) = received {
                ui.label(
                    RichText::new(trf!(
                        "📦 « {name} » reçu : ouvre le PC où créer le serveur.",
                        "📦 “{name}” received: open the PC to create the server on."
                    ))
                    .color(theme::ACCENT),
                );
            }
        });
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(theme::BG)
                .inner_margin(egui::Margin::same(14)),
        )
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if let Some(pairing) = screen.pairing.as_mut() {
                        let step = pairing_ui(ui, pairing);
                        let (next, paired) = advance(&ctx, screen.pairing.take(), step);
                        screen.pairing = next;
                        if let Some(profile) = paired {
                            nav = Nav::Paired(profile);
                        }
                        return;
                    }
                    nav = host_list(ui, screen, profiles);
                });
        });
    language.map_or(nav, Nav::Language)
}

fn top_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::PANEL)
        .inner_margin(egui::Margin::symmetric(14, 10))
}

fn host_list(ui: &mut egui::Ui, screen: &mut Hosts, profiles: &Profiles) -> Nav {
    let mut nav = Nav::Stay;
    if profiles.hosts.is_empty() {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(tr!("Aucun hôte appairé", "No paired host")).strong());
            ui.label(tr!(
                "Sur le PC qui fait tourner tes serveurs : Paramètres › Ce PC comme hôte : \
                 active l'accès à distance et génère un code pour ce téléphone.",
                "On the PC running your servers: Settings › This PC as host: \
                 enable remote access and generate a code for this phone."
            ));
        });
        ui.add_space(6.0);
    }
    for p in &profiles.hosts {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(&p.name).strong().size(18.0));
                if let Some(role) = p.role {
                    theme::badge(ui, role.label(), theme::role_color(role));
                }
            });
            ui.label(theme::muted(&p.address));
            ui.horizontal(|ui| {
                if ui.add(theme::primary(tr!("Ouvrir", "Open"))).clicked() {
                    nav = Nav::Open(p.clone());
                }
                if screen.forget.as_deref() == Some(p.name.as_str()) {
                    if ui
                        .add(theme::danger(tr!("Confirmer l'oubli", "Confirm forget")))
                        .clicked()
                    {
                        nav = Nav::Forget(p.name.clone());
                        screen.forget = None;
                    }
                    if ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
                        screen.forget = None;
                    }
                } else if ui.add(theme::button(tr!("Oublier", "Forget"))).clicked() {
                    screen.forget = Some(p.name.clone());
                }
            });
        });
    }
    ui.add_space(8.0);
    let add = theme::primary(tr!("+  Appairer un hôte", "+  Pair a host"))
        .min_size(egui::vec2(ui.available_width(), theme::TOUCH));
    if ui.add(add).clicked() {
        screen.pairing = Some(Pairing::Address {
            address: String::new(),
            error: None,
        });
    }
    nav
}

fn pairing_ui(ui: &mut egui::Ui, pairing: &mut Pairing) -> Option<Step> {
    let mut step = None;
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(tr!("Appairer un hôte", "Pair a host"))
                .strong()
                .color(theme::ACCENT),
        );
        match pairing {
            Pairing::Address { address, error } => {
                ui.label(tr!(
                    "Adresse du PC hôte (IP locale, nom Tailscale…) :",
                    "Host PC address (local IP, Tailscale name…):"
                ));
                let edit = ui.add(
                    egui::TextEdit::singleline(address)
                        .hint_text(address_hint(mcsm_core::i18n::current()))
                        .desired_width(f32::INFINITY),
                );
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if let Some(e) = error {
                    ui.label(RichText::new(e.as_str()).color(theme::ERR).small());
                }
                ui.horizontal(|ui| {
                    let ready = !address.trim().is_empty();
                    if ui
                        .add_enabled(
                            ready,
                            theme::primary(tr!("Vérifier l'hôte", "Check the host")),
                        )
                        .clicked()
                        || (enter && ready)
                    {
                        step = Some(Step::Probe);
                    }
                    if ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
                        step = Some(Step::Cancel);
                    }
                });
            }
            Pairing::Probing { address, .. } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(trf!("Contact de {address}…", "Contacting {address}…"));
                });
            }
            Pairing::Code(v) => step = code_ui(ui, v),
            Pairing::Authenticating { verified, .. } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(trf!(
                        "Appairage avec {}…",
                        "Pairing with {}…",
                        verified.address
                    ));
                });
                ui.label(theme::muted(tr!(
                    "Le code est transformé en jeton (Argon2id) : quelques secondes. L'hôte \
                     coupe une authentification qui dure plus de 10 s.",
                    "The code is turned into a token (Argon2id): a few seconds. The host \
                     cuts an authentication that lasts more than 10 s."
                )));
            }
        }
    });
    step
}

fn code_ui(ui: &mut egui::Ui, v: &mut Verified) -> Option<Step> {
    let mut step = None;
    // Les hôtes récents ne donnent leur nom qu'après authentification : le probe renvoie
    // alors l'adresse, inutile de l'afficher deux fois.
    if v.host == v.address {
        ui.label(trf!("Hôte joint ({}).", "Host reached ({}).", v.address));
    } else {
        ui.label(trf!(
            "Hôte « {} » joint ({}).",
            "Host “{}” reached ({}).",
            v.host,
            v.address
        ));
    }
    ui.label(tr!(
        "Vérifie que cette empreinte est identique à celle affichée sur l'hôte :",
        "Check that this fingerprint matches the one shown on the host:"
    ));
    egui::Frame::new()
        .fill(theme::BG_DEEP)
        .stroke(Stroke::new(1.0, theme::ACCENT_2))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(&v.fingerprint)
                    .monospace()
                    .color(theme::ACCENT_2),
            );
        });
    ui.label(tr!(
        "Nom de cet hôte sur le téléphone :",
        "Name of this host on the phone:"
    ));
    ui.add(
        egui::TextEdit::singleline(&mut v.name)
            .hint_text(tr!(
                "vide : nom donné par l'hôte",
                "empty: name given by the host"
            ))
            .desired_width(f32::INFINITY),
    );
    ui.label(tr!("Code de connexion :", "Access code:"));
    let edit = ui.add(
        egui::TextEdit::singleline(&mut v.code)
            .hint_text("XXXX-XXXX-XXXX-XXXX")
            .font(egui::TextStyle::Monospace)
            .desired_width(f32::INFINITY),
    );
    ui.checkbox(
        &mut v.compared,
        tr!(
            "J'ai comparé l'empreinte : elle est identique à celle de l'hôte",
            "I compared the fingerprint: it matches the host's"
        ),
    );
    let complete = mcsm_core::remote::normalize_code(&v.code).len() == 16 && v.compared;
    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if let Some(e) = &v.error {
        ui.label(RichText::new(e.as_str()).color(theme::ERR).small());
    }
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(complete, theme::primary(tr!("Appairer", "Pair")))
            .clicked()
            || (enter && complete)
        {
            step = Some(Step::Pair);
        }
        if ui
            .add(theme::button(tr!("Changer d'adresse", "Change address")))
            .clicked()
        {
            step = Some(Step::Retry);
        }
        if ui.add(theme::danger(tr!("Annuler", "Cancel"))).clicked() {
            step = Some(Step::Cancel);
        }
    });
    step
}

/// Passe à l'étape suivante. Renvoie le nouvel état et le profil s'il vient d'être appairé.
fn advance(
    ctx: &egui::Context,
    pairing: Option<Pairing>,
    step: Option<Step>,
) -> (Option<Pairing>, Option<Profile>) {
    let Some(pairing) = pairing else {
        return (None, None);
    };
    match (pairing, step) {
        (_, Some(Step::Cancel)) => (None, None),
        (Pairing::Address { address, .. }, Some(Step::Probe)) => {
            let target = address.trim().to_owned();
            let task = Task::spawn(ctx, move || {
                Client::probe(&target).map_err(|e| e.to_string())
            });
            (Some(Pairing::Probing { address, task }), None)
        }
        (Pairing::Probing { address, mut task }, _) => match task.take() {
            Some(Ok((host, fingerprint))) => (
                Some(Pairing::Code(Verified {
                    address: address.trim().to_owned(),
                    host,
                    fingerprint,
                    name: String::new(),
                    code: String::new(),
                    compared: false,
                    error: None,
                })),
                None,
            ),
            Some(Err(error)) => (
                Some(Pairing::Address {
                    address,
                    error: Some(error),
                }),
                None,
            ),
            None => (Some(Pairing::Probing { address, task }), None),
        },
        (Pairing::Code(v), Some(Step::Retry)) => (
            Some(Pairing::Address {
                address: v.address,
                error: None,
            }),
            None,
        ),
        (Pairing::Code(v), Some(Step::Pair)) => {
            let (name, address, code, fp) = (
                v.name.clone(),
                v.address.clone(),
                v.code.clone(),
                v.fingerprint.clone(),
            );
            let task = Task::spawn(ctx, move || {
                Client::pair(&name, &address, &code, Some(&fp)).map_err(|e| e.to_string())
            });
            (Some(Pairing::Authenticating { verified: v, task }), None)
        }
        (
            Pairing::Authenticating {
                mut verified,
                mut task,
            },
            _,
        ) => match task.take() {
            Some(Ok(profile)) => (None, Some(profile)),
            Some(Err(error)) => {
                verified.error = Some(error);
                (Some(Pairing::Code(verified)), None)
            }
            None => (Some(Pairing::Authenticating { verified, task }), None),
        },
        (other, _) => (Some(other), None),
    }
}

/// Exemple d'adresse affiché dans le champ vide.
const fn address_hint(lang: mcsm_core::i18n::Lang) -> &'static str {
    mcsm_core::i18n::choose(
        lang,
        "192.168.1.20 ou 192.168.1.20:47820",
        "192.168.1.20 or 192.168.1.20:47820",
    )
}

#[cfg(test)]
mod tests {
    use super::address_hint;
    use mcsm_core::i18n::Lang;

    #[test]
    fn the_address_example_is_in_the_interface_language() {
        assert_eq!(address_hint(Lang::En), "192.168.1.20 or 192.168.1.20:47820");
        assert_eq!(address_hint(Lang::Fr), "192.168.1.20 ou 192.168.1.20:47820");
    }
}
