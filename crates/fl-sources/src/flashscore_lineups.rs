//! Flashscore as a global source of a club's recent located lineups.
//!
//! Flow (verified in a browser on 4-dic-2026, Colo-Colo):
//! 1. `s.livesport.services/api/v2/search/?q=<club>` → team id + URL slug (the same
//!    search API [`crate::soccerway`] uses, with Flashscore's project id).
//! 2. `www.flashscore.com/team/<slug>/<id>/results/` → the HTML embeds the results
//!    list as `cjs.initialFeeds["results"] = { data: `…` }` in Flashscore's
//!    `KEY÷value¬` text protocol: per match `AA` (event id), `AD` (kick-off, unix),
//!    `AB` (3 = finished), `PX`/`PY` (home/away team ids) and `JA`/`JB` (home/away
//!    *event participant* ids, used by the lineup API).
//! 3. `2.ds.lsapp.eu/pq_graphql?_hash=dlie2&eventId=<id>&projectId=2` → JSON with,
//!    per event participant, `lineup.formation` (`name` "4-4-2" and `lines[].rows[]`,
//!    goalkeeper first, then each line up the pitch) and `lineup.players`.
//!
//! Each row lists its players from the team's **right** to its left: on the pitch
//! drawing of Colo-Colo 2-2 La Serena (28-nov-2026) the first defender listed
//! (Rojas J.) is drawn on Colo-Colo's right and La Serena's first (Rasso I.) on
//! theirs. Rows are explicit, so lines are exact even for 4-1-4-1 / 4-2-3-1.

use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;

use crate::http::{HttpClient, HttpError, Request, RetryPolicy};
use crate::model::{LineupSpot, RealLineup};
use crate::sofascore_lineups::{located_side, name_score, normalize_formation};

pub const SEARCH_URL: &str = "https://s.livesport.services/api/v2/search/";
const RESULTS_URL: &str = "https://www.flashscore.com/team/{slug}/{id}/results/";
const LINEUP_URL: &str = "https://2.ds.lsapp.eu/pq_graphql?_hash=dlie2&eventId={id}&projectId=2";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Pause before every request.
pub const REQUEST_GAP: Duration = Duration::from_millis(300);
const THROTTLE_BACKOFF: [Duration; 2] = [Duration::from_secs(4), Duration::from_secs(12)];
const HEADERS: [(&str, &str); 5] = [
    (
        "User-Agent",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
    ),
    ("Accept", "application/json, text/html, */*"),
    ("Accept-Language", "es-CL,es;q=0.9,en;q=0.8"),
    ("Referer", "https://www.flashscore.com/"),
    ("Origin", "https://www.flashscore.com"),
];

/// A Flashscore team: id and URL slug (`colo-colo`, `th4HPIws`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashscoreTeam {
    pub id: String,
    pub slug: String,
    pub name: String,
}

impl FlashscoreTeam {
    /// Stored link form: `<id>|<slug>`.
    pub fn link(&self) -> String {
        format!("{}|{}", self.id, self.slug)
    }

    pub fn from_link(link: &str) -> Option<Self> {
        let (id, slug) = link.split_once('|')?;
        (!id.is_empty() && !slug.is_empty()).then(|| Self {
            id: id.to_owned(),
            slug: slug.to_owned(),
            name: String::new(),
        })
    }

    pub fn url(&self) -> String {
        format!("https://www.flashscore.com/team/{}/{}/", self.slug, self.id)
    }
}

/// Parse a Flashscore team URL (`…/team/<slug>/<id>/…`).
pub fn parse_team_url(raw: &str) -> Option<FlashscoreTeam> {
    static TEAM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"flashscore\.[a-z.]+/team/([a-z0-9-]+)/([A-Za-z0-9]{8})").expect("static regex")
    });
    let caps = TEAM.captures(raw.trim())?;
    Some(FlashscoreTeam {
        slug: caps[1].to_owned(),
        id: caps[2].to_owned(),
        name: String::new(),
    })
}

/// Best senior men's club of a search response for `pes_name` (`None` below a
/// confident match). Reserve/youth sides are never preferred.
pub fn best_team_from_search(payload: &Value, pes_name: &str) -> Option<FlashscoreTeam> {
    candidate_teams(payload, pes_name).into_iter().next()
}

