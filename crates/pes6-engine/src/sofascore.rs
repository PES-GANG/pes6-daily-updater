//! Assisted SofaScore JSON importer (user-provided JSON from their own browser).
//! Parses `/api/v1/team/{id}/players` and optional `/api/v1/event/{id}/lineups`
//! into a standard `SquadSnapshot` + optional captain name, persisted locally per club.

use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use chrono::{Datelike, DateTime, Utc};
use fl_sources::model::{SquadMember, SquadSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::paths::app_data_dir;

/// Persisted user-imported SofaScore snapshot for a single PES 6 club.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SofaScoreClubImport {
    pub team_id: i64,
    pub snapshot: SquadSnapshot,
    pub captain: Option<String>,
}

/// Extract numeric SofaScore team ID from a URL like
/// `https://www.sofascore.com/team/football/lota-schwager/225921` or raw `225921`.
pub fn parse_sofascore_team_id(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        return (n > 0).then_some(n);
    }
    // Strip query/fragment and find the last numeric path segment
    let no_frag = s.split('#').next().unwrap_or(s);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    for seg in no_query.split('/').rev() {
        if let Ok(n) = seg.parse::<i64>() {
            if n > 0 {
                return Some(n);
            }
        }
    }
    None
}

/// Extract numeric SofaScore event/match ID from a URL like
/// `https://www.sofascore.com/football/match/...#id:12345678` or raw `12345678`.
pub fn parse_sofascore_event_id(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        return (n > 0).then_some(n);
    }
    if let Some(pos) = s.find("id:") {
        let digits: String = s[pos + 3..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(n) = digits.parse::<i64>() {
            if n > 0 {
                return Some(n);
            }
        }
    }
    parse_sofascore_team_id(s)
}

fn map_sofa_pos(pos: &str) -> &'static str {
    match pos.trim().to_ascii_uppercase().as_str() {
        "G" | "GK" => "GK",
        "D" | "DEF" | "DC" | "CB" | "DL" | "LB" | "DR" | "RB" => "DEF",
        "M" | "MID" | "DM" | "MC" | "CM" | "ML" | "LM" | "MR" | "RM" | "AM" => "MID",
        "F" | "FWD" | "ST" | "CF" | "LW" | "RW" | "SS" => "FWD",
        _ => "MID",
    }
}

fn map_sofa_detailed_pos(code: &str) -> Option<&'static str> {
    match code.trim().to_ascii_uppercase().as_str() {
        "GK" => Some("GK"),
        "DC" | "CB" => Some("CB"),
        "DL" | "LB" => Some("LB"),
        "DR" | "RB" => Some("RB"),
        "DM" | "CDM" => Some("CDM"),
        "MC" | "CM" => Some("CM"),
        "ML" | "LM" => Some("LM"),
        "MR" | "RM" => Some("RM"),
        "AM" | "CAM" => Some("CAM"),
        "LW" => Some("LW"),
        "RW" => Some("RW"),
        "SS" => Some("SS"),
        "ST" | "CF" => Some("ST"),
        _ => None,
    }
}

