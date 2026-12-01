//! Fallback squad scrapers for clubs not listed in FotMob's catalog
//! (e.g., lower-division South American / Chilean clubs like Provincial Ovalle).
//!
//! Supported fallback providers:
//! - Wikipedia ES (`{{Jugador de fútbol|...}}` templates via MediaWiki API)
//! - Wikipedia EN (`{{Fs player|...}}` templates via MediaWiki API)
//! - Transfermarkt (via Jina Reader markdown extraction)
//! - BeSoccer (via Jina Reader markdown extraction)
//! - Direct custom URL per club (Wikipedia / Transfermarkt / BeSoccer / FotMob)

use std::sync::LazyLock;

use chrono::{Datelike, NaiveDate, Utc};
use fl_sources::http::{HttpClient, Request, RetryPolicy};
use fl_sources::model::{SquadMember, SquadSnapshot};
use fl_sources::supplemental::reader_url;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const WIKI_HEADERS: [(&str, &str); 2] = [
    (
        "User-Agent",
        "PES6DailyEdit/0.3 (https://github.com/javierchileno33/pes6-daily-updater)",
    ),
    ("Accept", "application/json, text/plain, */*"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FallbackSource {
    #[default]
    Auto,
    WikipediaEs,
    WikipediaEn,
    Transfermarkt,
    BeSoccer,
    None,
}

impl FallbackSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automático (Wikipedia ES → EN → Transfermarkt → BeSoccer)",
            Self::WikipediaEs => "Solo Wikipedia (Español)",
            Self::WikipediaEn => "Solo Wikipedia (Inglés)",
            Self::Transfermarkt => "Solo Transfermarkt",
            Self::BeSoccer => "Solo BeSoccer",
            Self::None => "Omitir clubes sin FotMob",
        }
    }

    pub fn parse_cli(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "wikipedia-es" | "wiki-es" | "es" => Some(Self::WikipediaEs),
            "wikipedia-en" | "wiki-en" | "en" => Some(Self::WikipediaEn),
            "transfermarkt" | "tm" => Some(Self::Transfermarkt),
            "besoccer" | "bs" => Some(Self::BeSoccer),
            "none" | "off" => Some(Self::None),
            _ => None,
        }
    }
}

/// Fetch a club's squad from fallback sources (or a user-supplied custom URL).
/// Returns `(SquadSnapshot, provider_label)` if at least 5 players were found.
pub async fn fetch_fallback_squad(
    http: &HttpClient,
    club_name: &str,
    club_index: usize,
    source: FallbackSource,
    custom_url: Option<&str>,
) -> Option<(SquadSnapshot, String)> {
    // 1. Custom URL takes top priority if provided
    if let Some(url) = custom_url.map(str::trim).filter(|u| !u.is_empty()) {
        if let Some(res) = fetch_from_custom_url(http, club_name, club_index, url).await {
            return Some(res);
        }
    }

    let order: &[FallbackSource] = match source {
        FallbackSource::Auto => &[
            FallbackSource::WikipediaEs,
            FallbackSource::WikipediaEn,
            FallbackSource::Transfermarkt,
            FallbackSource::BeSoccer,
        ],
        FallbackSource::WikipediaEs => &[FallbackSource::WikipediaEs],
        FallbackSource::WikipediaEn => &[FallbackSource::WikipediaEn],
        FallbackSource::Transfermarkt => &[FallbackSource::Transfermarkt],
        FallbackSource::BeSoccer => &[FallbackSource::BeSoccer],
        FallbackSource::None => &[],
    };

    for &provider in order {
        let attempt = match provider {
            FallbackSource::WikipediaEs => {
                fetch_wikipedia_es_squad(http, club_name, club_index).await
            }
            FallbackSource::WikipediaEn => {
                fetch_wikipedia_en_squad(http, club_name, club_index).await
            }
            FallbackSource::Transfermarkt => {
                fetch_markdown_squad(
                    http,
                    club_name,
                    club_index,
                    &format!(
                        "https://www.transfermarkt.es/schnellsuche/ergebnis/schnellsuche?query={}",
                        urlencode(club_name)
                    ),
                    "Transfermarkt",
                )
                .await
            }
            FallbackSource::BeSoccer => {
                let slug = fl_text::fold_text(club_name).replace(' ', "-");
                fetch_markdown_squad(
                    http,
                    club_name,
                    club_index,
                    &format!("https://es.besoccer.com/equipo/plantilla/{slug}"),
                    "BeSoccer",
                )
                .await
            }
            FallbackSource::Auto | FallbackSource::None => None,
        };
        if let Some(found) = attempt {
            return Some(found);
        }
    }
    None
}

