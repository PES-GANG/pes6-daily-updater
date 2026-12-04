//! Standard Windows paths for PES 6 Option Files, backups, cache, and reports.

use std::path::{Path, PathBuf};

use chrono::Local;

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE").map(|u| PathBuf::from(u).join("AppData\\Local"))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("PES6DailyEdit")
}

pub fn cache_dir() -> PathBuf {
    app_data_dir().join("cache")
}

pub fn backups_dir() -> PathBuf {
    app_data_dir().join("backups")
}

pub fn reports_dir() -> PathBuf {
    app_data_dir().join("reports")
}

pub fn catalog_cache_path() -> PathBuf {
    cache_dir().join("fotmob_teams.json")
}

pub fn manual_ids_path() -> PathBuf {
    app_data_dir().join("manual_fotmob_ids.json")
}

pub fn settings_path() -> PathBuf {
    app_data_dir().join("settings.json")
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
/// Persisted app settings. Data sources are fixed (FotMob + Transfermarkt), so there is
/// nothing to choose anymore; old `api_football_key` / `enable_espn` keys in an existing
/// `settings.json` are ignored on load.
pub struct AppSettings {
    /// Last choice of "formación habitual" / "último partido".
    #[serde(default)]
    pub formation_mode: crate::config::FormationMode,
    /// Where new players go (safe slots or also 4784–4999 with ml5000).
    #[serde(default)]
    pub new_player_ids: crate::config::NewPlayerIds,
    /// PES6.exe used to check the ml5000 patch (chosen by the user or found near the OF).
    #[serde(default)]
    pub pes6_exe: Option<std::path::PathBuf>,
}

pub fn load_settings() -> AppSettings {
    std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_settings(settings: &AppSettings) {
    let path = settings_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        let _ = std::fs::write(&path, json);
    }
}

/// Load persisted manual FotMob IDs (`folded_club_name -> fotmob_id`).
pub fn load_manual_fotmob_ids() -> std::collections::HashMap<String, i64> {
    let path = manual_ids_path();
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Save manual FotMob IDs (`folded_club_name -> fotmob_id`) to `%LOCALAPPDATA%\PES6DailyEdit\manual_fotmob_ids.json`.
pub fn save_manual_fotmob_ids(map: &std::collections::HashMap<String, i64>) {
    let path = manual_ids_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(map) {
        let _ = std::fs::write(&path, json);
    }
}

/// Extract a positive FotMob team ID from either a raw number (`"9825"`)
/// or a FotMob team URL (`"https://www.fotmob.com/teams/9825/overview/arsenal"`).
pub fn parse_fotmob_id_input(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(id) = trimmed.parse::<i64>() {
        return (id > 0).then_some(id);
    }
    if let Some(after) = trimmed.split("/teams/").nth(1) {
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(id) = digits.parse::<i64>() {
            return (id > 0).then_some(id);
        }
    }
    None
}

/// Auto-detect `KONAMI-WIN32PES6OPT` in standard PES 6 Documents save folders.
pub fn discover_option_files() -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) else {
        return found;
    };
    let docs_candidates = [
        profile.join("Documents"),
        profile.join("OneDrive").join("Documents"),
        profile.join("OneDrive").join("Documentos"),
        profile.join("Documentos"),
    ];
    let subpaths = [
        "PECH26\\Pro Evolution Soccer 6\\save\\folder1\\KONAMI-WIN32PES6OPT",
        "KONAMI\\Pro Evolution Soccer 6\\save\\folder1\\KONAMI-WIN32PES6OPT",
        "KONAMI\\Pro Evolution Soccer 6\\save\\folder2\\KONAMI-WIN32PES6OPT",
        "KONAMI\\Winning Eleven Pro Evolution Soccer 2007\\save\\folder1\\KONAMI-WIN32WEXUOPT",
    ];
    for doc in &docs_candidates {
        for rel in &subpaths {
            let candidate = doc.join(rel);
            if candidate.is_file() && !found.contains(&candidate) {
                found.push(candidate);
            }
        }
        // Also scan any custom patch folder under Documents\KONAMI\*\save\folder1\KONAMI-WIN32PES6OPT
        let konami_dir = doc.join("KONAMI");
        if let Ok(entries) = std::fs::read_dir(&konami_dir) {
            for entry in entries.flatten() {
                let candidate = entry
                    .path()
                    .join("save")
                    .join("folder1")
                    .join("KONAMI-WIN32PES6OPT");
                if candidate.is_file() && !found.contains(&candidate) {
                    found.push(candidate);
                }
            }
        }
    }
    found
}

/// Create a timestamped backup copy of `save_path` in `%LOCALAPPDATA%\PES6DailyEdit\backups\`.
pub fn create_backup(save_path: &Path) -> std::io::Result<PathBuf> {
    let dir = backups_dir();
    std::fs::create_dir_all(&dir)?;
    let ts = Local::now().format("%Y%m%d_%H%M%S");
    let stem = save_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("KONAMI-WIN32PES6OPT");
    let dest = dir.join(format!("{stem}.{ts}.bak"));
    std::fs::copy(save_path, &dest)?;
    Ok(dest)
}

/// Write a text report into `%LOCALAPPDATA%\PES6DailyEdit\reports\`.
pub fn save_report(text: &str) -> std::io::Result<PathBuf> {
    let dir = reports_dir();
    std::fs::create_dir_all(&dir)?;
    let ts = Local::now().format("%Y%m%d_%H%M%S");
    let dest = dir.join(format!("report_{ts}.txt"));
    std::fs::write(&dest, text)?;
    Ok(dest)
}