/// Every confident senior men's club match of a search response, best first (ties
/// keep Flashscore's order). Several clubs share names across countries ("Recoleta"
/// in Chile and Paraguay): the caller checks each against the squad.
pub fn candidate_teams(payload: &Value, pes_name: &str) -> Vec<FlashscoreTeam> {
    let mut found: Vec<(u32, FlashscoreTeam)> = Vec::new();
    let Some(items) = payload.as_array() else {
        return Vec::new();
    };
    for item in items {
        let id_of = |k: &str| item.get(k).and_then(|v| v.get("id")).and_then(Value::as_i64);
        if id_of("type") != Some(2) || id_of("sport").is_some_and(|s| s != 1) {
            continue;
        }
        if id_of("gender").is_some_and(|g| g != 1) {
            continue;
        }
        let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
        let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
        let slug = item.get("url").and_then(Value::as_str).unwrap_or_default();
        if name.is_empty() || id.is_empty() || slug.is_empty() {
            continue;
        }
        let lower = fl_text::fold_text(name);
        let youth = ["u17", "u19", "u20", "u21", "u23", "sub 20", "reserve", " ii", " b", "women"]
            .iter()
            .any(|m| lower.ends_with(m) || lower.contains(&format!("{m} ")));
        let mut score = name_score(pes_name, name);
        if youth {
            score /= 2;
        }
        if score >= 60 && !found.iter().any(|(_, t)| t.id == id) {
            found.push((
                score,
                FlashscoreTeam {
                    id: id.to_owned(),
                    slug: slug.to_owned(),
                    name: name.to_owned(),
                },
            ));
        }
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.0)); // stable: ties keep the API order
    found.into_iter().map(|(_, t)| t).collect()
}

/// One finished match of the team: event id, day and the team's event participant id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedMatch {
    pub event_id: String,
    pub day: Option<chrono::NaiveDate>,
    pub event_participant: String,
    pub home: bool,
}

/// Finished matches (newest first) of `team_id` from a team results page.
pub fn finished_matches(html: &str, team_id: &str, limit: usize) -> Vec<FinishedMatch> {
    let Some(start) = html.find("initialFeeds[\"results\"]") else {
        return Vec::new();
    };
    let rest = &html[start..];
    let Some(open) = rest.find('`') else {
        return Vec::new();
    };
    let body = &rest[open + 1..];
    let data = &body[..body.find('`').unwrap_or(body.len())];
    let mut rows: Vec<(i64, FinishedMatch)> = Vec::new();
    for record in data.split('~') {
        let field = |key: &str| -> Option<&str> {
            record
                .split('¬')
                .find_map(|kv| kv.split_once('÷').filter(|(k, _)| *k == key).map(|(_, v)| v))
        };
        let Some(event_id) = field("AA").filter(|v| !v.is_empty()) else {
            continue;
        };
        if field("AB") != Some("3") {
            continue;
        }
        let home = if field("PX") == Some(team_id) {
            true
        } else if field("PY") == Some(team_id) {
            false
        } else {
            continue;
        };
        let Some(ep) = field(if home { "JA" } else { "JB" }).filter(|v| !v.is_empty()) else {
            continue;
        };
        let ts = field("AD").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        rows.push((
            ts,
            FinishedMatch {
                event_id: event_id.to_owned(),
                day: chrono::DateTime::from_timestamp(ts, 0)
                    .filter(|_| ts > 0)
                    .map(|d| d.date_naive()),
                event_participant: ep.to_owned(),
                home,
            },
        ));
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.0));
    rows.dedup_by(|a, b| a.1.event_id == b.1.event_id);
    rows.into_iter().take(limit).map(|(_, m)| m).collect()
}