async fn fetch_from_custom_url(
    http: &HttpClient,
    club_name: &str,
    club_index: usize,
    url: &str,
) -> Option<(SquadSnapshot, String)> {
    if url.contains("es.wikipedia.org/wiki/") {
        let title = url.split("es.wikipedia.org/wiki/").nth(1)?.split('#').next()?;
        return fetch_wikipedia_page_wikitext(http, "es", title, club_name, club_index, true).await;
    }
    if url.contains("en.wikipedia.org/wiki/") {
        let title = url.split("en.wikipedia.org/wiki/").nth(1)?.split('#').next()?;
        return fetch_wikipedia_page_wikitext(http, "en", title, club_name, club_index, false).await;
    }
    fetch_markdown_squad(http, club_name, club_index, url, "URL personalizada").await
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

async fn wikipedia_opensearch(http: &HttpClient, lang: &str, query: &str) -> Vec<String> {
    let url = format!(
        "https://{lang}.wikipedia.org/w/api.php?action=opensearch&search={}&limit=4&format=json",
        urlencode(query)
    );
    let req = Request::get(&url).headers(WIKI_HEADERS);
    let Ok(resp) = http.get_ok(&req, &RetryPolicy::NONE).await else {
        return Vec::new();
    };
    let Ok(val) = resp.json() else {
        return Vec::new();
    };
    val.get(1)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

async fn fetch_wikipedia_es_squad(
    http: &HttpClient,
    club_name: &str,
    club_index: usize,
) -> Option<(SquadSnapshot, String)> {
    let mut candidates = wikipedia_opensearch(http, "es", club_name).await;
    if candidates.is_empty() {
        candidates = wikipedia_opensearch(http, "es", &format!("{club_name} fútbol")).await;
    }
    for title in candidates.into_iter().take(3) {
        if let Some(res) =
            fetch_wikipedia_page_wikitext(http, "es", &urlencode(&title), club_name, club_index, true)
                .await
        {
            return Some(res);
        }
    }
    None
}

async fn fetch_wikipedia_en_squad(
    http: &HttpClient,
    club_name: &str,
    club_index: usize,
) -> Option<(SquadSnapshot, String)> {
    let mut candidates = wikipedia_opensearch(http, "en", club_name).await;
    if candidates.is_empty() {
        candidates = wikipedia_opensearch(http, "en", &format!("{club_name} F.C.")).await;
    }
    for title in candidates.into_iter().take(3) {
        if let Some(res) =
            fetch_wikipedia_page_wikitext(http, "en", &urlencode(&title), club_name, club_index, false)
                .await
        {
            return Some(res);
        }
    }
    None
}

async fn fetch_wikipedia_page_wikitext(
    http: &HttpClient,
    lang: &str,
    encoded_title: &str,
    club_name: &str,
    club_index: usize,
    spanish: bool,
) -> Option<(SquadSnapshot, String)> {
    let url = format!(
        "https://{lang}.wikipedia.org/w/api.php?action=parse&page={encoded_title}&redirects=1&prop=wikitext&format=json"
    );
    let req = Request::get(&url).headers(WIKI_HEADERS);
    let resp = http.get_ok(&req, &RetryPolicy::NONE).await.ok()?;
    let val: Value = resp.json().ok()?;
    let resolved_title = val
        .get("parse")
        .and_then(|p| p.get("title"))
        .and_then(|t| t.as_str())
        .unwrap_or(club_name);
    let wikitext = val
        .get("parse")
        .and_then(|p| p.get("wikitext"))
        .and_then(|w| w.get("*"))
        .and_then(|s| s.as_str())?;

    let members = if spanish {
        parse_wiki_es_players(wikitext)
    } else {
        parse_wiki_en_players(wikitext)
    };
    if members.len() < 5 {
        return None;
    }

    let source_url = format!(
        "https://{lang}.wikipedia.org/wiki/{}",
        urlencode(&resolved_title.replace(' ', "_"))
    );
    let label = if spanish {
        format!("Wikipedia ES ({resolved_title})")
    } else {
        format!("Wikipedia EN ({resolved_title})")
    };

    Some((
        SquadSnapshot {
            club_name: club_name.to_owned(),
            team_id_fotmob: -(club_index as i64 + 1), // synthetic negative ID for non-FotMob clubs
            members,
            source_url,
            complete: true,
            primary_league_id: None,
            formation: None,
            formation_source_url: String::new(),
        },
        label,
    ))
}

/// Strip MediaWiki link markup `[[Target|Display]]` -> `Display` and `[[Name]]` -> `Name`.
fn clean_wiki_link(raw: &str) -> String {
    static LINK_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\[\[(?:[^|\]]*\|)?([^\]]+)\]\]").unwrap());
    static REF_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<ref[^>]*>.*?</ref>|<ref[^/]*/>").unwrap());
    static TMPL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{[^}]+\}\}").unwrap());

    let no_ref = REF_RE.replace_all(raw, "");
    let unlinked = LINK_RE.replace_all(&no_ref, "$1");
    let no_tmpl = TMPL_RE.replace_all(&unlinked, "");
    no_tmpl
        .replace("'''", "")
        .replace("''", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn calc_age_from_dmy(day: u32, month: u32, year: i32) -> Option<u32> {
    let dob = NaiveDate::from_ymd_opt(year, month, day)?;
    let today = Utc::now().date_naive();
    let mut age = today.year() - dob.year();
    if (today.month(), today.day()) < (dob.month(), dob.day()) {
        age -= 1;
    }
    u32::try_from(age).ok().filter(|&a| (15..=46).contains(&a))
}

/// Parse Spanish Wikipedia `{{Jugador de fútbol|num=...|nac=...|nombre=...|pos=...|edad=...}}` rows.
pub fn parse_wiki_es_players(wikitext: &str) -> Vec<SquadMember> {
    static ROW_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\{\{\s*Jugador de f[úu]tbol\s*\|([^\n]+)\}\}").unwrap());
    static AGE_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\{\{\s*edad\s*\|\s*(\d{1,2})\s*\|\s*(\d{1,2})\s*\|\s*(\d{4})").unwrap());

    let mut members = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for cap in ROW_RE.captures_iter(wikitext) {
        let body = &cap[1];
        let mut name = String::new();
        let mut nac = String::new();
        let mut pos = String::new();
        let mut shirt: Option<u32> = None;
        let mut age: u32 = 0;

        // Extract {{edad|d|m|y}} before splitting on '|'
        if let Some(ac) = AGE_RE.captures(body) {
            if let (Ok(d), Ok(m), Ok(y)) = (
                ac[1].parse::<u32>(),
                ac[2].parse::<u32>(),
                ac[3].parse::<i32>(),
            ) {
                age = calc_age_from_dmy(d, m, y).unwrap_or(0);
            }
        }

        // Split top-level parameters respecting nested {{...}} and [[...]]
        for part in split_wiki_params(body) {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "nombre" => name = clean_wiki_link(val),
                "nac" | "nacionalidad" => nac = clean_wiki_link(val),
                "pos" | "posicion" | "posición" => {
                    pos = match val.to_ascii_uppercase().as_str() {
                        "POR" | "ARQ" | "GK" => "GK",
                        "DEF" | "DF" | "DFC" => "CB",
                        "LD" | "LI" | "LAT" => "SB",
                        "MED" | "MC" | "VOL" | "MF" => "CM",
                        "DEL" | "DC" | "FW" | "ST" => "CF",
                        other => other,
                    }
                    .to_owned();
                }
                "num" | "dorsal" => {
                    shirt = val.parse::<u32>().ok().filter(|&n| (1..=99).contains(&n));
                }
                "edad" if age == 0 => {
                    age = val.parse::<u32>().ok().filter(|&a| (15..=46).contains(&a)).unwrap_or(0);
                }
                _ => {}
            }
        }

        if name.len() >= 2 && seen.insert(fl_text::fold_text(&name)) {
            members.push(SquadMember {
                player_name: name,
                player_id_fotmob: None,
                position: pos,
                nationality: nac,
                age,
                shirt_number: shirt,
                ..SquadMember::default()
            });
        }
    }
    members
}

/// Parse English Wikipedia `{{Fs player|no=...|nat=...|pos=...|name=...}}` rows.
pub fn parse_wiki_en_players(wikitext: &str) -> Vec<SquadMember> {
    static ROW_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\{\{\s*Fs player2?\s*\|([^\n]+)\}\}").unwrap());

    let mut members = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for cap in ROW_RE.captures_iter(wikitext) {
        let body = &cap[1];
        let mut name = String::new();
        let mut nac = String::new();
        let mut pos = String::new();
        let mut shirt: Option<u32> = None;

        for part in split_wiki_params(body) {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "name" => name = clean_wiki_link(val),
                "nat" => nac = clean_wiki_link(val),
                "pos" => {
                    pos = match val.to_ascii_uppercase().as_str() {
                        "GK" => "GK",
                        "DF" => "CB",
                        "MF" => "CM",
                        "FW" => "CF",
                        other => other,
                    }
                    .to_owned();
                }
                "no" => {
                    shirt = val.parse::<u32>().ok().filter(|&n| (1..=99).contains(&n));
                }
                _ => {}
            }
        }

        if name.len() >= 2 && seen.insert(fl_text::fold_text(&name)) {
            members.push(SquadMember {
                player_name: name,
                player_id_fotmob: None,
                position: pos,
                nationality: nac,
                age: 0,
                shirt_number: shirt,
                ..SquadMember::default()
            });
        }
    }
    members
}

fn split_wiki_params(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth_brace = 0usize;
    let mut depth_bracket = 0usize;
    let mut start = 0usize;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'{' && bytes[i + 1] == b'{' {
            depth_brace += 1;
            i += 2;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'}' && bytes[i + 1] == b'}' {
            depth_brace = depth_brace.saturating_sub(1);
            i += 2;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'[' && bytes[i + 1] == b'[' {
            depth_bracket += 1;
            i += 2;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b']' && bytes[i + 1] == b']' {
            depth_bracket = depth_bracket.saturating_sub(1);
            i += 2;
            continue;
        }
        if bytes[i] == b'|' && depth_brace == 0 && depth_bracket == 0 {
            out.push(&s[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Generic best-effort squad table parser via Jina Reader for Transfermarkt / BeSoccer / custom URLs.
async fn fetch_markdown_squad(
    http: &HttpClient,
    club_name: &str,
    club_index: usize,
    target_url: &str,
    provider: &str,
) -> Option<(SquadSnapshot, String)> {
    let url = reader_url(target_url);
    let req = Request::get(&url).headers(WIKI_HEADERS);
    let resp = http.get_ok(&req, &RetryPolicy::NONE).await.ok()?;
    let md = resp.text();
    let members = parse_markdown_squad_rows(&md);
    if members.len() < 5 {
        return None;
    }
    Some((
        SquadSnapshot {
            club_name: club_name.to_owned(),
            team_id_fotmob: -(club_index as i64 + 1),
            members,
            source_url: target_url.to_owned(),
            complete: true,
            primary_league_id: None,
            formation: None,
            formation_source_url: String::new(),
        },
        provider.to_owned(),
    ))
}

fn parse_markdown_squad_rows(md: &str) -> Vec<SquadMember> {
    static LINK_NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\[([A-ZÁÉÍÓÚÑ][^\[\]]{2,35})\]\(").unwrap());
    let mut members = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for line in md.lines() {
        if !line.contains('|') {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        let pos = if upper.contains("PORTERO") || upper.contains("GOALKEEPER") || upper.contains("| GK |") || upper.contains("| POR |") {
            "GK"
        } else if upper.contains("DEFENSA") || upper.contains("CENTRE-BACK") || upper.contains("| CB |") || upper.contains("| DEF |") {
            "CB"
        } else if upper.contains("LATERAL") || upper.contains("LEFT-BACK") || upper.contains("RIGHT-BACK") {
            "SB"
        } else if upper.contains("PIVOTE") || upper.contains("DEFENSIVE MIDFIELD") || upper.contains("| DM |") {
            "DM"
        } else if upper.contains("MEDIOCENTRO") || upper.contains("CENTRAL MIDFIELD") || upper.contains("| CM |") || upper.contains("| MED |") {
            "CM"
        } else if upper.contains("EXTREMO") || upper.contains("WINGER") || upper.contains("| LW |") || upper.contains("| RW |") {
            "WG"
        } else if upper.contains("DELANTERO") || upper.contains("CENTRE-FORWARD") || upper.contains("| CF |") || upper.contains("| DEL |") {
            "CF"
        } else {
            continue;
        };

        if let Some(cap) = LINK_NAME.captures(line) {
            let name = cap[1].trim().to_owned();
            if name.split_whitespace().count() <= 4
                && !name.contains("http")
                && seen.insert(fl_text::fold_text(&name))
            {
                let shirt = line
                    .split('|')
                    .nth(1)
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .filter(|&n| (1..=99).contains(&n));
                members.push(SquadMember {
                    player_name: name,
                    player_id_fotmob: None,
                    position: pos.to_owned(),
                    nationality: String::new(),
                    age: 0,
                    shirt_number: shirt,
                    ..SquadMember::default()
                });
            }
        }
    }
    members
}
