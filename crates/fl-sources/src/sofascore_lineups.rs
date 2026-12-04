//! Sofascore as a global third source for a club's recent formation and Starting XI.
//!
//! Used when FotMob/Transfermarkt have no lineups for the club's last matches
//! (lower divisions, small countries). Flow:
//! 1. `search/all?q=<club>` → football team id (best name match, never a national team).
//! 2. `team/<id>/events/last/0` → the last finished matches (newest first).
//! 3. `event/<id>/lineups` → `{home|away}.formation` and `players[]` with `substitute: false`.
//!
//! Every request tries several hosts with a browser header set, paced by
//! [`REQUEST_GAP`] and retried after a wait when SofaScore throttles (403/429/5xx);
//! a match whose lineup can't be fetched is skipped, not the whole club. Finished
//! matches' lineups never change, so they are cached on disk when a cache folder
//! is given.
//!
//! Each starter's pitch location is derived from the formation and the order of
//! the lineup (goalkeeper, then each line): see [`located_side`].

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::http::{HttpClient, HttpError, Request, RetryPolicy};

/// Hosts serving the same public JSON API, tried in order.
pub const API_HOSTS: [&str; 3] = [
    "https://www.sofascore.com/api/v1",
    "https://api.sofascore.com/api/v1",
    "https://api.sofascore.app/api/v1",
];
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Pause before every request: a burst of ~7 calls per club got runs blocked
/// half-way (only the first clubs got lineups).
pub const REQUEST_GAP: Duration = Duration::from_millis(450);
/// Waits before retrying every host again after all of them throttled.
const THROTTLE_BACKOFF: [Duration; 2] = [Duration::from_secs(4), Duration::from_secs(12)];
/// SofaScore lists each line of a lineup from the team's right to its left (as
/// most feeds do: right back before left back). Not verified on every league:
/// when the same match also has a measured lineup (FotMob/Transfermarkt), the
/// consensus mirrors these sides if that fits better.
pub const LINES_RIGHT_TO_LEFT: bool = true;
const API_HEADERS: [(&str, &str); 9] = [
    ("Accept", "application/json, text/plain, */*"),
    ("Referer", "https://www.sofascore.com/"),
    ("Origin", "https://www.sofascore.com"),
    (
        "User-Agent",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
    ),
    ("Accept-Language", "es-CL,es;q=0.9,en;q=0.8"),
    (
        "sec-ch-ua",
        "\"Chromium\";v=\"131\", \"Not_A Brand\";v=\"24\", \"Google Chrome\";v=\"131\"",
    ),
    ("sec-ch-ua-platform", "\"Windows\""),
    ("Sec-Fetch-Mode", "cors"),
    ("Sec-Fetch-Site", "same-site"),
];

/// Recent tactics of one club from Sofascore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SofascoreTactics {
    pub team_id: i64,
    /// Modal formation over the matches that had a lineup (ties → most recent).
    pub formation: Option<String>,
    /// Up to 11 most frequent starters (ties → most recent appearance).
    pub starters: Vec<String>,
    /// How many of the last finished matches had a lineup for this club.
    pub matches_with_lineup: usize,
    pub source_url: String,
    /// Every located XI (newest first), for [`crate::lineup_consensus`].
    pub lineups: Vec<crate::model::RealLineup>,
    /// Matches whose lineup request failed (throttled / network) and were skipped.
    pub failed_matches: usize,
}

/// `"4231"` / `"4-2-3-1"` / `"4-4-2 diamond"` → `"4-2-3-1"` (3–5 lines, each 1–6).
pub fn normalize_formation(raw: &str) -> Option<String> {
    let token: String = raw
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    let digits: Vec<u32> = if token.contains('-') {
        token
            .split('-')
            .map(|p| p.parse::<u32>().ok())
            .collect::<Option<Vec<_>>>()?
    } else {
        token.chars().map(|c| c.to_digit(10)).collect::<Option<Vec<_>>>()?
    };
    if !(3..=5).contains(&digits.len())
        || digits.iter().any(|&d| d == 0 || d > 6)
        || digits.iter().sum::<u32>() != 10
    {
        return None;
    }
    Some(
        digits
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join("-"),
    )
}