/// `"Marchant F."` → `"F. Marchant"`; `"Mac Allister F."` → `"F. Mac Allister"`;
/// `"Martinez J. A."` → `"J. A. Martinez"` (the order the PES 6 squad matcher
/// expects: initials first, surname last).
pub fn display_name(list_name: &str) -> String {
    let tokens: Vec<&str> = list_name.split_whitespace().collect();
    let is_initial = |t: &str| {
        let bare = t.trim_end_matches('.');
        t.ends_with('.') && bare.chars().count() == 1 && bare.chars().all(char::is_alphabetic)
    };
    let split = tokens
        .iter()
        .rposition(|t| !is_initial(t))
        .map_or(0, |i| i + 1);
    if split == 0 || split == tokens.len() {
        return tokens.join(" ");
    }
    format!("{} {}", tokens[split..].join(" "), tokens[..split].join(" "))
}

/// The team's located XI from a `dlie2` lineup payload. The team is found by its
/// event participant id, else by side (`HOME`/`AWAY`).
pub fn located_lineup(payload: &Value, event_participant: &str, home: bool) -> Option<(String, Vec<LineupSpot>)> {
    let participants = payload
        .pointer("/data/findEventById/eventParticipants")?
        .as_array()?;
    let side = if home { "HOME" } else { "AWAY" };
    let team = participants
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some(event_participant))
        .or_else(|| {
            participants
                .iter()
                .find(|p| p.pointer("/type/side").and_then(Value::as_str) == Some(side))
        })?;
    let lineup = team.get("lineup")?;
    let players = lineup.get("players")?.as_array()?;
    let by_id = |id: &str| players.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id));

    let mut rows: Vec<(i64, i64, Vec<String>)> = Vec::new();
    for line in lineup.pointer("/formation/lines")?.as_array()? {
        let line_key = line.get("sortKey").and_then(Value::as_i64).unwrap_or(0);
        for row in line.get("rows").and_then(Value::as_array).into_iter().flatten() {
            let ids: Vec<String> = row
                .get("playerIds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            if !ids.is_empty() {
                rows.push((line_key, row.get("sortKey").and_then(Value::as_i64).unwrap_or(0), ids));
            }
        }
    }
    rows.sort_by_key(|r| (r.0, r.1));
    if rows.iter().map(|r| r.2.len()).sum::<usize>() != 11 || rows.len() < 3 || rows[0].2.len() != 1 {
        return None;
    }
    let row_sizes: Vec<String> = rows[1..].iter().map(|r| r.2.len().to_string()).collect();
    let formation = lineup
        .pointer("/formation/name")
        .and_then(Value::as_str)
        .and_then(normalize_formation)
        .or_else(|| normalize_formation(&row_sizes.join("-")))?;

    let outfield_rows = rows.len() - 1;
    let mut spots = Vec::with_capacity(11);
    for (r, (_, _, ids)) in rows.iter().enumerate() {
        let depth = if r == 0 {
            0.04
        } else {
            0.22 + 0.66 * (r - 1) as f32 / (outfield_rows.max(2) - 1) as f32
        };
        // 0 GK, 1 first outfield row, 3 last row, 2 anything in between.
        let line = match r {
            0 => 0,
            1 => 1,
            _ if r == rows.len() - 1 => 3,
            _ => 2,
        };
        for (j, id) in ids.iter().enumerate() {
            let p = by_id(id)?;
            let roles: Vec<&str> = p
                .get("playerRoles")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|role| role.get("suffix").and_then(Value::as_str))
                .collect();
            let list_name = p
                .get("listName")
                .or_else(|| p.get("fieldName"))
                .and_then(Value::as_str)
                .filter(|n| !n.trim().is_empty())?;
            spots.push(LineupSpot {
                name: display_name(list_name),
                source_id: None,
                depth,
                side: located_side(j, ids.len()),
                usual_line: Some(if roles.contains(&"(G)") { 0 } else { line }),
                captain: roles.contains(&"(C)"),
            });
        }
    }
    Some((formation, spots))
}

