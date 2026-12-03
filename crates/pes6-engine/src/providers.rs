//! Ranked fallback data providers following the recommended priority:
//!   1. FotMob (primary — handled by `fl-sources`)
//!   2. API-Football (official API with user's free key, 24h disk cache, 3-to-5 match modal formation)
//!   3. ESPN (keyless stable JSON API covering chi.1, South America & major European leagues, 12h cache)

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration as StdDuration;

use fl_sources::http::{HttpClient, Request, RetryPolicy};
use fl_sources::model::{SquadMember, SquadSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::paths::cache_dir;

const ESPN_LEAGUES: [&str; 11] = [
    "chi.1",
    "arg.1",
    "bra.1",
    "eng.1",
    "esp.1",
    "ita.1",
    "ger.1",
    "fra.1",
    "ned.1",
    "por.1",
    "conmebol.libertadores",
];

/// Given formations ordered from most recent to oldest (typically 3 to 5 matches),
/// return the most frequent formation (ties broken in favor of the most recent).
pub fn choose_modal_formation(formations: &[String]) -> Option<String> {
    if formations.is_empty() {
        return None;
    }
    let mut counts: HashMap<&str, (usize, usize)> = HashMap::new(); // form -> (count, first_seen_idx)
    for (idx, f) in formations.iter().enumerate() {
        let key = f.trim();
        if key.is_empty() {
            continue;
        }
        counts
            .entry(key)
            .and_modify(|(c, _)| *c += 1)
            .or_insert((1, idx));
    }
    counts
        .into_iter()
        .max_by(|(_, (c1, i1)), (_, (c2, i2))| c1.cmp(c2).then_with(|| i2.cmp(i1)))
        .map(|(f, _)| f.to_owned())
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ===========================================================================
// #2 API-Football (v3.football.api-sports.io) — official key + 24h disk cache
// ===========================================================================

#[derive(Serialize, Deserialize)]
struct CachedSnapshot {
    snapshot: SquadSnapshot,
    provider_label: String,
}

fn apifootball_cache_path(club_name: &str) -> PathBuf {
    let slug = fl_text::fold_text(club_name).replace(' ', "_");
    cache_dir().join("apifootball").join(format!("{slug}.json"))
}

fn read_cached_snapshot(path: &PathBuf, ttl: StdDuration) -> Option<(SquadSnapshot, String)> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    if modified.elapsed().unwrap_or(ttl) >= ttl {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let cached: CachedSnapshot = serde_json::from_str(&text).ok()?;
    Some((cached.snapshot, cached.provider_label))
}

fn write_cached_snapshot(path: &PathBuf, snapshot: &SquadSnapshot, provider_label: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = CachedSnapshot {
        snapshot: snapshot.clone(),
        provider_label: provider_label.to_owned(),
    };
    if let Ok(json) = serde_json::to_string(&payload) {
        let _ = std::fs::write(path, json);
    }
}

/// Fetch a club's squad and 3-to-5 match modal formation from API-Football (`v3.football.api-sports.io`).
/// Responses are cached for 24 hours on disk to stay well within the 100 requests/day free tier.
pub async fn fetch_apifootball_club(
    http: &HttpClient,
    api_key: &str,
    club_name: &str,
    club_index: usize,
    fetch_formation: bool,
) -> Option<(SquadSnapshot, String)> {
    let key = api_key.trim();
    if key.is_empty() {
        return None;
    }
    let cpath = apifootball_cache_path(club_name);
    if let Some(cached) = read_cached_snapshot(&cpath, StdDuration::from_secs(24 * 3600)) {
        return Some(cached);
    }

    let headers = [
        ("x-apisports-key", key),
        ("Accept", "application/json"),
    ];

    // 1. Search team by name (1 API call)
    let search_url = format!(
        "https://v3.football.api-sports.io/teams?search={}",
        urlencode(club_name)
    );
    let resp = http
        .get_ok(&Request::get(&search_url).headers(headers), &RetryPolicy::NONE)
        .await
        .ok()?;
    let val: Value = resp.json().ok()?;
    let teams = val.get("response").and_then(Value::as_array)?;
    let target_clean = fl_text::clean_club_name(club_name);

    let best_team = teams
        .iter()
        .filter_map(|entry| {
            let team = entry.get("team")?;
            let id = team.get("id")?.as_i64()?;
            let name = team.get("name")?.as_str()?;
            let clean = fl_text::clean_club_name(name);
            let score = fl_text::fuzz::token_set_ratio(&target_clean, &clean);
            Some((id, name.to_owned(), score))
        })
        .max_by(|a, b| a.2.total_cmp(&b.2))
        .filter(|(_, _, score)| *score >= 82.0)?;

    let (team_id, resolved_name, _) = best_team;

    // 2. Fetch squad with shirt numbers, ages, positions (1 API call)
    let squad_url = format!("https://v3.football.api-sports.io/players/squads?team={team_id}");
    let sq_resp = http
        .get_ok(&Request::get(&squad_url).headers(headers), &RetryPolicy::NONE)
        .await
        .ok()?;
    let sq_val: Value = sq_resp.json().ok()?;
    let players_arr = sq_val
        .get("response")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("players"))
        .and_then(Value::as_array)?;

    let mut members = Vec::new();
    for p in players_arr {
        let Some(name) = p.get("name").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let age = p.get("age").and_then(Value::as_u64).unwrap_or(0) as u32;
        let shirt = p
            .get("number")
            .and_then(Value::as_u64)
            .map(|n| n as u32)
            .filter(|&n| (1..=99).contains(&n));
        let pos = match p
            .get("position")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "goalkeeper" => "GK",
            "defender" => "CB",
            "midfielder" => "CM",
            "attacker" => "CF",
            _ => "",
        }
        .to_owned();
        members.push(SquadMember {
            player_name: name.to_owned(),
            player_id_fotmob: None,
            position: pos,
            nationality: String::new(),
            age,
            shirt_number: shirt,
            ..SquadMember::default()
        });
    }
    if members.len() < 5 {
        return None;
    }

    // 3. Optional: check last 3 finished matches to get the modal formation (avoids cup rotation)
    let mut modal_formation: Option<String> = None;
    if fetch_formation {
        let fix_url =
            format!("https://v3.football.api-sports.io/fixtures?team={team_id}&last=3&status=FT");
        if let Ok(fr) = http
            .get_ok(&Request::get(&fix_url).headers(headers), &RetryPolicy::NONE)
            .await
        {
            if let Ok(fv) = fr.json() {
                let mut forms = Vec::new();
                if let Some(fixtures) = fv.get("response").and_then(Value::as_array) {
                    for fx in fixtures.iter().take(3) {
                        if let Some(fid) = fx
                            .get("fixture")
                            .and_then(|f| f.get("id"))
                            .and_then(Value::as_i64)
                        {
                            let lu_url = format!(
                                "https://v3.football.api-sports.io/fixtures/lineups?fixture={fid}&team={team_id}"
                            );
                            if let Ok(lr) = http
                                .get_ok(&Request::get(&lu_url).headers(headers), &RetryPolicy::NONE)
                                .await
                            {
                                if let Ok(lv) = lr.json() {
                                    if let Some(fstr) = lv
                                        .get("response")
                                        .and_then(Value::as_array)
                                        .and_then(|a| a.first())
                                        .and_then(|x| x.get("formation"))
                                        .and_then(Value::as_str)
                                    {
                                        if !fstr.trim().is_empty() {
                                            forms.push(fstr.trim().to_owned());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                modal_formation = choose_modal_formation(&forms);
            }
        }
    }

    let snap = SquadSnapshot {
        club_name: club_name.to_owned(),
        team_id_fotmob: -(club_index as i64 + 10_000),
        members,
        source_url: squad_url,
        complete: true,
        primary_league_id: None,
        formation: modal_formation,
        formation_source_url: String::new(),
        last_starters: Vec::new(),
        club_tier_ovr: None,
    };
    let label = format!("API-Football ({resolved_name})");
    write_cached_snapshot(&cpath, &snap, &label);
    Some((snap, label))
}

// ===========================================================================
// #3 ESPN (site.api.espn.com) — keyless stable JSON + 12h disk cache
// ===========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EspnTeamEntry {
    pub league: String,
    pub espn_id: String,
    pub name: String,
}

fn espn_index_cache_path() -> PathBuf {
    cache_dir().join("espn").join("teams_index.json")
}

fn espn_roster_cache_path(league: &str, espn_id: &str) -> PathBuf {
    cache_dir()
        .join("espn")
        .join(format!("{league}_{espn_id}.json"))
}

/// Load or fetch ESPN's team catalog across chi.1, South America, and major European leagues (cached 7 days).
pub async fn load_espn_catalog(http: &HttpClient) -> Vec<EspnTeamEntry> {
    let path = espn_index_cache_path();
    let ttl = StdDuration::from_secs(7 * 24 * 3600);
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.modified().ok().is_some_and(|m| m.elapsed().unwrap_or(ttl) < ttl) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(entries) = serde_json::from_str::<Vec<EspnTeamEntry>>(&text) {
                    if !entries.is_empty() {
                        return entries;
                    }
                }
            }
        }
    }

    let mut all = Vec::new();
    for league in ESPN_LEAGUES {
        let url = format!("https://site.api.espn.com/apis/site/v2/sports/soccer/{league}/teams");
        let Ok(resp) = http.get_ok(&Request::get(&url), &RetryPolicy::NONE).await else {
            continue;
        };
        let Ok(val) = resp.json() else {
            continue;
        };
        let Some(teams) = val
            .get("sports")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|s| s.get("leagues"))
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|l| l.get("teams"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for item in teams {
            if let Some(t) = item.get("team") {
                let id = t.get("id").and_then(Value::as_str).unwrap_or("");
                let name = t.get("displayName").and_then(Value::as_str).unwrap_or("");
                if !id.is_empty() && !name.is_empty() {
                    all.push(EspnTeamEntry {
                        league: league.to_owned(),
                        espn_id: id.to_owned(),
                        name: name.to_owned(),
                    });
                }
            }
        }
    }

    if !all.is_empty() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string(&all) {
            let _ = std::fs::write(&path, json);
        }
    }
    all
}

/// Fetch a club's roster from ESPN (chi.1, arg.1, bra.1, major European leagues), cached 12 hours.
pub async fn fetch_espn_club(
    http: &HttpClient,
    espn_catalog: &[EspnTeamEntry],
    club_name: &str,
    club_index: usize,
) -> Option<(SquadSnapshot, String)> {
    let target_clean = fl_text::clean_club_name(club_name);
    let matched = espn_catalog
        .iter()
        .map(|e| {
            let score = fl_text::fuzz::token_set_ratio(&target_clean, &fl_text::clean_club_name(&e.name));
            (e, score)
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .filter(|(_, score)| *score >= 86.0)?
        .0;

    let cpath = espn_roster_cache_path(&matched.league, &matched.espn_id);
    if let Some(cached) = read_cached_snapshot(&cpath, StdDuration::from_secs(12 * 3600)) {
        return Some(cached);
    }

    let url = format!(
        "https://site.api.espn.com/apis/site/v2/sports/soccer/{}/teams/{}/roster",
        matched.league, matched.espn_id
    );
    let resp = http.get_ok(&Request::get(&url), &RetryPolicy::NONE).await.ok()?;
    let val: Value = resp.json().ok()?;
    let athletes = val.get("athletes").and_then(Value::as_array)?;

    let mut members = Vec::new();
    for a in athletes {
        let Some(name) = a.get("fullName").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let age = a.get("age").and_then(Value::as_u64).unwrap_or(0) as u32;
        let shirt = a
            .get("jersey")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&n| (1..=99).contains(&n));
        let height_cm = a
            .get("height")
            .and_then(Value::as_f64)
            .map(|inches| (inches * 2.54).round() as u16)
            .filter(|&h| (148..=215).contains(&h));
        let nat = a
            .get("citizenship")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let pos = match a
            .get("position")
            .and_then(|p| p.get("abbreviation"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase()
            .as_str()
        {
            "G" | "GK" => "GK",
            "D" | "DF" => "CB",
            "M" | "MF" => "CM",
            "F" | "FW" => "CF",
            other => other,
        }
        .to_owned();

        members.push(SquadMember {
            player_name: name.to_owned(),
            player_id_fotmob: None,
            position: pos,
            nationality: nat,
            age,
            height_cm,
            shirt_number: shirt,
            ..SquadMember::default()
        });
    }
    if members.len() < 5 {
        return None;
    }

    let snap = SquadSnapshot {
        club_name: club_name.to_owned(),
        team_id_fotmob: -(club_index as i64 + 20_000),
        members,
        source_url: url,
        complete: true,
        primary_league_id: None,
        formation: None,
        formation_source_url: String::new(),
        last_starters: Vec::new(),
        club_tier_ovr: None,
    };
    let label = format!("ESPN {} ({})", matched.league, matched.name);
    write_cached_snapshot(&cpath, &snap, &label);
    Some((snap, label))
}
