//! Composants communs aux deux interfaces. Le client gère les requêtes en arrière-plan.

mod action_log;
pub use action_log::ActionLog;
mod crash;
pub use crash::{CrashAction, CrashPanel, Section as CrashSection};
mod files;
pub use files::Files;
mod task;
mod updates;
pub use updates::Updates;
mod players;
pub use players::Players;
pub use task::Task;

#[cfg(any(test, feature = "ui-tests"))]
pub mod ui_test;

#[cfg(test)]
mod ui_tests;