/// GET with pacing; retries every host-level throttle (403/429/5xx, network) after a
/// wait. `Ok(None)` on 404.
async fn get_text(client: &HttpClient, url: &str) -> Result<Option<String>, String> {
    let mut last = String::new();
    for round in 0..=THROTTLE_BACKOFF.len() {
        if round > 0 {
            client
                .pause(THROTTLE_BACKOFF[round - 1])
                .await
                .map_err(|_| "cancelled".to_owned())?;
        }
        client.pause(REQUEST_GAP).await.map_err(|_| "cancelled".to_owned())?;
        let request = Request::get(url).headers(HEADERS).timeout(REQUEST_TIMEOUT);
        match client.execute(&request, &RetryPolicy::NONE).await {
            Ok(resp) if resp.status == 200 => return Ok(Some(resp.text())),
            Ok(resp) if resp.status == 404 => return Ok(None),
            Ok(resp) if matches!(resp.status, 403 | 429 | 500..=599) => {
                last = format!("HTTP {}", resp.status);
            }
            Ok(resp) => return Err(format!("HTTP {}", resp.status)),
            Err(HttpError::Cancelled) => return Err("cancelled".to_owned()),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Every Flashscore team that could be the club, best name match first.
pub async fn find_teams(client: &HttpClient, pes_name: &str) -> Result<Vec<FlashscoreTeam>, String> {
    let url = format!(
        "{SEARCH_URL}?q={}&lang-id=1&type-ids=2&project-id=2&project-type-id=1&sport-ids=1",
        url_encode(pes_name)
    );
    let Some(body) = get_text(client, &url).await? else {
        return Ok(Vec::new());
    };
    let payload: Value = serde_json::from_str(&body).map_err(|e| format!("invalid search JSON: {e}"))?;
    Ok(candidate_teams(&payload, pes_name))
}

/// Resolve a club name to a Flashscore team.
pub async fn find_team(client: &HttpClient, pes_name: &str) -> Result<Option<FlashscoreTeam>, String> {
    let url = format!(
        "{SEARCH_URL}?q={}&lang-id=1&type-ids=2&project-id=2&project-type-id=1&sport-ids=1",
        url_encode(pes_name)
    );
    let Some(body) = get_text(client, &url).await? else {
        return Ok(None);
    };
    let payload: Value = serde_json::from_str(&body).map_err(|e| format!("invalid search JSON: {e}"))?;
    Ok(best_team_from_search(&payload, pes_name))
}

/// Located XIs (newest first) of the team's last `limit` finished matches.
#[derive(Debug, Clone, PartialEq)]
pub struct FlashscoreLineups {
    pub lineups: Vec<RealLineup>,
    pub matches_checked: usize,
    pub failed_matches: usize,
}

async fn lineup_payload(client: &HttpClient, event_id: &str, cache_dir: Option<&Path>) -> Result<Value, String> {
    let file = cache_dir.map(|d| d.join(format!("{event_id}.json")));
    if let Some(cached) = file
        .as_ref()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    {
        return Ok(cached);
    }
    let Some(body) = get_text(client, &LINEUP_URL.replace("{id}", event_id)).await? else {
        return Ok(Value::Null);
    };
    let payload: Value = serde_json::from_str(&body).map_err(|e| format!("invalid lineup JSON: {e}"))?;
    let has_lineup = payload
        .pointer("/data/findEventById/eventParticipants")
        .and_then(Value::as_array)
        .is_some_and(|ps| ps.iter().any(|p| p.pointer("/lineup/formation/lines").is_some()));
    if let (Some(f), true) = (file, has_lineup) {
        if let Some(parent) = f.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(f, payload.to_string());
    }
    Ok(payload)
}

/// The team's located lineups over its last `limit` finished matches. A match whose
/// lineup can't be fetched is skipped; fails only when the results page, or every
/// lineup, can't be fetched.
pub async fn recent_lineups(
    client: &HttpClient,
    team: &FlashscoreTeam,
    limit: usize,
    cache_dir: Option<&Path>,
) -> Result<FlashscoreLineups, String> {
    let url = RESULTS_URL.replace("{slug}", &team.slug).replace("{id}", &team.id);
    let html = get_text(client, &url).await?.unwrap_or_default();
    let matches = finished_matches(&html, &team.id, limit);
    let mut out = FlashscoreLineups {
        lineups: Vec::new(),
        matches_checked: matches.len(),
        failed_matches: 0,
    };
    let mut last_error = String::new();
    for m in &matches {
        let payload = match lineup_payload(client, &m.event_id, cache_dir).await {
            Ok(p) => p,
            Err(e) if e == "cancelled" => return Err(e),
            Err(e) => {
                out.failed_matches += 1;
                last_error = e;
                continue;
            }
        };
        if let Some((formation, players)) = located_lineup(&payload, &m.event_participant, m.home) {
            out.lineups.push(RealLineup {
                match_url: format!("https://www.flashscore.com/match/football/{}/#/match-summary/lineups", m.event_id),
                formation: Some(formation),
                players,
                source: "Flashscore".to_owned(),
                match_date: m.day,
                measured: false,
            });
        }
    }
    if !matches.is_empty() && out.failed_matches == matches.len() {
        return Err(last_error);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RESULTS: &str = include_str!("../tests/data/flashscore/team_results_colo_colo.html");
    const LINEUPS: &str = include_str!("../tests/data/flashscore/lineups_pdQgIaSH.json");

    #[test]
    fn results_page_lists_finished_matches_newest_first() {
        let m = finished_matches(RESULTS, "th4HPIws", 5);
        assert_eq!(m.len(), 2, "the unplayed match is skipped");
        assert_eq!(m[0].event_id, "t6ZFEGc4");
        assert!(!m[0].home);
        assert_eq!(m[0].event_participant, "82C7o2Gb");
        assert_eq!(m[0].day, chrono::NaiveDate::from_ymd_opt(2026, 12, 2));
        assert_eq!(m[1].event_id, "pdQgIaSH");
        assert!(m[1].home);
        assert_eq!(m[1].event_participant, "GEjX11fM");
        assert!(finished_matches(RESULTS, "nobody", 5).is_empty());
        assert!(finished_matches("<html></html>", "th4HPIws", 5).is_empty());
    }

    #[test]
    fn lineup_rows_become_located_spots() {
        let payload: Value = serde_json::from_str(LINEUPS).unwrap();
        let (f, spots) = located_lineup(&payload, "GEjX11fM", true).unwrap();
        assert_eq!(f, "4-4-2");
        assert_eq!(spots.len(), 11);
        let by = |n: &str| spots.iter().find(|s| s.name == n).unwrap();
        let gk = by("F. De Paul");
        assert_eq!(gk.usual_line, Some(0));
        assert!(gk.captain);
        // First defender listed (Rojas) on the right, last (Sosa) on the left.
        assert!(by("J. Rojas").side > 0.85 && by("J. Sosa").side < 0.15);
        assert_eq!(by("J. Rojas").usual_line, Some(1));
        assert!(by("F. Marchant").side > 0.85);
        assert_eq!(by("F. Marchant").usual_line, Some(2));
        assert_eq!(by("M. Bolados").usual_line, Some(3));
        assert!(by("J. Rojas").depth < by("F. Marchant").depth);
        assert!(by("F. Marchant").depth < by("L. Pastran").depth);
    }

    #[test]
    fn away_team_and_five_row_formations() {
        let payload: Value = serde_json::from_str(LINEUPS).unwrap();
        // Unknown participant id → falls back to the side.
        let (f, spots) = located_lineup(&payload, "unknown", false).unwrap();
        assert_eq!(f, "4-1-4-1");
        let mac = spots.iter().find(|s| s.name == "F. Mac Allister").unwrap();
        assert_eq!(mac.usual_line, Some(2));
        assert!((mac.side - 0.5).abs() < 1e-6);
        let rubio = spots.iter().find(|s| s.name == "D. Rubio").unwrap();
        assert_eq!(rubio.usual_line, Some(3));
        assert!(spots.iter().find(|s| s.name == "J. Vargas").unwrap().captain);
        assert!(located_lineup(&Value::Null, "x", true).is_none());
    }

    #[test]
    fn flashscore_names_fit_a_full_name_squad() {
        let payload: Value = serde_json::from_str(LINEUPS).unwrap();
        let (formation, players) = located_lineup(&payload, "GEjX11fM", true).unwrap();
        let lineup = RealLineup {
            match_url: String::new(),
            formation: Some(formation),
            players,
            source: "Flashscore".to_owned(),
            match_date: None,
            measured: false,
        };
        // FotMob-style full names of Colo-Colo's squad (both Díaz included).
        let squad: Vec<String> = [
            "Fernando De Paul", "Jeyson Rojas", "Javier Méndez", "Iván Román", "Joaquín Sosa",
            "Francisco Marchant", "Cristián Díaz", "Tomás Alarcón", "Gonzalo Díaz",
            "Marcos Bolados", "Lautaro Pastrán", "Arturo Vidal", "Erick Wiemberg",
        ]
        .iter()
        .map(|n| n.to_string())
        .collect();
        assert_eq!(crate::lineup_consensus::squad_overlap(std::slice::from_ref(&lineup), &squad), 11);
        assert!(crate::lineup_consensus::lineups_fit_squad(&[lineup], &squad));
    }

    #[test]
    fn names_put_the_initial_first() {
        assert_eq!(display_name("Marchant F."), "F. Marchant");
        assert_eq!(display_name("Mac Allister F."), "F. Mac Allister");
        assert_eq!(display_name("Vozinha"), "Vozinha");
        assert_eq!(display_name("Pena Jorge"), "Pena Jorge");
        assert_eq!(display_name("Martinez J. A."), "J. A. Martinez");
        assert_eq!(display_name("Melivilu Fuentes C."), "C. Melivilu Fuentes");
    }

    #[test]
    fn search_picks_the_senior_club() {
        let payload = json!([
            {"id": "G02s4PCS", "name": "Colombia", "url": "colombia", "type": {"id": 2}, "sport": {"id": 1}, "gender": {"id": 1}},
            {"id": "th4HPIws", "name": "Colo Colo", "url": "colo-colo", "type": {"id": 2}, "sport": {"id": 1}, "gender": {"id": 1}},
            {"id": "yyyyyyyy", "name": "Colo Colo W", "url": "colo-colo", "type": {"id": 2}, "sport": {"id": 1}, "gender": {"id": 2}},
            {"id": "zzzzzzzz", "name": "Colo Colo U20", "url": "colo-colo", "type": {"id": 2}, "sport": {"id": 1}, "gender": {"id": 1}},
        ]);
        let t = best_team_from_search(&payload, "Colo-Colo").unwrap();
        assert_eq!((t.id.as_str(), t.slug.as_str()), ("th4HPIws", "colo-colo"));
        assert!(best_team_from_search(&payload, "Audax Italiano").is_none());
    }

    #[test]
    fn homonyms_are_all_candidates() {
        // Real search for "Deportes Recoleta" (4-dic-2026): Paraguay's Recoleta comes
        // first; Chile's only shows up when searching "Recoleta".
        let payload = json!([
            {"id": "bLphhbYf", "name": "Deportes Tolima", "url": "deportes-tolima", "type": {"id": 2}, "sport": {"id": 1}, "gender": {"id": 1}},
            {"id": "WhS2lQYL", "name": "Recoleta", "url": "recoleta", "type": {"id": 2}, "sport": {"id": 1}, "gender": {"id": 1}},
            {"id": "jc0w1RUn", "name": "Recoleta", "url": "recoleta", "type": {"id": 2}, "sport": {"id": 1}, "gender": {"id": 1}},
            {"id": "CMWIPFDi", "name": "Recoleta W", "url": "recoleta", "type": {"id": 2}, "sport": {"id": 1}, "gender": {"id": 2}},
        ]);
        let ids: Vec<String> = candidate_teams(&payload, "Deportes Recoleta").into_iter().map(|t| t.id).collect();
        assert_eq!(ids, vec!["WhS2lQYL", "jc0w1RUn"]);
    }

    #[test]
    fn team_links_and_urls_round_trip() {
        let t = parse_team_url("https://www.flashscore.com/team/colo-colo/th4HPIws/results/").unwrap();
        assert_eq!(t.link(), "th4HPIws|colo-colo");
        assert_eq!(FlashscoreTeam::from_link(&t.link()).unwrap().url(), "https://www.flashscore.com/team/colo-colo/th4HPIws/");
        assert!(parse_team_url("https://www.sofascore.com/team/football/x/1").is_none());
    }
}
