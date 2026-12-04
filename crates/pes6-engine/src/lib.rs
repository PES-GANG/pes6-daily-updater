//! PES 6 Daily Edit engine: club/player matching, live FotMob scraping, and Option File updates.

pub mod config;
pub mod flashscore;
pub mod matcher;
pub mod paths;
pub mod pipeline;
pub mod sofascore;
pub mod transfermarkt;

pub mod exe_patch;
pub use config::{ClubPreviewSnapshot, FormationMode, NewPlayerIds, ProgressEvent, RunReport, UpdateOptions};
pub use paths::{
    AppSettings, app_data_dir, backups_dir, discover_option_files, load_manual_fotmob_ids,
    load_settings, parse_fotmob_id_input, reports_dir, save_manual_fotmob_ids, save_settings,
};
pub use flashscore::{load_flashscore_teams, parse_flashscore_team_url, save_flashscore_teams};
pub use sofascore::{load_sofascore_teams, parse_sofascore_team_url, save_sofascore_teams};
pub use pipeline::{FotmobMatchPreview, ProgressCallback, preview_fotmob_matches, run_update};
pub use transfermarkt::{
    TransfermarktClubRef, fetch_transfermarkt_club, fetch_transfermarkt_league_clubs,
    load_transfermarkt_clubs, match_tm_league_to_pes6, parse_transfermarkt_club_url,
    save_transfermarkt_clubs,
};
