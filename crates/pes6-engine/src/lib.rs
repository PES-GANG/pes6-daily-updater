//! PES 6 Daily Edit engine: club/player matching, live FotMob scraping, and Option File updates.

pub mod ai_import;
pub mod config;
pub mod flashscore;
pub mod matcher;
pub mod paths;
pub mod pipeline;
pub mod transfermarkt;

pub mod exe_patch;
pub use config::{ClubPreviewSnapshot, FormationMode, NewPlayerIds, ProgressEvent, RunReport, UpdateOptions};
pub use paths::{
    AppSettings, app_data_dir, backups_dir, discover_option_files, load_manual_fotmob_ids,
    load_settings, parse_fotmob_id_input, reports_dir, save_manual_fotmob_ids, save_settings,
};
pub use flashscore::{load_flashscore_teams, parse_flashscore_team_url, save_flashscore_teams};
pub use pipeline::{FotmobMatchPreview, ProgressCallback, preview_fotmob_matches, run_update};
pub use transfermarkt::{
    TransfermarktClubRef, fetch_transfermarkt_club,
    load_transfermarkt_clubs, parse_transfermarkt_club_url,
    save_transfermarkt_clubs,
};
