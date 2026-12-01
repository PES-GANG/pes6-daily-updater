//! PES 6 Daily Edit engine: club/player matching, live FotMob scraping, and Option File updates.

pub mod config;
pub mod fallback_sources;
pub mod matcher;
pub mod paths;
pub mod pipeline;

pub use config::{ProgressEvent, RunReport, UpdateOptions};
pub use fallback_sources::FallbackSource;
pub use paths::{app_data_dir, backups_dir, discover_option_files, reports_dir};
pub use pipeline::{ProgressCallback, preview_fotmob_matches, run_update};
