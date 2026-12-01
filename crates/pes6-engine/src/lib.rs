//! PES 6 Daily Edit engine: club/player matching, live FotMob scraping, and Option File updates.

pub mod config;
pub mod matcher;
pub mod paths;
pub mod pipeline;
pub mod providers;
pub mod sofascore;
pub mod transfermarkt;

pub use config::{ClubPreviewSnapshot, ProgressEvent, RunReport, UpdateOptions};
pub use paths::{
    AppSettings, app_data_dir, backups_dir, discover_option_files, load_manual_fotmob_ids,
    load_settings, parse_fotmob_id_input, reports_dir, save_manual_fotmob_ids, save_settings,
};
pub use pipeline::{FotmobMatchPreview, ProgressCallback, preview_fotmob_matches, run_update};
pub use sofascore::{
    SofaScoreClubImport, apply_sofascore_lineups_json, load_sofascore_imports,
    parse_sofascore_event_id, parse_sofascore_players_json, parse_sofascore_team_id,
    save_sofascore_imports,
};
pub use transfermarkt::{
    TransfermarktClubRef, fetch_transfermarkt_club, load_transfermarkt_clubs,
    parse_transfermarkt_club_url, save_transfermarkt_clubs,
};
