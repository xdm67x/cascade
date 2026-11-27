//! Cascade core: domain model, SQLite persistence, DAG engine, git worktrees,
//! configuration, translations and the agent orchestrator.
//!
//! This crate is UI-agnostic (no GPUI dependency) so it can be unit tested and
//! reused by tools. The GPUI application lives in `cascade-app`.

pub mod agent_status;
pub mod agents;
pub mod config;
pub mod dag;
pub mod db;
pub mod i18n;
pub mod markdown;
pub mod models;
pub mod orchestrator;
pub mod pull_requests;
pub mod theme;
pub mod worktrees;

pub use agents::model_catalog::{list_models, CatalogSource, ModelCatalog, ModelOption};
pub use agent_status::{
    harness_slots, merge_changed_files, orchestrator_progress, phase_position, AgentBoard,
    AgentProgress, AgentState, HarnessSlot, OrchestratorProgress, OrchestratorTask, ALL_PHASES,
    HARNESS_SLOTS,
};
pub use config::{AgentModels, AppConfig, AppPaths, ConfigManager, Harness};
pub use db::Database;
pub use markdown::{Block, BlockKind, Document};
pub use models::*;
