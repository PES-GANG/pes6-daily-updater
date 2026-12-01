//! Standard Windows paths for PES 6 Option Files, backups, cache, and reports.

use std::path::{Path, PathBuf};

use chrono::Local;

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|u| PathBuf::from(u).join("AppData\\Local")))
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
