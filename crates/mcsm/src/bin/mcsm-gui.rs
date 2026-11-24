//! Lanceur de l'interface sans console, pour les raccourcis Windows.
//!
//! `mcsm.exe` est une application console (CLI, serveur MCP stdio pour Claude) : lancée depuis
//! un raccourci, elle ouvrirait une fenêtre noire. Ce lanceur (sous-système « windows ») démarre
//! `mcsm gui` sans fenêtre console puis se termine. Sous Linux, il lance simplement `mcsm gui`.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::{Command, ExitCode};

fn mcsm_path() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    Some(dir.join(format!("mcsm{}", std::env::consts::EXE_SUFFIX)))
}

#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt as _;
    /// `CREATE_NO_WINDOW` : la console de `mcsm.exe` (et de ses Java) reste invisible.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
const fn hide_console(_cmd: &mut Command) {}

#[cfg(windows)]
fn report(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let wide = |s: &str| {
        s.encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    };
    let (body, title) = (wide(text), wide("MCSM"));
    // SAFETY: deux chaînes larges terminées par un zéro, vivantes pendant l'appel ; fenêtre
    // parente nulle.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            body.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
fn report(text: &str) {
    eprintln!("mcsm-gui : {text}");
}

fn main() -> ExitCode {
    let Some(mcsm) = mcsm_path().filter(|p| p.is_file()) else {
        report("mcsm introuvable à côté du lanceur : réinstallez MCSM.");
        return ExitCode::FAILURE;
    };
    let mut cmd = Command::new(&mcsm);
    cmd.arg("gui").args(std::env::args_os().skip(1));
    hide_console(&mut cmd);
    match cmd.spawn() {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            report(&format!("Impossible de lancer {} : {e}", mcsm.display()));
            ExitCode::FAILURE
        }
    }
}
