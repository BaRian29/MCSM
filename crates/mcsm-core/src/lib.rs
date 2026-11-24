//! Cœur de MCSM (Minecraft Server Manager).
//!
//! - [`manager::Manager`] : registre des serveurs, processus, tâches de fond ;
//! - [`install`] / [`mrpack`] / [`modrinth`] : vanilla, Paper, Fabric, Forge, `NeoForge`, modpacks ;
//! - [`control`] : protocole JSON sur socket local, utilisé par la CLI et le serveur MCP de Claude ;
//! - [`platform`] : ce qui dépend du système (Linux, Windows).

pub mod ansi;
pub mod backup;
pub mod control;
pub mod error;
pub mod files;
pub mod fsutil;
pub mod http;
pub mod hytale;
pub mod install;
pub mod java;
pub mod jvmargs;
pub mod logparse;
pub mod manager;
pub mod metrics;
pub mod model;
pub mod modrinth;
pub mod mrpack;
pub mod paths;
pub mod platform;
pub mod properties;
pub mod registry;
pub mod remote;
pub mod sync;
pub mod topology;

pub use error::{Error, Result};
pub use manager::Manager;
pub use paths::Paths;