/// Parse SofaScore `/api/v1/team/{id}/players` JSON pasted by the user.
pub fn parse_sofascore_players_json(
    club_name: &str,
    team_id: i64,
    json_str: &str,
) -> Result<SquadSnapshot> {
    let root: Value = serde_json::from_str(json_str.trim())
        .context("El texto pegado no es un JSON válido de SofaScore")?;
    let players_arr = root
        .get("players")
        .and_then(|v| v.as_array())
        .context("No se encontró el campo \"players\" en el JSON de SofaScore")?;

    let now = Utc::now();
    let mut members = Vec::new();
    let mut seen_names = std::collections::HashSet::new();

    for item in players_arr {
        let p = item.get("player").unwrap_or(item);
        let Some(name) = p.get("name").and_then(|v| v.as_str()).map(str::trim) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let fold = fl_text::fold_text(name);
        if !seen_names.insert(fold) {
            continue;
        }

        let pos_raw = p.get("position").and_then(|v| v.as_str()).unwrap_or("M");
        let position = map_sofa_pos(pos_raw).to_owned();

        let mut extra_positions: Vec<String> = Vec::new();
        if let Some(arr) = p.get("positionsDetailed").and_then(|v| v.as_array()) {
            for v in arr {
                if let Some(code) = v.as_str().and_then(map_sofa_detailed_pos) {
                    if !extra_positions.iter().any(|e| e == code) {
                        extra_positions.push(code.to_owned());
                    }
                }
            }
        }

        let shirt_number = p
            .get("shirtNumber")
            .and_then(|v| v.as_u64())
            .or_else(|| {
                p.get("jerseyNumber")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.trim().parse::<u64>().ok())
            })
            .map(|n| n as u32)
            .filter(|&n| (1..=99).contains(&n));

        let height_cm = p
            .get("height")
            .and_then(|v| v.as_i64())
            .map(|h| h as u16)
            .filter(|&h| (150..=215).contains(&h));

        let age = p
            .get("dateOfBirthTimestamp")
            .and_then(|v| v.as_i64())
            .and_then(|ts| DateTime::<Utc>::from_timestamp(ts, 0))
            .map(|dob| {
                let mut a = now.year() - dob.year();
                if (now.month(), now.day()) < (dob.month(), dob.day()) {
                    a -= 1;
                }
                a.clamp(15, 48) as u32
            })
            .unwrap_or(0);

        let nationality = p
            .get("country")
            .and_then(|c| {
                c.get("name")
                    .and_then(|v| v.as_str())
                    .or_else(|| c.get("alpha2").and_then(|v| v.as_str()))
            })
            .unwrap_or("")
            .to_owned();

        let transfer_value = p
            .get("proposedMarketValueRaw")
            .and_then(|v| v.get("value"))
            .and_then(|v| v.as_i64())
            .or_else(|| p.get("proposedMarketValue").and_then(|v| v.as_i64()))
            .unwrap_or(0);

        let player_id_sofa = p.get("id").and_then(|v| v.as_i64());

        members.push(SquadMember {
            player_name: name.to_owned(),
            player_id_fotmob: player_id_sofa,
            position,
            extra_positions,
            shirt_number,
            age,
            height_cm,
            nationality,
            transfer_value,
            rating_x100: None,
            goals: 0,
            assists: 0,
            ycards: 0,
            rcards: 0,
        });
    }

    if members.is_empty() {
        bail!("El JSON de SofaScore no contiene jugadores válidos");
    }

    Ok(SquadSnapshot {
        club_name: club_name.to_owned(),
        team_id_fotmob: -team_id.abs(),
        members,
        source_url: format!("https://www.sofascore.com/team/football/-/{team_id}"),
        complete: true,
        primary_league_id: None,
        formation: None,
        formation_source_url: String::new(),
        last_starters: Vec::new(),
    })
}

/// Parse optional SofaScore `/api/v1/event/{id}/lineups` JSON and apply formation,
/// Starting XI (`last_starters`), and captain to `snap`.
/// Returns `(formation, starters_count, captain_name)`.
pub fn apply_sofascore_lineups_json(
    snap: &mut SquadSnapshot,
    json_str: &str,
) -> Result<(Option<String>, usize, Option<String>)> {
    let root: Value = serde_json::from_str(json_str.trim())
        .context("El texto de alineaciones no es un JSON válido de SofaScore")?;

    let member_folds: std::collections::HashSet<String> = snap
        .members
        .iter()
        .map(|m| fl_text::fold_text(&m.player_name))
        .collect();

    // Pick whichever side ("home" or "away") shares the most players with our squad
    let mut best_side: Option<&Value> = None;
    let mut best_overlap = 0usize;
    for side_key in ["home", "away"] {
        let Some(side) = root.get(side_key) else {
            continue;
        };
        let overlap = side
            .get("players")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|p| p.get("player")?.get("name")?.as_str())
                    .filter(|n| member_folds.contains(&fl_text::fold_text(n)))
                    .count()
            })
            .unwrap_or(0);
        if overlap >= best_overlap {
            best_overlap = overlap;
            best_side = Some(side);
        }
    }

    let Some(side) = best_side else {
        bail!("No se encontraron bloques \"home\" o \"away\" en el JSON de alineaciones");
    };

    let formation = side
        .get("formation")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let mut starters = Vec::new();
    let mut captain = None;
    if let Some(arr) = side.get("players").and_then(|v| v.as_array()) {
        for entry in arr {
            let is_sub = entry
                .get("substitute")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let is_cap = entry
                .get("captain")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if let Some(name) = entry
                .get("player")
                .and_then(|p| p.get("name"))
                .and_then(|v| v.as_str())
            {
                if !is_sub {
                    starters.push(name.trim().to_owned());
                }
                if is_cap {
                    captain = Some(name.trim().to_owned());
                }
            }
        }
    }

    let starters_count = starters.len();
    if formation.is_some() {
        snap.formation = formation.clone();
    }
    if !starters.is_empty() {
        snap.last_starters = starters;
    }

    Ok((formation, starters_count, captain))
}

fn sofascore_imports_path() -> std::path::PathBuf {
    app_data_dir().join("sofascore_imports.json")
}

/// Load persisted SofaScore club imports (`lowercase_club_name -> SofaScoreClubImport`).
pub fn load_sofascore_imports() -> HashMap<String, SofaScoreClubImport> {
    let path = sofascore_imports_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return HashMap::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

/// Persist SofaScore club imports (`lowercase_club_name -> SofaScoreClubImport`).
pub fn save_sofascore_imports(map: &HashMap<String, SofaScoreClubImport>) {
    let path = sofascore_imports_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(map) {
        let _ = std::fs::write(&path, json);
    }
}
