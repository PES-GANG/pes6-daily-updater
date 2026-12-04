//! Persisted PES 6 club → Sofascore team id links (auto-found or pasted by the user).

use std::collections::HashMap;
use std::path::PathBuf;

use crate::paths::app_data_dir;

fn path() -> PathBuf {
    app_data_dir().join("sofascore_teams.json")
}

/// `lowercase PES 6 club name -> Sofascore team id`.
pub fn load_sofascore_teams() -> HashMap<String, i64> {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_sofascore_teams(map: &HashMap<String, i64>) {
    let p = path();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(map) {
        let _ = std::fs::write(&p, json);
    }
}

pub use fl_sources::sofascore_lineups::parse_team_url as parse_sofascore_team_url;
