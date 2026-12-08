//! Rust port of the deterministic core of UnipusAI-Helper.
//!
//! The desktop Qt Quick shell, Selenium WebDriver automation, Whisper audio
//! stack and Android application stay in their existing layers. This crate
//! owns the business rules and data formats that can be migrated without
//! changing the external contract.

pub mod accuracy;
pub mod answer_api;
pub mod bridge;
pub mod browser;
pub mod config;
pub mod json_util;
pub mod py_random;
pub mod record_skip;
pub mod runtime;
pub mod task_grading;
pub mod text_match;
pub mod update_check;

pub use bridge::{dispatch, dispatch_json};