/// Common abbreviations in PES 6 / short club names, expanded before matching
/// ("Atl. Colina" → "atletico colina"). A lone "U." is NOT expanded: it is
/// Universidad ("U. Católica") or Unión ("U. Española" on Flashscore), so it stays
/// an initial that [`token_eq`] fits to either.
const ABBREVIATIONS: [(&str, &str); 8] = [
    ("univ", "universidad"),
    ("uni", "universidad"),
    ("atl", "atletico"),
    ("at", "atletico"),
    ("sta", "santa"),
    ("sto", "santo"),
    ("gral", "general"),
    ("dep", ""),
];

fn name_key(s: &str) -> String {
    let folded = fl_text::fold_text(s);
    let stop = [
        "fc", "cf", "cd", "club", "de", "deportes", "deportivo", "sc", "ac", "the", "fk", "sk",
        "cp", "ca", "cs", "ud", "sd", "afc", "del", "la",
    ];
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| {
            ABBREVIATIONS
                .iter()
                .find(|(short, _)| *short == t)
                .map_or(t, |(_, long)| *long)
        })
        .filter(|t| !t.is_empty() && !stop.contains(t))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Same word, one is a ≥ 4-letter prefix of the other ("wanderers"/"wand"), or one
/// is an initial of the other ("s"/"santiago" in "S. Wanderers").
fn token_eq(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    a == b
        || (short.len() >= 4 && long.starts_with(short))
        || (short.len() == 1 && long.len() > 1 && long.starts_with(short))
}

/// Names to search with: as given, the normalized form ("Deportes Recoleta" →
/// "recoleta"), and for a leading "U." both readings ("universidad catolica",
/// "union catolica"): the search engines don't know the abbreviations.
pub fn search_queries(names: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let key = name_key(name);
        let mut variants = vec![name.to_owned(), key.clone()];
        if let Some(rest) = key.strip_prefix("u ") {
            variants.push(format!("universidad {rest}"));
            variants.push(format!("union {rest}"));
        }
        for q in variants {
            if !q.is_empty() && !out.iter().any(|o| fl_text::fold_text(o) == fl_text::fold_text(&q)) {
                out.push(q);
            }
        }
    }
    out
}

/// Score a Sofascore team name against the PES 6 club name (higher is better; 0 = no match).
pub fn name_score(pes_name: &str, sofa_name: &str) -> u32 {
    let a = name_key(pes_name);
    let b = name_key(sofa_name);
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    if a == b {
        return 100;
    }
    let ta: Vec<&str> = a.split(' ').collect();
    let tb: Vec<&str> = b.split(' ').collect();
    let common = ta.iter().filter(|t| tb.iter().any(|u| token_eq(t, u))).count();
    let full_shared = ta.iter().any(|t| t.len() > 1 && tb.iter().any(|u| u.len() > 1 && token_eq(t, u)));
    if !full_shared {
        return 0;
    }
    let all_a_in_b = common == ta.len();
    let all_b_in_a = tb.iter().all(|t| ta.iter().any(|u| token_eq(t, u)));
    if all_a_in_b || all_b_in_a {
        // e.g. "Colina" vs "Atletico Colina", "Santiago City" vs "Santiago City FC"
        return 60 + (common as u32) * 5;
    }
    0
}

/// Pick the best football (club, men's) team from a `search/all` or `search/teams` payload.
pub fn best_team_from_search(payload: &Value, pes_name: &str) -> Option<(i64, String)> {
    let rows = payload
        .get("results")
        .or_else(|| payload.get("teams"))
        .and_then(Value::as_array)?;
    let mut best: Option<(u32, i64, String)> = None;
    for row in rows {
        if let Some(kind) = row.get("type").and_then(Value::as_str) {
            if kind != "team" {
                continue;
            }
        }
        let team = row.get("entity").unwrap_or(row);
        let sport = team
            .get("sport")
            .and_then(|s| s.get("slug"))
            .and_then(Value::as_str)
            .unwrap_or("football");
        if sport != "football" || team.get("national").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if team.get("gender").and_then(Value::as_str).is_some_and(|g| g != "M") {
            continue;
        }
        let Some(id) = team.get("id").and_then(Value::as_i64) else {
            continue;
        };
        let name = team.get("name").and_then(Value::as_str).unwrap_or_default();
        let short = team.get("shortName").and_then(Value::as_str).unwrap_or_default();
        let score = name_score(pes_name, name).max(name_score(pes_name, short));
        // Reserve/youth sides share the name: never prefer them.
        let lower = fl_text::fold_text(name);
        let youth = ["u19", "u20", "u21", "u23", "sub 20", "sub 23", "reserve", " ii", " b"]
            .iter()
            .any(|m| lower.ends_with(m) || lower.contains(&format!("{m} ")));
        let score = if youth { score / 2 } else { score };
        if score >= 60 && best.as_ref().is_none_or(|(s, _, _)| score > *s) {
            best = Some((score, id, name.to_owned()));
        }
    }
    best.map(|(_, id, name)| (id, name))
}

