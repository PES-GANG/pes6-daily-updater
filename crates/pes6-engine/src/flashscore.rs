//! Persisted PES 6 club → Flashscore team links (auto-found or pasted by the user).

use std::collections::HashMap;
use std::path::PathBuf;

use crate::paths::app_data_dir;

fn path() -> PathBuf {
    app_data_dir().join("flashscore_teams.json")
}

/// `lowercase PES 6 club name -> "<team id>|<slug>"` (empty string = unlinked by hand).
pub fn load_flashscore_teams() -> HashMap<String, String> {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_flashscore_teams(map: &HashMap<String, String>) {
    let p = path();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(map) {
        let _ = std::fs::write(&p, json);
    }
}

/// A Flashscore team URL (`https://www.flashscore.com/team/colo-colo/th4HPIws/`) as
/// the stored link, `None` for anything else.
pub fn parse_flashscore_team_url(raw: &str) -> Option<String> {
    fl_sources::flashscore_lineups::parse_team_url(raw).map(|t| t.link())
}
