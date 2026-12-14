//! Cœur de MCSM (Minecraft Server Manager).
//!
//! - [`manager::Manager`] : registre des serveurs, processus, tâches de fond ;
//! - [`install`] / [`mrpack`] / [`modrinth`] : vanilla, Paper, Fabric, Forge, `NeoForge`, modpacks ;
//! - [`control`] : protocole JSON sur socket Unix, utilisé par la CLI et le serveur MCP de Claude.

pub mod adoptium;
pub mod ansi;
pub mod archive;
pub mod audit;
pub mod backup;
pub mod console;
pub mod control;
pub mod crash;
pub mod error;
pub mod files;
pub mod fsutil;
pub mod horizon;
pub mod horizon_mods;
pub mod http;
pub mod hytale;
pub mod i18n;
pub mod install;
pub mod java;
pub mod jvmargs;
pub mod logparse;
pub mod manager;
pub mod metrics;
pub mod mod_updates;
pub mod model;
pub mod modrinth;
pub mod mrpack;
pub mod nbt;
pub mod paths;
pub mod players;
pub mod properties;
pub mod registry;
pub mod remote;
pub mod schedule;
pub mod sync;
mod timestamp;
pub mod topology;
pub mod transfer;

pub use error::{Error, Result};
pub use i18n::Lang;
pub use manager::Manager;
pub use paths::Paths;
pub(crate) use timestamp::TimestampFormat;