/// Finished matches (newest first) as `(event_id, team_is_home)`.
pub fn finished_events(payload: &Value, team_id: i64, limit: usize) -> Vec<(i64, bool)> {
    finished_events_dated(payload, team_id, limit)
        .into_iter()
        .map(|(id, home, _)| (id, home))
        .collect()
}

/// [`finished_events`] with each match's UTC day (from `startTimestamp`).
pub fn finished_events_dated(
    payload: &Value,
    team_id: i64,
    limit: usize,
) -> Vec<(i64, bool, Option<chrono::NaiveDate>)> {
    let Some(events) = payload.get("events").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut rows: Vec<(i64, i64, bool)> = events
        .iter()
        .filter_map(|e| {
            let finished = e
                .get("status")
                .and_then(|s| s.get("type"))
                .and_then(Value::as_str)
                == Some("finished");
            if !finished {
                return None;
            }
            let id = e.get("id").and_then(Value::as_i64)?;
            let ts = e.get("startTimestamp").and_then(Value::as_i64).unwrap_or(0);
            let home = e.get("homeTeam").and_then(|t| t.get("id")).and_then(Value::as_i64);
            let away = e.get("awayTeam").and_then(|t| t.get("id")).and_then(Value::as_i64);
            if home == Some(team_id) {
                Some((ts, id, true))
            } else if away == Some(team_id) {
                Some((ts, id, false))
            } else {
                None
            }
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    rows.into_iter()
        .take(limit)
        .map(|(ts, id, h)| {
            let day = (ts > 0)
                .then(|| chrono::DateTime::from_timestamp(ts, 0))
                .flatten()
                .map(|d| d.date_naive());
            (id, h, day)
        })
        .collect()
}

/// `(formation, starters)` of one side of an `event/<id>/lineups` payload.
pub fn lineup_side(payload: &Value, home: bool) -> (Option<String>, Vec<String>) {
    let Some(side) = payload.get(if home { "home" } else { "away" }) else {
        return (None, Vec::new());
    };
    let formation = side
        .get("formation")
        .and_then(Value::as_str)
        .and_then(normalize_formation);
    let starters: Vec<String> = side
        .get("players")
        .and_then(Value::as_array)
        .map(|players| {
            players
                .iter()
                .filter(|p| p.get("substitute").and_then(Value::as_bool) != Some(true))
                .filter_map(|p| {
                    p.get("player")
                        .and_then(|pl| pl.get("name"))
                        .and_then(Value::as_str)
                        .map(|n| n.trim().to_owned())
                })
                .filter(|n| !n.is_empty())
                .take(11)
                .collect()
        })
        .unwrap_or_default();
    (formation, starters)
}

/// Side (0 = left touchline … 1 = right) of the `j`-th of `m` players of a line,
/// listed in SofaScore's order ([`LINES_RIGHT_TO_LEFT`]).
pub fn located_side(j: usize, m: usize) -> f32 {
    if m <= 1 {
        return 0.5;
    }
    let from_first = 0.1 + 0.8 * j as f32 / (m - 1) as f32;
    if LINES_RIGHT_TO_LEFT { 1.0 - from_first } else { from_first }
}

/// One side of an `event/<id>/lineups` payload as located starters, derived from the
/// formation and the lineup order (goalkeeper first, then each line in turn).
/// `None` unless there are exactly 11 starters and a formation adding up to 10.
pub fn located_side_lineup(payload: &Value, home: bool) -> Option<(String, Vec<crate::model::LineupSpot>)> {
    let side = payload.get(if home { "home" } else { "away" })?;
    let formation = side
        .get("formation")
        .and_then(Value::as_str)
        .and_then(normalize_formation)?;
    let starters: Vec<&Value> = side
        .get("players")
        .and_then(Value::as_array)?
        .iter()
        .filter(|p| p.get("substitute").and_then(Value::as_bool) != Some(true))
        .collect();
    if starters.len() != 11 {
        return None;
    }
    let lines: Vec<usize> = std::iter::once(1)
        .chain(formation.split('-').filter_map(|n| n.parse::<usize>().ok()))
        .collect();
    let outfield_lines = lines.len() - 1;
    let mut spots = Vec::with_capacity(11);
    let mut idx = 0;
    for (line_no, &count) in lines.iter().enumerate() {
        let depth = if line_no == 0 {
            0.04
        } else {
            0.22 + 0.66 * (line_no - 1) as f32 / (outfield_lines.max(2) - 1) as f32
        };
        for j in 0..count {
            let p = starters.get(idx)?;
            idx += 1;
            let player = p.get("player");
            let name = player
                .and_then(|pl| pl.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty())?
                .to_owned();
            let position = p
                .get("position")
                .or_else(|| player.and_then(|pl| pl.get("position")))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let usual_line = match position {
                "G" => Some(0),
                "D" => Some(1),
                "M" => Some(2),
                "F" => Some(3),
                _ => (line_no == 0).then_some(0),
            };
            spots.push(crate::model::LineupSpot {
                name,
                source_id: player.and_then(|pl| pl.get("id")).and_then(Value::as_i64),
                depth,
                side: located_side(j, count),
                usual_line,
                captain: p.get("captain").and_then(Value::as_bool) == Some(true),
            });
        }
    }
    (spots.len() == 11).then_some((formation, spots))
}

/// Combine per-match lineups (newest first) into a modal formation + top 11 starters.
pub fn aggregate(lineups: &[(Option<String>, Vec<String>)]) -> (Option<String>, Vec<String>) {
    let mut forms: HashMap<&str, (usize, usize)> = HashMap::new();
    let mut players: HashMap<String, (usize, usize, String)> = HashMap::new();
    for (idx, (form, starters)) in lineups.iter().enumerate() {
        if let Some(f) = form.as_deref() {
            forms
                .entry(f)
                .and_modify(|(c, _)| *c += 1)
                .or_insert((1, idx));
        }
        for name in starters {
            let key = fl_text::fold_text(name);
            players
                .entry(key)
                .and_modify(|(c, first, _)| {
                    *c += 1;
                    *first = (*first).min(idx);
                })
                .or_insert((1, idx, name.clone()));
        }
    }
    let formation = forms
        .into_iter()
        .max_by(|(_, (c1, i1)), (_, (c2, i2))| c1.cmp(c2).then_with(|| i2.cmp(i1)))
        .map(|(f, _)| f.to_owned());
    let mut ranked: Vec<(usize, usize, String)> = players.into_values().collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let starters = ranked.into_iter().take(11).map(|(_, _, n)| n).collect();
    (formation, starters)
}

/// GET `<host><path>` on the first host that answers with JSON, pausing
/// [`REQUEST_GAP`] before each request. When every host throttles (403/429/5xx),
/// waits ([`THROTTLE_BACKOFF`]) and tries them all again.
async fn get_json(client: &HttpClient, path: &str) -> Result<Value, String> {
    let mut errors = Vec::new();
    for round in 0..=THROTTLE_BACKOFF.len() {
        if round > 0 {
            client
                .pause(THROTTLE_BACKOFF[round - 1])
                .await
                .map_err(|_| "cancelled".to_owned())?;
        }
        let mut throttled = false;
        for host in API_HOSTS {
            client
                .pause(REQUEST_GAP)
                .await
                .map_err(|_| "cancelled".to_owned())?;
            let url = format!("{host}{path}");
            let request = Request::get(&url)
                .headers(API_HEADERS)
                .timeout(REQUEST_TIMEOUT);
            match client.execute(&request, &RetryPolicy::NONE).await {
                Ok(resp) if resp.status == 200 => match resp.json() {
                    Ok(v @ Value::Object(_)) => return Ok(v),
                    _ => errors.push(format!("{host}: no JSON")),
                },
                // 404 on lineups means "no lineup published": not a host problem.
                Ok(resp) if resp.status == 404 => return Ok(Value::Null),
                Ok(resp) => {
                    throttled |= matches!(resp.status, 403 | 429 | 500..=599);
                    errors.push(format!("{host}: HTTP {}", resp.status));
                }
                Err(HttpError::Cancelled) => return Err("cancelled".to_owned()),
                Err(e) => {
                    throttled = true;
                    errors.push(format!("{host}: {e}"));
                }
            }
        }
        if !throttled {
            break;
        }
    }
    Err(errors.join("; "))
}

/// Resolve a PES 6 club name to a Sofascore team id.
pub async fn find_team(client: &HttpClient, pes_name: &str) -> Result<Option<(i64, String)>, String> {
    let q: String = url_encode(pes_name);
    let payload = get_json(client, &format!("/search/all?q={q}&page=0")).await?;
    Ok(best_team_from_search(&payload, pes_name))
}

/// Lineups of one finished match: from the disk cache when present, else fetched
/// (and cached when it has players).
async fn event_lineups(
    client: &HttpClient,
    event_id: i64,
    cache_dir: Option<&Path>,
) -> Result<Value, String> {
    let file = cache_dir.map(|d| d.join(format!("{event_id}.json")));
    if let Some(cached) = file
        .as_ref()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    {
        return Ok(cached);
    }
    let payload = get_json(client, &format!("/event/{event_id}/lineups")).await?;
    let has_players = ["home", "away"].iter().any(|k| {
        payload
            .get(k)
            .and_then(|s| s.get("players"))
            .and_then(Value::as_array)
            .is_some_and(|p| p.len() >= 11)
    });
    if let (Some(f), true) = (file, has_players) {
        if let Some(parent) = f.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(f, payload.to_string());
    }
    Ok(payload)
}

/// Modal formation, most frequent starters and every located XI over the team's last
/// `limit` finished matches. A match whose lineup can't be fetched is skipped; the
/// call fails only when the match list itself, or every lineup, can't be fetched.
pub async fn recent_tactics(
    client: &HttpClient,
    team_id: i64,
    limit: usize,
    cache_dir: Option<&Path>,
) -> Result<Option<SofascoreTactics>, String> {
    let events = get_json(client, &format!("/team/{team_id}/events/last/0")).await?;
    let recent = finished_events_dated(&events, team_id, limit);
    let mut lineups = Vec::new();
    let mut located = Vec::new();
    let (mut failed, mut last_error) = (0usize, String::new());
    for (event_id, home, day) in &recent {
        let payload = match event_lineups(client, *event_id, cache_dir).await {
            Ok(p) => p,
            Err(e) if e == "cancelled" => return Err(e),
            Err(e) => {
                failed += 1;
                last_error = e;
                continue;
            }
        };
        let (form, starters) = lineup_side(&payload, *home);
        if form.is_some() || starters.len() >= 11 {
            lineups.push((form, starters));
        }
        if let Some((formation, players)) = located_side_lineup(&payload, *home) {
            located.push(crate::model::RealLineup {
                match_url: format!("https://www.sofascore.com/event/{event_id}"),
                formation: Some(formation),
                players,
                source: "SofaScore".to_owned(),
                match_date: *day,
                measured: false,
            });
        }
    }
    if !recent.is_empty() && failed == recent.len() {
        return Err(last_error);
    }
    if lineups.is_empty() {
        return Ok(None);
    }
    let (formation, starters) = aggregate(&lineups);
    Ok(Some(SofascoreTactics {
        team_id,
        formation,
        starters,
        matches_with_lineup: lineups.len(),
        source_url: format!("https://www.sofascore.com/team/football/x/{team_id}"),
        lineups: located,
        failed_matches: failed,
    }))
}

/// Parse a Sofascore team URL (`…/team/football/<slug>/<id>` or `…/football/team/<slug>/<id>`).
pub fn parse_team_url(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if !s.contains("sofascore.") {
        return None;
    }
    let path = s.split(['?', '#']).next()?;
    let mut parts = path.trim_end_matches('/').rsplit('/');
    let id = parts.next()?.parse::<i64>().ok()?;
    path.contains("/team/").then_some(id)
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn formations_are_normalized() {
        assert_eq!(normalize_formation("4231").as_deref(), Some("4-2-3-1"));
        assert_eq!(normalize_formation("4-3-3").as_deref(), Some("4-3-3"));
        assert_eq!(normalize_formation("3421").as_deref(), Some("3-4-2-1"));
        assert_eq!(normalize_formation("4-4-2 diamond").as_deref(), Some("4-4-2"));
        assert_eq!(normalize_formation("442").as_deref(), Some("4-4-2"));
        assert_eq!(normalize_formation("4411").as_deref(), Some("4-4-1-1"));
        assert_eq!(normalize_formation("4-4-3"), None);
        assert_eq!(normalize_formation(""), None);
    }

    #[test]
    fn search_picks_the_club_not_youth_or_national_sides() {
        let payload = json!({"results": [
            {"type": "player", "entity": {"id": 1, "name": "Santiago City"}},
            {"type": "team", "entity": {"id": 2, "name": "Chile", "national": true, "sport": {"slug": "football"}}},
            {"type": "team", "entity": {"id": 3, "name": "Santiago City U20", "sport": {"slug": "football"}, "gender": "M"}},
            {"type": "team", "entity": {"id": 468447, "name": "Santiago City FC", "shortName": "Santiago City", "sport": {"slug": "football"}, "gender": "M"}},
            {"type": "team", "entity": {"id": 5, "name": "Santiago City", "sport": {"slug": "basketball"}}},
        ]});
        assert_eq!(
            best_team_from_search(&payload, "Santiago City"),
            Some((468447, "Santiago City FC".to_owned()))
        );
        assert_eq!(
            best_team_from_search(&json!({"results": [
                {"type": "team", "entity": {"id": 312331, "name": "Atlético Colina", "shortName": "Colina", "sport": {"slug": "football"}}}
            ]}), "Atletico Colina"),
            Some((312331, "Atlético Colina".to_owned()))
        );
        assert_eq!(
            best_team_from_search(&json!({"results": [
                {"type": "team", "entity": {"id": 9, "name": "Santiago Wanderers", "sport": {"slug": "football"}}}
            ]}), "Santiago Morning"),
            None
        );
    }

    #[test]
    fn last_finished_events_newest_first_with_side() {
        let payload = json!({"events": [
            {"id": 10, "startTimestamp": 100, "status": {"type": "finished"}, "homeTeam": {"id": 7}, "awayTeam": {"id": 8}},
            {"id": 11, "startTimestamp": 300, "status": {"type": "finished"}, "homeTeam": {"id": 9}, "awayTeam": {"id": 7}},
            {"id": 12, "startTimestamp": 400, "status": {"type": "notstarted"}, "homeTeam": {"id": 7}, "awayTeam": {"id": 1}},
            {"id": 13, "startTimestamp": 200, "status": {"type": "finished"}, "homeTeam": {"id": 7}, "awayTeam": {"id": 2}},
        ]});
        assert_eq!(finished_events(&payload, 7, 5), vec![(11, false), (13, true), (10, true)]);
        assert_eq!(finished_events(&payload, 7, 2), vec![(11, false), (13, true)]);
    }

    #[test]
    fn lineup_side_takes_formation_and_non_substitutes() {
        let mut players: Vec<Value> = (1..=11)
            .map(|i| json!({"player": {"name": format!("Starter {i}")}, "substitute": false}))
            .collect();
        players.push(json!({"player": {"name": "Bench"}, "substitute": true}));
        let payload = json!({"confirmed": true,
            "home": {"formation": "4-2-3-1", "players": players},
            "away": {"formation": "433", "players": []}});
        let (f, s) = lineup_side(&payload, true);
        assert_eq!(f.as_deref(), Some("4-2-3-1"));
        assert_eq!(s.len(), 11);
        assert!(!s.contains(&"Bench".to_owned()));
        assert_eq!(lineup_side(&payload, false).0.as_deref(), Some("4-3-3"));
        assert_eq!(lineup_side(&Value::Null, true), (None, Vec::new()));
    }

    #[test]
    fn aggregate_prefers_most_used_then_most_recent() {
        let l = |f: &str, names: &[&str]| (Some(f.to_owned()), names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
        let (f, s) = aggregate(&[
            l("4-3-3", &["A", "B", "C"]),      // newest
            l("4-2-3-1", &["A", "B", "D"]),
            l("4-2-3-1", &["A", "E", "D"]),
            l("4-3-3", &["A", "B", "F"]),
        ]);
        // 2 vs 2 → the most recent one wins
        assert_eq!(f.as_deref(), Some("4-3-3"));
        assert_eq!(&s[..3], &["A".to_owned(), "B".to_owned(), "D".to_owned()]);
    }

    #[test]
    fn abbreviated_pes_names_match_sofascore_names() {
        assert!(name_score("U. Católica", "Universidad Católica") >= 60);
        assert!(name_score("U. de Chile", "Universidad de Chile") >= 60);
        assert!(name_score("Atl. Colina", "Atlético Colina") >= 60);
        assert!(name_score("S. Wanderers", "Santiago Wanderers") >= 60);
        assert!(name_score("Colo-Colo", "Colo Colo") >= 60);
        assert_eq!(name_score("U. Católica", "Universidad de Concepción"), 0);
        assert_eq!(name_score("S. Morning", "Santiago Wanderers"), 0);
        assert_eq!(name_score("Everton", "Everton de Viña del Mar"), 65);
        // "U." is Universidad or Unión: Flashscore names Unión Española "U. Espanola".
        assert!(name_score("Unión Española", "U. Espanola") >= 60);
        assert!(name_score("U. Española", "Unión Española") >= 60);
        assert_eq!(name_score("U. Católica", "Unión Española"), 0);
        let q = search_queries(&["U. Católica"]);
        assert_eq!(
            q,
            vec!["U. Católica", "u catolica", "universidad catolica", "union catolica"]
        );
        assert_eq!(search_queries(&["Deportes Recoleta"]), vec!["Deportes Recoleta", "recoleta"]);
    }

    #[test]
    fn dated_events_carry_the_match_day() {
        let payload = json!({"events": [
            {"id": 10, "startTimestamp": 1_764_442_800i64, "status": {"type": "finished"}, "homeTeam": {"id": 7}, "awayTeam": {"id": 8}},
        ]});
        let rows = finished_events_dated(&payload, 7, 5);
        assert_eq!(rows[0].2, chrono::NaiveDate::from_ymd_opt(2025, 11, 29));
    }

    #[test]
    fn located_lineup_follows_formation_and_order() {
        let pos = ["G", "D", "D", "D", "D", "M", "M", "M", "F", "F", "F"];
        let mut players: Vec<Value> = pos
            .iter()
            .enumerate()
            .map(|(i, p)| json!({"player": {"name": format!("P{i}"), "id": i, "position": p}, "position": p, "substitute": false, "captain": i == 4}))
            .collect();
        players.push(json!({"player": {"name": "Bench"}, "substitute": true}));
        let payload = json!({"home": {"formation": "433", "players": players}});
        let (f, spots) = located_side_lineup(&payload, true).unwrap();
        assert_eq!(f, "4-3-3");
        assert_eq!(spots.len(), 11);
        assert_eq!(spots[0].usual_line, Some(0));
        assert!(spots[0].depth < 0.1 && (spots[0].side - 0.5).abs() < 1e-6);
        // First defender listed is on the right, last on the left.
        assert!(spots[1].side > 0.85 && spots[4].side < 0.15);
        assert!(spots[4].captain);
        // Lines go up the pitch.
        assert!(spots[1].depth < spots[5].depth && spots[5].depth < spots[8].depth);
        assert!((spots[9].side - 0.5).abs() < 1e-6);
        // Formation that doesn't fit the XI → no located lineup.
        let bad = json!({"home": {"formation": "4-4-2", "players": players[..10].to_vec()}});
        assert!(located_side_lineup(&bad, true).is_none());
    }

    #[test]
    fn team_urls_are_parsed() {
        assert_eq!(parse_team_url("https://www.sofascore.com/football/team/santiago-city-fc/468447"), Some(468447));
        assert_eq!(parse_team_url("https://www.sofascore.com/team/football/atletico-colina/312331/"), Some(312331));
        assert_eq!(parse_team_url("https://www.sofascore.com/football/match/a-b/EWzc#id:1"), None);
        assert_eq!(parse_team_url("https://www.transfermarkt.com/x/startseite/verein/1"), None);
    }
}
