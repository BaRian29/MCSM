//! Sous Windows : icône, informations de version et manifeste intégrés aux exécutables.

use std::fmt::Write as _;
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=windows/mcsm.ico");
    println!("cargo:rerun-if-changed=windows/mcsm.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR")?;
    let out = std::env::var("OUT_DIR")?;
    let version = std::env::var("CARGO_PKG_VERSION")?;
    // « 0.9.9 » → 0,9,9,0 (les suffixes de préversion sont ignorés).
    let numbers: Vec<u16> = version
        .split(['.', '-', '+'])
        .take(3)
        .map(|n| n.parse().unwrap_or(0))
        .chain(std::iter::repeat(0))
        .take(4)
        .collect();
    let comma = numbers
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",");
    // Barres obliques : acceptées par `rc.exe` comme par `windres`, sans échappement.
    let path = |rel: &str| {
        Path::new(&dir)
            .join(rel)
            .display()
            .to_string()
            .replace('\\', "/")
    };
    let mut rc = String::new();
    writeln!(rc, "1 ICON \"{}\"", path("windows/mcsm.ico"))?;
    // 24 = RT_MANIFEST, 1 = manifeste de l'exécutable.
    writeln!(rc, "1 24 \"{}\"", path("windows/mcsm.manifest"))?;
    writeln!(rc, "1 VERSIONINFO")?;
    writeln!(rc, "FILEVERSION {comma}\nPRODUCTVERSION {comma}")?;
    writeln!(rc, "FILEOS 0x40004\nFILETYPE 0x1\nBEGIN")?;
    writeln!(
        rc,
        "  BLOCK \"StringFileInfo\"\n  BEGIN\n    BLOCK \"040C04B0\"\n    BEGIN"
    )?;
    for (key, value) in [
        ("CompanyName", "MCSM"),
        (
            "FileDescription",
            "MCSM - Minecraft & Hytale Server Manager",
        ),
        ("ProductName", "MCSM"),
        ("FileVersion", version.as_str()),
        ("ProductVersion", version.as_str()),
        ("LegalCopyright", "Licence MIT"),
    ] {
        writeln!(rc, "      VALUE \"{key}\", \"{value}\"")?;
    }
    writeln!(rc, "    END\n  END")?;
    writeln!(
        rc,
        "  BLOCK \"VarFileInfo\"\n  BEGIN\n    VALUE \"Translation\", 0x040C, 1200\n  END\nEND"
    )?;
    let file = Path::new(&out).join("mcsm.rc");
    std::fs::write(&file, rc)?;
    embed_resource::compile(&file, embed_resource::NONE)
        .manifest_required()
        .map_err(|e| e.to_string().into())
}
