//! On-demand Transfermarkt club scraper (used when the user explicitly pastes a
//! Transfermarkt club URL or links an entire league from Transfermarkt).
//!
//! Full 17-factor PES 6 stat & lineup model from 3 expanded Transfermarkt pages (fetched in
//! parallel and cached 12h on disk):
//! 1. `/<slug>/leistungsdaten/verein/<id>/plus/1` — country, division tier, table position,
//!    total club value, in_squad, appearances, goals, assists, cards, subs on/off, PPG, minutes.
//! 2. `/<slug>/kader/verein/<id>/plus/1` — real height, preferred foot, joined year,
//!    individual market value, and official captain (`kapitaenicon`).
//! 3. `/<slug>/spielplandatum/verein/<id>/plus/1` — modal formation + team GF/PJ & GC/PJ.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration as StdDuration, SystemTime};

use fl_sources::http::{HttpClient, Request, RetryPolicy};
use fl_sources::model::{SquadMember, SquadSnapshot};
use regex::Regex;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};

use crate::paths::{app_data_dir, cache_dir};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransfermarktClubRef {
    pub slug: String,
    pub verein_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransfermarktClubResult {
    pub snapshot: SquadSnapshot,
    pub captain: Option<String>,
    pub context_label: String,
}

/// Extract `(slug, verein_id)` from any Transfermarkt club URL, e.g.:
/// - `https://www.transfermarkt.com/ac-colina/leistungsdaten/verein/71953`
/// - `https://www.transfermarkt.es/ac-colina/startseite/verein/71953/saison_id/2025`
/// - `https://www.transfermarkt.com/ac-colina/kader/verein/71953`
pub fn parse_transfermarkt_club_url(raw: &str) -> Option<TransfermarktClubRef> {
    let s = raw.trim();
    if !s.to_ascii_lowercase().contains("transfermarkt.") {
        return None;
    }
    let re = Regex::new(r"(?i)transfermarkt\.[^/]+/([^/]+)/[^/]+/verein/(\d+)").ok()?;
    let caps = re.captures(s)?;
    let slug = caps.get(1)?.as_str().trim().to_owned();
    let verein_id = caps.get(2)?.as_str().parse::<i64>().ok()?;
    if slug.is_empty() || verein_id <= 0 {
        return None;
    }
    Some(TransfermarktClubRef { slug, verein_id })
}

fn tm_clubs_path() -> PathBuf {
    app_data_dir().join("transfermarkt_clubs.json")
}

pub fn load_transfermarkt_clubs() -> HashMap<String, TransfermarktClubRef> {
    let Ok(text) = std::fs::read_to_string(tm_clubs_path()) else {
        return HashMap::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_transfermarkt_clubs(map: &HashMap<String, TransfermarktClubRef>) {
    let path = tm_clubs_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(map) {
        let _ = std::fs::write(&path, json);
    }
}

fn tm_cache_path(verein_id: i64) -> PathBuf {
    cache_dir()
        .join("transfermarkt")
        .join(format!("tm_v12_{verein_id}.json"))
}

fn read_cached_tm(path: &Path, ttl: StdDuration) -> Option<TransfermarktClubResult> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    if SystemTime::now().duration_since(modified).ok()? > ttl {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_cached_tm(path: &Path, res: &TransfermarktClubResult) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(res) {
        let _ = std::fs::write(path, json);
    }
}

/// Map Transfermarkt position text (EN/ES) to `(coarse_pos, detailed_code)`.
fn map_tm_position(raw: &str) -> (&'static str, Option<&'static str>) {
    let p = raw.trim().to_ascii_lowercase();
    if p.contains("goalkeeper") || p.contains("portero") {
        ("GK", Some("GK"))
    } else if p.contains("centre-back")
        || p.contains("center-back")
        || p.contains("defensa central")
    {
        ("DEF", Some("CB"))
    } else if p.contains("left-back") || p.contains("lateral izquierdo") {
        ("DEF", Some("LB"))
    } else if p.contains("right-back") || p.contains("lateral derecho") {
        ("DEF", Some("RB"))
    } else if p.contains("defender") || p.contains("defensa") {
        ("DEF", Some("CB"))
    } else if p.contains("defensive midfield") || p.contains("pivote") {
        ("MID", Some("CDM"))
    } else if p.contains("attacking midfield") || p.contains("mediocentro ofensivo") {
        ("MID", Some("CAM"))
    } else if p.contains("left midfield") || p.contains("interior izquierdo") {
        ("MID", Some("LM"))
    } else if p.contains("right midfield") || p.contains("interior derecho") {
        ("MID", Some("RM"))
    } else if p.contains("central midfield") || p.contains("midfield") || p.contains("mediocentro")
    {
        ("MID", Some("CM"))
    } else if p.contains("left winger") || p.contains("extremo izquierdo") {
        ("FWD", Some("LW"))
    } else if p.contains("right winger") || p.contains("extremo derecho") {
        ("FWD", Some("RW"))
    } else if p.contains("second striker") || p.contains("mediapunta") {
        ("FWD", Some("SS"))
    } else if p.contains("centre-forward")
        || p.contains("center-forward")
        || p.contains("delantero")
        || p.contains("striker")
    {
        ("FWD", Some("ST"))
    } else {
        ("MID", None)
    }
}

fn parse_u32_cell(raw: &str) -> u32 {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().unwrap_or(0)
}

fn parse_f64_cell(raw: &str) -> Option<f64> {
    let cleaned = raw.trim().replace(',', ".");
    if cleaned.is_empty() || cleaned == "-" {
        return None;
    }
    cleaned.parse::<f64>().ok()
}

fn parse_height_cm(raw: &str) -> Option<u16> {
    // Formats like "1,83m", "1.83 m", "183 cm"
    let s = raw.trim().to_ascii_lowercase();
    if !s.contains('m') {
        return None;
    }
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    let v = digits.parse::<u16>().ok()?;
    (150..=215).contains(&v).then_some(v)
}

fn parse_joined_year(raw: &str) -> Option<i32> {
    // Formats like "12/03/2026" or "Jul 1, 2023"
    let re = Regex::new(r"\b(19\d{2}|20\d{2})\b").ok()?;
    re.captures(raw)?.get(1)?.as_str().parse::<i32>().ok()
}

/// First-division PES 6 OVR baseline by country (based on FIFA ranking & domestic league strength).
fn country_first_tier_base_ovr(country: &str) -> i32 {
    match country.trim().to_ascii_lowercase().as_str() {
        "england" | "spain" => 79,
        "germany" | "italy" | "france" => 78,
        "brazil" | "portugal" | "netherlands" => 75,
        "argentina" | "belgium" | "turkey" | "mexico" | "united states" | "usa"
        | "saudi arabia" | "russia" => 74,
        "colombia" | "uruguay" | "chile" | "ecuador" | "scotland" | "switzerland" | "austria"
        | "denmark" | "greece" | "croatia" | "serbia" | "japan" | "south korea"
        | "czech republic" | "czechia" | "poland" | "ukraine" => 72,
        "paraguay" | "peru" | "norway" | "sweden" | "romania" | "hungary" | "israel"
        | "morocco" | "egypt" | "south africa" | "australia" | "iran" | "qatar" => 70,
        "bolivia" | "venezuela" | "costa rica" | "honduras" | "panama" | "guatemala"
        | "el salvador" | "canada" | "ireland" | "finland" | "iceland" => 68,
        _ => 69,
    }
}

/// Parse club context (country, division tier 1..4, table position, total market value EUR)
/// from Transfermarkt's header HTML.
fn parse_tm_club_context(html_str: &str) -> (String, u8, Option<u8>, i64) {
    let doc = Html::parse_document(html_str);
    let country = Selector::parse("div.data-header__club-info img.flaggenrahmen")
        .ok()
        .and_then(|sel| doc.select(&sel).next())
        .and_then(|img| img.value().attr("title"))
        .unwrap_or("")
        .trim()
        .to_owned();

    let header_text = Selector::parse("div.data-header__club-info")
        .ok()
        .and_then(|sel| doc.select(&sel).next())
        .map(|el| el.text().collect::<String>())
        .unwrap_or_default();
    let hl = header_text.to_ascii_lowercase();
    let tier: u8 = if hl.contains("first tier")
        || hl.contains("primera división")
        || hl.contains("1. liga")
    {
        1
    } else if hl.contains("third tier") {
        3
    } else if hl.contains("fourth tier") || hl.contains("fifth tier") || hl.contains("sixth tier") {
        4
    } else if hl.contains("second tier") || hl.contains("segunda división") {
        2
    } else {
        2
    };

    let table_pos = Regex::new(r"(?is)(?:Table position|Posición en la tabla):\s*(\d+)")
        .ok()
        .and_then(|re| re.captures(&header_text))
        .and_then(|c| c.get(1)?.as_str().parse::<u8>().ok());

    let mv_text = Selector::parse(
        "a.data-header__market-value-wrapper, div.data-header__market-value-wrapper",
    )
    .ok()
    .and_then(|sel| doc.select(&sel).next())
    .map(|el| el.text().collect::<String>())
    .unwrap_or_default();
    let total_mv_eur = parse_eur_value(&mv_text);

    (country, tier, table_pos, total_mv_eur)
}

/// Parse a Transfermarkt market value in any supported currency (`€`, `£`, `$`, `R$`, `CHF`),
/// with prefix or suffix currency and EN/ES/DE unit suffixes (`bn`, `m`, `mill.`, `mio.`, `k`,
/// `th.`, `mil`, `tsd.`), converting everything cleanly into EUR.
fn parse_eur_value(raw: &str) -> i64 {
    let s = raw.trim();
    if s.is_empty() || s == "-" {
        return 0;
    }
    let lower = s.to_ascii_lowercase();
    let fx_to_eur = if lower.contains("r$") || lower.contains("brl") {
        0.16
    } else if s.contains('£') || lower.contains("gbp") {
        1.17
    } else if s.contains('$') || lower.contains("usd") {
        0.92
    } else if lower.contains("chf") {
        1.05
    } else if s.contains('€') || lower.contains("eur") {
        1.0
    } else {
        return 0;
    };

    let re = match Regex::new(r"(?i)(\d+(?:[.,]\d+)?)\s*(bn|mill\.?|mio\.?|m|th\.?|tsd\.?|mil|k)?")
    {
        Ok(r) => r,
        Err(_) => return 0,
    };
    let Some(caps) = re.captures(s) else {
        return 0;
    };
    let num_str = caps
        .get(1)
        .map(|m| m.as_str().replace(',', "."))
        .unwrap_or_default();
    let val: f64 = num_str.parse().unwrap_or(0.0);
    let unit = caps
        .get(2)
        .map(|m| m.as_str().trim_end_matches('.').to_ascii_lowercase())
        .unwrap_or_default();
    let mult = match unit.as_str() {
        "bn" => 1_000_000_000.0,
        "m" | "mill" | "mio" => 1_000_000.0,
        "k" | "th" | "mil" | "tsd" => 1_000.0,
        _ => 1.0,
    };
    (val * mult * fx_to_eur).round() as i64
}

/// Compute the club's baseline PES 6 OVR from FIFA country strength, division tier,
/// total club market value, and expanded league table position curve.
fn compute_club_base_ovr(country: &str, tier: u8, table_pos: Option<u8>, total_mv_eur: i64) -> i32 {
    let mut base = country_first_tier_base_ovr(country);
    base += match tier {
        1 => 0,
        2 => -4,
        3 => -8,
        _ => -11,
    };
    base += if total_mv_eur >= 500_000_000 {
        7
    } else if total_mv_eur >= 150_000_000 {
        5
    } else if total_mv_eur >= 50_000_000 {
        3
    } else if total_mv_eur >= 15_000_000 {
        2
    } else if total_mv_eur >= 5_000_000 {
        1
    } else {
        0
    };
    // Expanded table position curve (+3 down to -2)
    if let Some(pos) = table_pos {
        base += match pos {
            1 => 3,
            2..=3 => 2,
            4..=6 => 1,
            7..=11 => 0,
            12..=14 => -1,
            _ => -2,
        };
    }
    base.clamp(58, 88)
}

#[derive(Default)]
struct KaderExtra {
    height_cm: Option<u16>,
    foot: Option<String>,
    joined_year: Option<i32>,
    market_value_eur: i64,
    is_captain: bool,
}

/// Parse `/<slug>/kader/verein/<id>/plus/1` for height, foot, joined year,
/// individual market value, and official captain (`kapitaenicon`).
fn parse_kader_plus_html(html_str: &str) -> HashMap<String, KaderExtra> {
    let mut map = HashMap::new();
    let doc = Html::parse_document(html_str);
    let Ok(row_sel) = Selector::parse("table.items > tbody > tr") else {
        return map;
    };
    let Ok(name_desktop_sel) = Selector::parse("td.hauptlink span.hide-for-small a") else {
        return map;
    };
    let Ok(name_fallback_sel) = Selector::parse("td.hauptlink a") else {
        return map;
    };
    let Ok(td_sel) = Selector::parse("td") else {
        return map;
    };
    let Ok(cap_sel) = Selector::parse(
        "span.kapitaenicon-table, span[title*=\"Captain\"], span[title*=\"Capit\"]",
    ) else {
        return map;
    };

    for row in doc.select(&row_sel) {
        let name_el = row
            .select(&name_desktop_sel)
            .next()
            .or_else(|| row.select(&name_fallback_sel).next());
        let name = name_el
            .map(|el| el.text().collect::<String>().trim().to_owned())
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let fold = fl_text::fold_text(&name);
        let mut extra = KaderExtra {
            is_captain: row.select(&cap_sel).next().is_some(),
            ..KaderExtra::default()
        };

        for td in row.select(&td_sel) {
            let txt = td.text().collect::<String>();
            let t = txt.trim();
            if extra.height_cm.is_none() {
                if let Some(h) = parse_height_cm(t) {
                    extra.height_cm = Some(h);
                    continue;
                }
            }
            if extra.foot.is_none() {
                match t.to_ascii_lowercase().as_str() {
                    "left" | "izquierdo" => {
                        extra.foot = Some("Left".to_owned());
                        continue;
                    }
                    "right" | "derecho" => {
                        extra.foot = Some("Right".to_owned());
                        continue;
                    }
                    "both" | "ambidiestro" => {
                        extra.foot = Some("Both".to_owned());
                        continue;
                    }
                    _ => {}
                }
            }
            if extra.joined_year.is_none() && t.contains('/') && !t.contains('(') {
                extra.joined_year = parse_joined_year(t);
            }
            if (t.contains('€') || t.contains('£') || t.contains('$') || t.contains("CHF"))
                && td.value().classes().any(|c| c == "rechts")
            {
                let mv = parse_eur_value(t);
                if mv > 0 {
                    extra.market_value_eur = mv;
                }
            }
        }

        map.insert(fold, extra);
    }
    map
}

struct FixturesSummary {
    modal_formation: Option<String>,
    /// Most recent formation recorded anywhere in the season's played matches
    /// (fallback only when neither the last 5 matches nor Sofascore have one).
    last_recorded_formation: Option<String>,
    gf_per_game: Option<f64>,
    ga_per_game: Option<f64>,
    recent_match_urls: Vec<String>,
}

fn extract_tm_player_id(href: &str) -> Option<String> {
    let (_, rest) = href.split_once("/profil/spieler/")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    (!digits.is_empty()).then_some(digits)
}

fn pick_modal_formation<'a>(forms: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut counts: HashMap<&'a str, (usize, usize)> = HashMap::new();
    for (idx, f) in forms.enumerate() {
        counts
            .entry(f)
            .and_modify(|(c, last)| {
                *c += 1;
                *last = idx;
            })
            .or_insert((1, idx));
    }
    counts
        .into_iter()
        .max_by_key(|(_, (cnt, last))| (*cnt, *last))
        .map(|(f, _)| f.to_owned())
}

/// Extract modal formation (from the last 5 played matches), team GF/PJ + GC/PJ,
/// and up to 5 recent match report URLs from Transfermarkt expanded fixtures HTML
/// (`/spielplandatum/verein/<id>/plus/1`).
fn parse_fixtures_summary_html(html_str: &str) -> FixturesSummary {
    let doc = Html::parse_document(html_str);
    let mut gf = 0u32;
    let mut ga = 0u32;
    let mut played = 0u32;
    let mut all_forms: Vec<String> = Vec::new();
    let mut played_rows: Vec<(Option<String>, Option<String>)> = Vec::new();

    if let (Ok(tr_sel), Ok(td_sel), Ok(a_sel), Ok(score_re), Ok(form_re)) = (
        Selector::parse("div.responsive-table table tbody tr"),
        Selector::parse("td"),
        Selector::parse("a[href]"),
        Regex::new(r"^(\d+)\s*:\s*(\d+)$"),
        Regex::new(r"^([345]-[1-5]-[1-5](?:-[1-3])?)\b"),
    ) {
        for tr in doc.select(&tr_sel) {
            let mut venue: Option<&str> = None;
            let mut score: Option<(u32, u32)> = None;
            let mut row_form: Option<String> = None;
            let mut report_url: Option<String> = None;

            for td in tr.select(&td_sel) {
                let txt = td.text().collect::<String>();
                let t = txt.trim();
                if t == "H" || t == "A" {
                    venue = Some(if t == "H" { "H" } else { "A" });
                } else if let Some(c) = score_re.captures(t) {
                    if let (Ok(a), Ok(b)) = (c[1].parse::<u32>(), c[2].parse::<u32>()) {
                        score = Some((a, b));
                    }
                } else if row_form.is_none() {
                    if let Some(caps) = form_re.captures(t) {
                        row_form = Some(caps[1].to_owned());
                    }
                }
                if report_url.is_none() {
                    for a in td.select(&a_sel) {
                        if let Some(href) = a.value().attr("href") {
                            if href.contains("/index/spielbericht/") {
                                let path = href.split('#').next().unwrap_or(href);
                                report_url = Some(if path.starts_with("http") {
                                    path.to_owned()
                                } else {
                                    format!("https://www.transfermarkt.com{path}")
                                });
                                break;
                            }
                        }
                    }
                }
            }

            if let Some((s1, s2)) = score {
                if let Some(v) = venue {
                    if v == "H" {
                        gf += s1;
                        ga += s2;
                    } else {
                        gf += s2;
                        ga += s1;
                    }
                    played += 1;
                }
                if let Some(ref f) = row_form {
                    all_forms.push(f.clone());
                }
                played_rows.push((row_form, report_url));
            }
        }
    }

    // Prefer the modal formation over the last 5 played matches; fall back to all played matches.
    let last_5_forms: Vec<&str> = played_rows
        .iter()
        .rev()
        .take(5)
        .filter_map(|(f, _)| f.as_deref())
        .collect();
    // Only the last 5 played matches count. Lower leagues (e.g. Chile's Segunda, CL2F)
    // have a formation on Transfermarkt for very few matches; falling back to the whole
    // season picked one stale entry from months ago (usually 4-2-3-1) for most clubs.
    // When none of the last 5 has one, the formation is derived from the XI instead.
    let last_recorded_formation = all_forms.last().cloned();
    let modal_formation = if !last_5_forms.is_empty() {
        // Iterate oldest -> newest among the last 5 so ties break to most recent.
        pick_modal_formation(last_5_forms.into_iter().rev())
    } else {
        None
    };

    let recent_match_urls: Vec<String> = played_rows
        .into_iter()
        .rev()
        .filter_map(|(_, url)| url)
        .take(5)
        .collect();

    let (gf_per_game, ga_per_game) = if played >= 3 {
        (
            Some(f64::from(gf) / f64::from(played)),
            Some(f64::from(ga) / f64::from(played)),
        )
    } else {
        (None, None)
    };

    FixturesSummary {
        modal_formation,
        last_recorded_formation,
        gf_per_game,
        ga_per_game,
        recent_match_urls,
    }
}

/// Extract a club's formation and starting XI Transfermarkt player IDs from a
/// Transfermarkt match report page (`/spielbericht/index/spielbericht/<id>`).
#[cfg_attr(not(test), allow(dead_code))]
fn parse_tm_match_report_lineup(html_str: &str, verein_id: &str) -> (Option<String>, Vec<String>) {
    let (f, ids, _) = parse_tm_match_report_lineup_spots(html_str, verein_id);
    (f, ids)
}

/// Like [`parse_tm_match_report_lineup`], plus every starter's pitch location from the
/// pitch drawing (`formation-player-container style="top: T%; left: L%"`, team attacking
/// upwards: depth = 1 - T/100, side = (L + 10)/100 with the right touchline at 1).
fn parse_tm_match_report_lineup_spots(
    html_str: &str,
    verein_id: &str,
) -> (Option<String>, Vec<String>, Vec<fl_sources::model::LineupSpot>) {
    let form_re = Regex::new(r"^\s*([345]-[1-5]-[1-5](?:-[1-3])?)\b").expect("static regex");
    let player_re =
        Regex::new(r#"<span class="formation-number-name"[^>]*>\s*<a[^>]*href="([^"]*)"#)
            .expect("static regex");
    let verein_re = Regex::new(r"/verein/(\d+)").expect("static regex");

    // Each team's lineup box is "<team header link .../verein/<id>...> Starting Line-up: <form>".
    // The page header above the first box links BOTH clubs, so "does the text before it
    // mention our club" picks the home box for away matches (opponent's XI and formation).
    // Use the club linked *closest* before each "Starting Line-up:" instead.
    let marker = "Starting Line-up:";
    let positions: Vec<usize> = html_str.match_indices(marker).map(|(i, _)| i).collect();
    for (n, &pos) in positions.iter().enumerate() {
        let before = &html_str[..pos];
        let owner = verein_re
            .captures_iter(before)
            .last()
            .map(|c| c[1].to_owned());
        if owner.as_deref() != Some(verein_id) {
            continue;
        }
        let chunk_end = positions.get(n + 1).copied().unwrap_or(html_str.len());
        let chunk = &html_str[pos + marker.len()..chunk_end];
        let formation = form_re.captures(chunk).map(|c| c[1].to_owned());
        // "Substitutes" is the header of the column right next to "Starting Line-up:",
        // so cutting there left an empty pitch (0 starters). Bench players are listed in
        // the `bench-table` (no `formation-number-name`), so cut there instead.
        let pitch_end = chunk.find("bench-table").unwrap_or(chunk.len());
        let pitch = &chunk[..pitch_end];
        let mut starter_ids = Vec::new();
        for caps in player_re.captures_iter(pitch) {
            if let Some(pid) = extract_tm_player_id(&caps[1]) {
                if !starter_ids.contains(&pid) {
                    starter_ids.push(pid);
                }
            }
        }
        let pos_re = Regex::new(r"top:\s*([\d.]+)%;\s*left:\s*([\d.]+)%").expect("static regex");
        let link_re = Regex::new(r#"<a[^>]*href="([^"]*/profil/spieler/\d+)"[^>]*>([^<]*)</a>"#)
            .expect("static regex");
        let mut spots = Vec::new();
        for piece in pitch.split("formation-player-container").skip(1) {
            let Some(pc) = pos_re.captures(piece) else { continue };
            let Some(lc) = link_re.captures(piece) else { continue };
            let (Ok(top), Ok(left)) = (pc[1].parse::<f32>(), pc[2].parse::<f32>()) else {
                continue;
            };
            let name = lc[2].trim().to_owned();
            if name.is_empty() {
                continue;
            }
            spots.push(fl_sources::model::LineupSpot {
                name,
                source_id: extract_tm_player_id(&lc[1]).and_then(|p| p.parse().ok()),
                depth: ((100.0 - top) / 100.0).clamp(0.0, 1.0),
                side: ((left + 10.0) / 100.0).clamp(0.0, 1.0),
                usual_line: None,
                captain: piece.contains("kapitaenicon"),
            });
        }
        // The deepest player is the goalkeeper.
        if let Some(gk) = spots
            .iter_mut()
            .min_by(|a, b| a.depth.total_cmp(&b.depth))
        {
            gk.usual_line = Some(0);
        }
        return (formation, starter_ids, spots);
    }
    (None, Vec::new(), Vec::new())
}

/// Usual line (0 GK, 1 DEF, 2 MID, 3 FWD) from a Transfermarkt squad position code.
fn usual_line_of(pos: &str) -> Option<u8> {
    match pos {
        "GK" => Some(0),
        "CB" | "LB" | "RB" | "DEF" => Some(1),
        "CDM" | "CM" | "CAM" | "LM" | "RM" | "MID" => Some(2),
        "LW" | "RW" | "ST" | "SS" | "FWD" => Some(3),
        _ => None,
    }
}

/// Build a `D-M-(A)-F` formation from the Transfermarkt positions of the 10 outfield
/// starters (codes from [`map_tm_position`]: CB/LB/RB, CDM, CM/LM/RM, CAM, LW/RW, ST/SS).
fn formation_from_positions(codes: &[&str]) -> Option<String> {
    if codes.len() != 10 {
        return None;
    }
    let count = |set: &[&str]| codes.iter().filter(|c| set.contains(c)).count();
    let d = count(&["CB", "LB", "RB"]);
    let dm = count(&["CDM"]);
    let cm = count(&["CM", "LM", "RM"]);
    let am = count(&["CAM"]);
    let w = count(&["LW", "RW"]);
    let f = count(&["ST", "SS"]);
    if !(3..=5).contains(&d) {
        return None;
    }
    let groups: Vec<usize> = if f == 0 {
        // No pure striker: the most advanced line acts as the front line.
        vec![d, dm + cm, am + w]
    } else if w >= 2 && am == 0 {
        // Two wingers next to the striker(s): 4-3-3 / 3-4-3 style.
        vec![d, dm + cm, w + f]
    } else if am + w > 0 {
        // Attacking line behind the striker(s): 4-2-3-1 / 4-4-1-1 / 3-4-2-1 style.
        vec![d, dm + cm, am + w, f]
    } else {
        vec![d, dm + cm, f]
    };
    let groups: Vec<usize> = groups.into_iter().filter(|&g| g > 0).collect();
    let last = *groups.last()?;
    if groups.len() < 3 || last > 3 || groups.iter().any(|&g| g > 5) || groups.iter().sum::<usize>() != 10 {
        return None;
    }
    Some(
        groups
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join("-"),
    )
}

struct RawPlayerRow {
    member: SquadMember,
    tm_player_id: Option<String>,
    in_squad: u32,
    appearances: u32,
    subs_on: u32,
    subs_off: u32,
    ppg: Option<f64>,
    minutes: u32,
    joined_year: Option<i32>,
    is_captain_icon: bool,
}

/// Parse `/leistungsdaten/verein/<id>/plus/1` + merge `kader/plus/1` + `fixtures` into the
/// complete 17-factor PES 6 squad model.
fn build_full_tm_squad(
    stats_html: &str,
    kader_map: &HashMap<String, KaderExtra>,
    fix: &FixturesSummary,
    recent_starters: &HashMap<String, (usize, usize)>,
) -> (
    Vec<SquadMember>,
    Vec<String>,
    Option<String>,
    String,
    u8,
    HashMap<String, String>,
) {
    let (country, tier, table_pos, total_mv_eur) = parse_tm_club_context(stats_html);
    let club_base_ovr = compute_club_base_ovr(&country, tier, table_pos, total_mv_eur);

    let mut ctx_parts = Vec::new();
    if !country.is_empty() {
        ctx_parts.push(country.clone());
    }
    ctx_parts.push(format!("T{tier}"));
    if let Some(pos) = table_pos {
        ctx_parts.push(format!("#{pos}"));
    }
    let context_label = ctx_parts.join(" ");

    let doc = Html::parse_document(stats_html);
    let Ok(row_sel) = Selector::parse("table.items > tbody > tr") else {
        return (
            Vec::new(),
            Vec::new(),
            None,
            context_label,
            club_base_ovr as u8,
            HashMap::new(),
        );
    };
    let Ok(num_sel) = Selector::parse("div.rn_nummer") else {
        return (
            Vec::new(),
            Vec::new(),
            None,
            context_label,
            club_base_ovr as u8,
            HashMap::new(),
        );
    };
    let Ok(name_desktop_sel) = Selector::parse("td.hauptlink span.hide-for-small a") else {
        return (
            Vec::new(),
            Vec::new(),
            None,
            context_label,
            club_base_ovr as u8,
            HashMap::new(),
        );
    };
    let Ok(name_fallback_sel) = Selector::parse("td.hauptlink a") else {
        return (
            Vec::new(),
            Vec::new(),
            None,
            context_label,
            club_base_ovr as u8,
            HashMap::new(),
        );
    };
    let Ok(inline_tr_sel) = Selector::parse("table.inline-table tr") else {
        return (
            Vec::new(),
            Vec::new(),
            None,
            context_label,
            club_base_ovr as u8,
            HashMap::new(),
        );
    };
    let Ok(flag_sel) = Selector::parse("img.flaggenrahmen") else {
        return (
            Vec::new(),
            Vec::new(),
            None,
            context_label,
            club_base_ovr as u8,
            HashMap::new(),
        );
    };
    let Ok(td_sel) = Selector::parse("td") else {
        return (
            Vec::new(),
            Vec::new(),
            None,
            context_label,
            club_base_ovr as u8,
            HashMap::new(),
        );
    };

    let mut rows: Vec<RawPlayerRow> = Vec::new();
    let mut seen = HashSet::new();

    for row in doc.select(&row_sel) {
        let name_el = row
            .select(&name_desktop_sel)
            .next()
            .or_else(|| row.select(&name_fallback_sel).next());
        let name = name_el
            .map(|el| el.text().collect::<String>().trim().to_owned())
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let tm_player_id = name_el
            .and_then(|el| el.value().attr("href"))
            .and_then(extract_tm_player_id);
        let fold = fl_text::fold_text(&name);
        if !seen.insert(fold.clone()) {
            continue;
        }

        let shirt_number = row
            .select(&num_sel)
            .next()
            .and_then(|el| el.text().collect::<String>().trim().parse::<u32>().ok())
            .filter(|&n| (1..=99).contains(&n));

        let pos_raw = row
            .select(&inline_tr_sel)
            .nth(1)
            .map(|tr| tr.text().collect::<String>().trim().to_owned())
            .unwrap_or_default();
        let (coarse_pos, detailed) = map_tm_position(&pos_raw);
        let position = detailed.unwrap_or(coarse_pos);
        let extra_positions = detailed.map(|d| vec![d.to_owned()]).unwrap_or_default();

        let nationality = row
            .select(&flag_sel)
            .next()
            .and_then(|img| img.value().attr("title"))
            .unwrap_or("")
            .trim()
            .to_owned();

        // Collect direct stat cells after the inline-table (in leistungsdaten/plus/1):
        // [Age, Nat, InSquad, Apps, Goals, Assists, Yellow, 2ndYellow, Red, SubsOn, SubsOff, PPG, Mins]
        let direct_tds: Vec<String> = row
            .children()
            .filter_map(scraper::ElementRef::wrap)
            .filter(|el| el.value().name() == "td")
            .map(|td| td.text().collect::<String>().trim().to_owned())
            .collect();

        // Find index of Age cell (usually index 2)
        let age = direct_tds
            .get(2)
            .map(|s| parse_u32_cell(s))
            .filter(|&a| (15..=48).contains(&a))
            .unwrap_or(0);

        // In /plus/1 there are 15 direct <td>s:
        // 0=#, 1=Player, 2=Age, 3=Nat, 4=InSquad, 5=Apps, 6=Goals, 7=Assists,
        // 8=Yellow, 9=2ndYellow, 10=Red, 11=SubsOn, 12=SubsOff, 13=PPG, 14=Minutes
        let (
            in_squad,
            appearances,
            goals,
            assists,
            ycards,
            rcards,
            subs_on,
            subs_off,
            ppg,
            minutes,
        ) = if direct_tds.len() >= 15 {
            let y1 = parse_u32_cell(&direct_tds[8]);
            let y2 = parse_u32_cell(&direct_tds[9]);
            let red = parse_u32_cell(&direct_tds[10]);
            (
                parse_u32_cell(&direct_tds[4]),
                parse_u32_cell(&direct_tds[5]),
                parse_u32_cell(&direct_tds[6]),
                parse_u32_cell(&direct_tds[7]),
                y1 + y2,
                red + y2,
                parse_u32_cell(&direct_tds[11]),
                parse_u32_cell(&direct_tds[12]),
                parse_f64_cell(&direct_tds[13]),
                parse_u32_cell(&direct_tds[14]),
            )
        } else {
            // Fallback if standard non-plus table
            let mins = row
                .select(&td_sel)
                .filter(|td| td.value().classes().any(|c| c == "rechts"))
                .map(|td| td.text().collect::<String>())
                .find(|t| t.contains('\''))
                .map(|t| parse_u32_cell(&t))
                .unwrap_or(0);
            (0, 0, 0, 0, 0, 0, 0, 0, None, mins)
        };

        let kader = kader_map.get(&fold);
        let height_cm = kader.and_then(|k| k.height_cm);
        let foot = kader.and_then(|k| k.foot.clone());
        let transfer_value = kader.map(|k| k.market_value_eur).unwrap_or(0);
        let joined_year = kader.and_then(|k| k.joined_year);
        let is_captain_icon = kader.map(|k| k.is_captain).unwrap_or(false);

        rows.push(RawPlayerRow {
            member: SquadMember {
                player_name: name,
                player_id_fotmob: None,
                position: position.to_owned(),
                extra_positions,
                nationality,
                age,
                height_cm,
                shirt_number,
                rating_x100: None,
                goals,
                assists,
                ycards,
                rcards,
                transfer_value,
                foot,
                estimated_ovr: None,
                stamina_bonus: 0,
                mentality_bonus: 0,
                agility_bonus: 0,
                defence_bonus: 0,
                physical_bonus: 0,
            },
            tm_player_id,
            in_squad,
            appearances,
            subs_on,
            subs_off,
            ppg,
            minutes,
            joined_year,
            is_captain_icon,
        });
    }

    // 1. Select Starting XI: prefer most frequent starters from the last 5 match reports,
    // falling back to season minutes played (#1 GK + top 10 outfield).
    let starter_score = |r: &RawPlayerRow| -> (usize, usize, u32) {
        let (starts, first_seen) = r
            .tm_player_id
            .as_deref()
            .and_then(|pid| recent_starters.get(pid).copied())
            .unwrap_or((0, usize::MAX));
        (starts, usize::MAX - first_seen, r.minutes)
    };
    let mut gks: Vec<(usize, (usize, usize, u32), u32)> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.member.position == "GK")
        .map(|(i, r)| (i, starter_score(r), r.minutes))
        .collect();
    gks.sort_by(|a, b| b.1.cmp(&a.1));

    let mut outfield: Vec<(usize, (usize, usize, u32), u32)> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.member.position != "GK")
        .map(|(i, r)| (i, starter_score(r), r.minutes))
        .collect();
    outfield.sort_by(|a, b| b.1.cmp(&a.1));

    let mut starter_indices = HashSet::new();
    let mut starters: Vec<String> = Vec::with_capacity(11);
    if let Some(&(idx, sc, mins)) = gks.first() {
        if sc.0 > 0 || mins > 0 {
            starter_indices.insert(idx);
            starters.push(rows[idx].member.player_name.clone());
        }
    }
    let have_recent = outfield.iter().any(|(_, sc, _)| sc.0 > 0);
    if have_recent {
        for (idx, sc, mins) in outfield.into_iter().take(10) {
            if sc.0 > 0 || mins > 0 {
                starter_indices.insert(idx);
                starters.push(rows[idx].member.player_name.clone());
            }
        }
    } else {
        // No lineup in the last matches: pick by season minutes but keep a real team
        // shape (a back four: 2 CB + LB + RB, at most 3 forwards). Pure minutes often
        // gave 6 defenders, so no formation could be derived from that XI.
        let detail = |i: usize| rows[i].member.extra_positions.first().cloned().unwrap_or_default();
        let coarse = |i: usize| rows[i].member.position.clone();
        let candidates: Vec<usize> = outfield
            .iter()
            .filter(|(_, _, mins)| *mins > 0)
            .map(|(i, _, _)| *i)
            .collect();
        let (mut cb, mut lb, mut rb, mut def, mut fwd) = (0, 0, 0, 0, 0);
        let mut picked: Vec<usize> = Vec::new();
        for &i in &candidates {
            if picked.len() == 10 {
                break;
            }
            let ok = match (coarse(i).as_str(), detail(i).as_str()) {
                ("DEF", "LB") => lb < 1 && def < 4,
                ("DEF", "RB") => rb < 1 && def < 4,
                ("DEF", _) => cb < 2 && def < 4,
                ("FWD", _) => fwd < 3,
                _ => true,
            };
            if !ok {
                continue;
            }
            match (coarse(i).as_str(), detail(i).as_str()) {
                ("DEF", "LB") => lb += 1,
                ("DEF", "RB") => rb += 1,
                ("DEF", _) => cb += 1,
                ("FWD", _) => fwd += 1,
                _ => {}
            }
            if coarse(i) == "DEF" {
                def += 1;
            }
            picked.push(i);
        }
        // Not enough players for that shape: complete by minutes.
        for &i in &candidates {
            if picked.len() == 10 {
                break;
            }
            if !picked.contains(&i) {
                picked.push(i);
            }
        }
        for idx in picked {
            starter_indices.insert(idx);
            starters.push(rows[idx].member.player_name.clone());
        }
    }

    // 2. Team average PPG & average individual market value for relative differentiation
    let ppg_vals: Vec<f64> = rows
        .iter()
        .filter(|r| r.appearances >= 3)
        .filter_map(|r| r.ppg)
        .collect();
    let team_avg_ppg = if !ppg_vals.is_empty() {
        Some(ppg_vals.iter().sum::<f64>() / ppg_vals.len() as f64)
    } else {
        None
    };

    let mv_vals: Vec<i64> = rows
        .iter()
        .map(|r| r.member.transfer_value)
        .filter(|&v| v > 0)
        .collect();
    let team_avg_mv = if !mv_vals.is_empty() {
        mv_vals.iter().sum::<i64>() / mv_vals.len() as i64
    } else {
        0
    };

    // 3. Detect official captain (`kapitaenicon`) or fallback to longest-tenured high-minutes starter
    let captain_idx = rows.iter().position(|r| r.is_captain_icon).or_else(|| {
        starter_indices.iter().copied().min_by_key(|&i| {
            let yr = rows[i].joined_year.unwrap_or(2026);
            let mins_inv = u32::MAX.saturating_sub(rows[i].minutes);
            (yr, mins_inv)
        })
    });
    let captain_name = captain_idx.map(|i| rows[i].member.player_name.clone());

    // Team GF/PJ & GC/PJ collective modifiers
    let team_attack_boost = fix.gf_per_game.map(|g| g >= 1.8).unwrap_or(false);
    let team_defence_boost = fix.ga_per_game.map(|g| g <= 0.85).unwrap_or(false);

    // 4. Compute full 17-factor per-player OVR + specialized stat bonuses
    for (idx, r) in rows.iter_mut().enumerate() {
        let m = &mut r.member;
        let mut ovr = club_base_ovr;
        let is_starter = starter_indices.contains(&idx);
        let is_gk = m.position == "GK";
        let is_def = matches!(m.position.as_str(), "CB" | "LB" | "RB" | "DEF");
        let is_fwd = matches!(
            m.position.as_str(),
            "ST" | "CF" | "SS" | "LW" | "RW" | "FWD"
        );

        // Minutes & starter role
        if is_starter {
            ovr += 2;
        } else if r.minutes < 250 {
            ovr -= 2;
        } else if r.in_squad >= 10 && r.appearances < 3 {
            ovr -= 1;
        }

        // Individual market value vs squad average (differentiates club stars)
        if m.transfer_value > 0 && team_avg_mv > 0 {
            let ratio = m.transfer_value as f64 / team_avg_mv as f64;
            if ratio >= 2.2 {
                ovr += 3;
            } else if ratio >= 1.4 {
                ovr += 2;
            } else if ratio >= 1.15 {
                ovr += 1;
            } else if ratio <= 0.45 {
                ovr -= 1;
            }
        }

        // PPG vs team average (decisive players)
        if let (Some(p_ppg), Some(avg_ppg)) = (r.ppg, team_avg_ppg) {
            if r.appearances >= 4 {
                let diff = p_ppg - avg_ppg;
                if diff >= 0.35 {
                    ovr += 1;
                    m.mentality_bonus += 2;
                } else if diff >= 0.15 {
                    m.mentality_bonus += 1;
                } else if diff <= -0.35 {
                    ovr -= 1;
                    m.mentality_bonus -= 1;
                }
            }
        }

        // Goals & Goals/90 (position-weighted!)
        let mins90 = (f64::from(r.minutes) / 90.0).max(1.0);
        let g90 = f64::from(m.goals) / mins90;
        if is_def && m.goals >= 3 {
            ovr += 2;
        } else if m.goals >= 10 || (r.minutes >= 450 && g90 >= 0.55) {
            ovr += 2;
        } else if m.goals >= 5 || (r.minutes >= 450 && g90 >= 0.35) {
            ovr += 1;
        }

        // Assists & Assists/90
        let a90 = f64::from(m.assists) / mins90;
        if m.assists >= 7 || (r.minutes >= 450 && a90 >= 0.35) {
            ovr += 2;
        } else if m.assists >= 4 || (r.minutes >= 450 && a90 >= 0.22) {
            ovr += 1;
        }

        // Full-90 consistency -> Stamina; Super-sub -> Agility/Acceleration
        if r.appearances >= 5 {
            let avg_mins = r.minutes / r.appearances;
            if avg_mins >= 80 && r.subs_off <= r.appearances / 3 {
                m.stamina_bonus += 2;
            } else if avg_mins >= 65 {
                m.stamina_bonus += 1;
            }
            if r.subs_on >= 4 && (m.goals + m.assists) >= 2 {
                m.agility_bonus += 2;
            }
        }

        // Height physical profile
        if let Some(h) = m.height_cm {
            if h >= 186 {
                m.physical_bonus += 2;
                m.agility_bonus -= 1;
            } else if h <= 173 {
                m.agility_bonus += 2;
                m.physical_bonus -= 1;
            }
        }

        // Team GF/PJ & GC/PJ collective bonuses
        if team_attack_boost && (is_fwd || m.extra_positions.iter().any(|p| p == "CAM")) {
            ovr += 1;
        }
        if team_defence_boost && (is_gk || is_def || m.extra_positions.iter().any(|p| p == "CDM")) {
            m.defence_bonus += 2;
        }

        // Captain leadership bonus
        if Some(idx) == captain_idx {
            m.mentality_bonus += 2;
        }

        // Position-aware age curve (GKs/CBs peak 26..33, Wingers/FWDs peak 21..27, others 23..30)
        if m.age > 0 {
            let is_cb = m.extra_positions.iter().any(|p| p == "CB");
            let is_winger = m.extra_positions.iter().any(|p| p == "LW" || p == "RW");
            if is_gk || is_cb {
                if (26..=33).contains(&m.age) {
                    ovr += 1;
                } else if m.age <= 20 {
                    ovr -= 2;
                } else if m.age >= 38 {
                    ovr -= 1;
                }
            } else if is_winger || is_fwd {
                if (21..=27).contains(&m.age) {
                    ovr += 1;
                } else if m.age <= 18 {
                    ovr -= 2;
                } else if m.age >= 34 {
                    ovr -= 1;
                }
            } else if (23..=30).contains(&m.age) {
                ovr += 1;
            } else if m.age <= 19 {
                ovr -= 2;
            } else if m.age >= 36 {
                ovr -= 1;
            }
        }

        // Absolute individual market-value floor so elite/top-flight players keep their real
        // quality even if their club gets relegated to a lower or amateur division.
        let mv_floor = if m.transfer_value >= 80_000_000 {
            87
        } else if m.transfer_value >= 50_000_000 {
            85
        } else if m.transfer_value >= 20_000_000 {
            80
        } else if m.transfer_value >= 8_000_000 {
            77
        } else if m.transfer_value >= 3_000_000 {
            74
        } else if m.transfer_value >= 1_000_000 {
            71
        } else if m.transfer_value >= 400_000 {
            68
        } else {
            0
        };
        ovr = ovr.max(mv_floor);

        m.estimated_ovr = Some(ovr.clamp(56, 92) as u8);
    }

    // Transfermarkt player id -> full name (the match pitch only shows surnames).
    let tm_names: HashMap<String, String> = rows
        .iter()
        .filter_map(|r| {
            r.tm_player_id
                .clone()
                .map(|id| (id, r.member.player_name.clone()))
        })
        .collect();
    let members = rows.into_iter().map(|r| r.member).collect();
    (
        members,
        starters,
        captain_name,
        context_label,
        club_base_ovr as u8,
        tm_names,
    )
}

/// Fetch a Transfermarkt club's complete 17-factor profile (stats/plus/1 + kader/plus/1 +
/// spielplandatum/plus/1) in parallel, cached for 12 hours.
pub async fn fetch_transfermarkt_club(
    http: &HttpClient,
    club_name: &str,
    tm_ref: &TransfermarktClubRef,
    club_index: usize,
    want_formation: bool,
) -> Option<TransfermarktClubResult> {
    let cpath = tm_cache_path(tm_ref.verein_id);
    if let Some(cached) = read_cached_tm(&cpath, StdDuration::from_secs(12 * 3600)) {
        return Some(cached);
    }

    let stats_url = format!(
        "https://www.transfermarkt.com/{}/leistungsdaten/verein/{}/plus/1",
        tm_ref.slug, tm_ref.verein_id
    );
    let kader_url = format!(
        "https://www.transfermarkt.com/{}/kader/verein/{}/plus/1",
        tm_ref.slug, tm_ref.verein_id
    );
    let fix_url = format!(
        "https://www.transfermarkt.com/{}/spielplandatum/verein/{}/plus/1",
        tm_ref.slug, tm_ref.verein_id
    );
    let headers = [
        (
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        ),
        ("Accept-Language", "en-US,en;q=0.9,es;q=0.8"),
    ];

    let stats_req = Request::get(&stats_url).headers(headers);
    let kader_req = Request::get(&kader_url).headers(headers);
    let fix_req = Request::get(&fix_url).headers(headers);

    let (stats_res, kader_res, fix_res) = tokio::join!(
        http.get_ok(&stats_req, &RetryPolicy::NONE),
        http.get_ok(&kader_req, &RetryPolicy::NONE),
        async {
            if want_formation {
                http.get_ok(&fix_req, &RetryPolicy::NONE).await.ok()
            } else {
                None
            }
        }
    );

    let stats_html = stats_res.ok()?.text();
    let kader_map = kader_res
        .ok()
        .map(|r| parse_kader_plus_html(&r.text()))
        .unwrap_or_default();
    let mut fix_summary = fix_res
        .map(|r| parse_fixtures_summary_html(&r.text()))
        .unwrap_or(FixturesSummary {
            modal_formation: None,
            last_recorded_formation: None,
            gf_per_game: None,
            ga_per_game: None,
            recent_match_urls: Vec::new(),
        });

    let mut recent_starters: HashMap<String, (usize, usize)> = HashMap::new();
    let mut located: Vec<(usize, String, Option<String>, Vec<fl_sources::model::LineupSpot>)> =
        Vec::new();
    if want_formation && !fix_summary.recent_match_urls.is_empty() {
        let futs = fix_summary.recent_match_urls.iter().map(|url| {
            let req = Request::get(url).headers(headers);
            async move { http.get_ok(&req, &RetryPolicy::NONE).await.ok() }
        });
        let match_pages = futures_util::future::join_all(futs).await;
        let mut match_forms: Vec<String> = Vec::new();
        for (match_idx, resp) in match_pages.into_iter().enumerate() {
            let Some(resp) = resp else {
                continue;
            };
            let (form, starter_ids, spots) =
                parse_tm_match_report_lineup_spots(&resp.text(), &tm_ref.verein_id.to_string());
            if spots.len() == 11 {
                located.push((
                    match_idx,
                    fix_summary.recent_match_urls.get(match_idx).cloned().unwrap_or_default(),
                    form.clone(),
                    spots,
                ));
            }
            if let Some(f) = form {
                match_forms.push(f);
            }
            for pid in starter_ids {
                recent_starters
                    .entry(pid)
                    .and_modify(|(c, first)| {
                        *c += 1;
                        if match_idx < *first {
                            *first = match_idx;
                        }
                    })
                    .or_insert((1, match_idx));
            }
        }
        if !match_forms.is_empty() {
            fix_summary.modal_formation =
                pick_modal_formation(match_forms.iter().rev().map(String::as_str))
                    .or(fix_summary.modal_formation);
        }
    }

    let (members, last_starters, captain, context_label, club_tier_ovr, tm_names) =
        build_full_tm_squad(&stats_html, &kader_map, &fix_summary, &recent_starters);
    if members.is_empty() {
        return None;
    }
    let tactics_recent = !recent_starters.is_empty();
    // Reference XI: the most recent report played with the usual formation.
    located.sort_by_key(|(idx, _, _, _)| *idx);
    let mut reference_lineup = located
        .iter()
        .find(|(_, _, f, _)| fix_summary.modal_formation.is_some() && f == &fix_summary.modal_formation)
        .or_else(|| located.first())
        .map(|(_, url, f, spots)| tm_lineup(url, f, spots));
    let mut latest_lineup = located.first().map(|(_, url, f, spots)| tm_lineup(url, f, spots));
    // Every located XI (newest first) for the cross-source consensus.
    let mut lineup_candidates: Vec<fl_sources::model::RealLineup> = located
        .iter()
        .map(|(_, url, f, spots)| tm_lineup(url, f, spots))
        .collect();
    // The pitch only shows surnames ("Fernández" can be Nicolás or Leonardo): use the
    // full squad name of the same Transfermarkt player id, then his usual line from the
    // squad position (TM codes: GK, CB/LB/RB, CDM/CM/CAM/LM/RM, LW/RW/ST/SS).
    for r in [reference_lineup.as_mut(), latest_lineup.as_mut()]
        .into_iter()
        .flatten()
        .chain(lineup_candidates.iter_mut())
    {
        for spot in r.players.iter_mut() {
            if let Some(full) = spot
                .source_id
                .and_then(|id| tm_names.get(&id.to_string()))
            {
                spot.name = full.clone();
            }
            if spot.usual_line.is_some() {
                continue;
            }
            let key = fl_text::fold_text(&spot.name);
            let found = members.iter().find(|m| {
                let n = fl_text::fold_text(&m.player_name);
                n == key || n.ends_with(&format!(" {key}"))
            });
            spot.usual_line = found.and_then(|m| usual_line_of(&m.position));
        }
    }
    let mut formation_derived = false;
    let mut formation_stale = false;
    if want_formation && fix_summary.modal_formation.is_none() {
        if let Some(f) = fix_summary.last_recorded_formation.clone() {
            fix_summary.modal_formation = Some(f);
            formation_stale = true;
        }
    }
    if want_formation && fix_summary.modal_formation.is_none() {
        let codes: Vec<&str> = last_starters
            .iter()
            .filter_map(|name| members.iter().find(|m| &m.player_name == name))
            .filter(|m| m.position != "GK")
            .map(|m| m.extra_positions.first().map(String::as_str).unwrap_or("CM"))
            .collect();
        if let Some(f) = formation_from_positions(&codes) {
            fix_summary.modal_formation = Some(f);
            formation_derived = true;
        }
    }

    let formation_source_url = if formation_derived {
        format!("{fix_url}#derived-from-starters")
    } else if formation_stale {
        format!("{fix_url}#last-recorded")
    } else if fix_summary.modal_formation.is_some() {
        fix_url
    } else {
        String::new()
    };

    let result = TransfermarktClubResult {
        snapshot: SquadSnapshot {
            club_name: club_name.to_owned(),
            team_id_fotmob: -((club_index as i64) + 700_000),
            members,
            source_url: format!("{stats_url}#{context_label}"),
            complete: true,
            primary_league_id: None,
            formation: fix_summary.modal_formation,
            formation_source_url,
            last_starters,
            club_tier_ovr: Some(club_tier_ovr),
            tactics_recent,
            reference_lineup,
            latest_lineup,
            lineup_candidates,
        },
        captain,
        context_label,
    };
    write_cached_tm(&cpath, &result);
    Some(result)
}

/// Fetch all clubs listed in a Transfermarkt competition/league page (e.g.
/// `https://www.transfermarkt.com/segunda-division-fase-2/startseite/wettbewerb/CL2F`).
pub async fn fetch_transfermarkt_league_clubs(
    league_url: &str,
) -> anyhow::Result<Vec<(String, TransfermarktClubRef)>> {
    let url = league_url.trim();
    if !url.to_ascii_lowercase().contains("transfermarkt.") {
        anyhow::bail!("La URL debe ser de transfermarkt.com (o transfermarkt.es)");
    }
    let http = HttpClient::live().map_err(|e| anyhow::anyhow!("HTTP init error: {e}"))?;
    // A full browser header set: with only User-Agent + Accept-Language some
    // Transfermarkt edges answer 200 with a page that has no clubs table.
    let headers = [
        (
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        ),
        (
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
        ),
        ("Accept-Language", "es-CL,es;q=0.9,en-US;q=0.8,en;q=0.7"),
        ("Referer", "https://www.transfermarkt.com/"),
        ("Upgrade-Insecure-Requests", "1"),
        ("Sec-Fetch-Dest", "document"),
        ("Sec-Fetch-Mode", "navigate"),
        ("Sec-Fetch-Site", "same-origin"),
        ("Sec-Fetch-User", "?1"),
    ];
    let mut last = String::new();
    for attempt in 0..3u32 {
        if attempt > 0 {
            http.pause(StdDuration::from_secs(3 * u64::from(attempt)))
                .await
                .map_err(|_| anyhow::anyhow!("cancelado"))?;
        }
        let resp = match http
            .execute(&Request::get(url).headers(headers), &RetryPolicy::NONE)
            .await
        {
            Ok(r) => r,
            Err(e) => {
                last = format!("no se pudo descargar la página ({e})");
                continue;
            }
        };
        let html_str = resp.text();
        if is_bot_challenge(resp.status, &html_str) {
            save_league_debug(&html_str);
            anyhow::bail!(
                "Transfermarkt está bloqueando el acceso automático con una verificación \
                 anti-bots (AWS WAF, HTTP {}). No es un error del programa: Transfermarkt solo \
                 entrega la página a navegadores. Vincula los clubes uno a uno pegando su URL \
                 de SofaScore o Flashscore.",
                resp.status
            );
        }
        if resp.status != 200 {
            last = format!("Transfermarkt respondió HTTP {}", resp.status);
            save_league_debug(&html_str);
            continue;
        }
        let clubs = parse_league_clubs(&html_str);
        if !clubs.is_empty() {
            return Ok(clubs);
        }
        let title = page_title(&html_str);
        last = format!(
            "la página recibida no trae la tabla de equipos (título: \"{title}\", {} KB)",
            html_str.len() / 1024
        );
        save_league_debug(&html_str);
    }
    anyhow::bail!(
        "No se encontraron equipos en esa página de liga de Transfermarkt: {last}. \
         Se guardó lo recibido en {} para revisarlo.",
        league_debug_path().display()
    )
}

/// Transfermarkt's AWS WAF answers bots with HTTP 202 (or 403/405) and a page that
/// only loads `challenge.js`.
pub fn is_bot_challenge(status: u16, html: &str) -> bool {
    matches!(status, 202 | 403 | 405)
        && (html.contains("awswaf") || html.contains("AwsWafIntegration") || html.contains("challenge-container"))
}

fn league_debug_path() -> PathBuf {
    app_data_dir().join("reports").join("tm_league_debug.html")
}

fn save_league_debug(html: &str) {
    let p = league_debug_path();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(p, html);
}

fn page_title(html: &str) -> String {
    let doc = Html::parse_document(html);
    let sel = Selector::parse("title").expect("static selector");
    doc.select(&sel)
        .next()
        .map(|t| t.text().collect::<String>().trim().to_owned())
        .unwrap_or_default()
}

/// Clubs of a Transfermarkt league page: links to a club (`/<slug>/startseite/verein/<id>`,
/// or, failing that, its `kader` / `spielplan` pages), first in the `table.items`
/// clubs table, else anywhere on the page. Names are the link texts that aren't
/// numbers (the squad-size column also links to the club).
pub fn parse_league_clubs(html: &str) -> Vec<(String, TransfermarktClubRef)> {
    let doc = Html::parse_document(html);
    let table_sel = Selector::parse("table.items").expect("static selector");
    let href_re = Regex::new(r"/([^/]+)/(startseite|kader|spielplan)/verein/(\d+)").expect("static regex");
    let link_sel = Selector::parse("a[href*=\"/verein/\"]").expect("static selector");

    let collect = |links: Vec<scraper::ElementRef<'_>>, kinds: &[&str]| {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for a in links {
            let Some(caps) = a.value().attr("href").and_then(|h| href_re.captures(h)) else {
                continue;
            };
            if !kinds.contains(&&caps[2]) {
                continue;
            }
            let Ok(verein_id) = caps[3].parse::<i64>() else {
                continue;
            };
            let name = a.text().collect::<String>().trim().to_owned();
            if name.is_empty() || name.chars().all(|c| c.is_ascii_digit()) || verein_id <= 0 {
                continue;
            }
            if seen.insert(verein_id) {
                out.push((
                    name,
                    TransfermarktClubRef {
                        slug: caps[1].to_owned(),
                        verein_id,
                    },
                ));
            }
        }
        out
    };
    let in_tables: Vec<scraper::ElementRef<'_>> =
        doc.select(&table_sel).flat_map(|t| t.select(&link_sel)).collect();
    let everywhere: Vec<scraper::ElementRef<'_>> = doc.select(&link_sel).collect();
    for (links, kinds) in [
        (in_tables.clone(), &["startseite"][..]),
        (in_tables, &["startseite", "kader", "spielplan"][..]),
        (everywhere.clone(), &["startseite"][..]),
        (everywhere, &["startseite", "kader", "spielplan"][..]),
    ] {
        let found = collect(links, kinds);
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

/// Match PES 6 clubs in a league against clubs scraped from a Transfermarkt league page.
/// Returns `Vec<(lowercase_pes6_club_name, TransfermarktClubRef)>`.
pub fn match_tm_league_to_pes6(
    pes6_clubs: &[pes6_save::Pes6Club],
    tm_clubs: &[(String, TransfermarktClubRef)],
) -> Vec<(String, TransfermarktClubRef)> {
    let tm_prepped: Vec<(&str, String, String, &TransfermarktClubRef)> = tm_clubs
        .iter()
        .map(|(name, r)| {
            (
                name.as_str(),
                fl_text::clean_club_name(name),
                crate::matcher::normalize_club_core(name),
                r,
            )
        })
        .collect();

    let mut used_ids = HashSet::new();
    let mut matched = Vec::new();

    for club in pes6_clubs {
        let key = club.name.trim().to_lowercase();
        let clean = fl_text::clean_club_name(&club.name);
        let core = crate::matcher::normalize_club_core(&club.name);

        let exact = tm_prepped.iter().find(|(_, tc, tcore, r)| {
            !used_ids.contains(&r.verein_id)
                && ((!clean.is_empty() && *tc == clean) || (!core.is_empty() && *tcore == core))
        });
        if let Some(&(_, _, _, r)) = exact {
            used_ids.insert(r.verein_id);
            matched.push((key, r.clone()));
            continue;
        }

        let best = tm_prepped
            .iter()
            .filter(|(_, _, _, r)| !used_ids.contains(&r.verein_id))
            .map(|(_, tc, tcore, r)| {
                let s1 = fl_text::fuzz::ratio(&clean, tc) * 0.45
                    + fl_text::fuzz::token_set_ratio(&clean, tc) * 0.55;
                let s2 = fl_text::fuzz::ratio(&core, tcore) * 0.45
                    + fl_text::fuzz::token_set_ratio(&core, tcore) * 0.55;
                (r, s1.max(s2))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|(_, score)| *score >= 78.0);

        if let Some((&r, _)) = best {
            used_ids.insert(r.verein_id);
            matched.push((key, r.clone()));
        }
    }

    matched
}

/// A located Transfermarkt match report as a consensus candidate (no match day:
/// paired with other sources by shared starters).
fn tm_lineup(
    url: &str,
    formation: &Option<String>,
    spots: &[fl_sources::model::LineupSpot],
) -> fl_sources::model::RealLineup {
    fl_sources::model::RealLineup {
        match_url: url.to_owned(),
        formation: formation.clone(),
        players: spots.to_vec(),
        source: "Transfermarkt".to_owned(),
        match_date: None,
        measured: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_fixtures_uses_last_5_played_matches_and_collects_urls() {
        let html = r#"
        <div class="responsive-table"><table><tbody>
            <tr><td>1</td><td class="zentriert">3-4-2-1</td><td><a href="/spielbericht/index/spielbericht/101">1:0</a></td></tr>
            <tr><td>2</td><td class="zentriert">3-4-2-1</td><td><a href="/spielbericht/index/spielbericht/102">0:2</a></td></tr>
            <tr><td>3</td><td class="zentriert">3-4-2-1</td><td><a href="/spielbericht/index/spielbericht/103">1:1</a></td></tr>
            <tr><td>4</td><td class="zentriert">4-2-3-1</td><td><a href="/spielbericht/index/spielbericht/104">1:2</a></td></tr>
            <tr><td>5</td><td class="zentriert">4-2-3-1</td><td><a href="/spielbericht/index/spielbericht/105">2:0</a></td></tr>
            <tr><td>6</td><td class="zentriert">4-2-3-1</td><td><a href="/spielbericht/index/spielbericht/106">0:1</a></td></tr>
            <tr><td>7</td><td class="zentriert">4-3-3</td><td><a href="/spielbericht/index/spielbericht/107">3:1</a></td></tr>
            <tr><td>8</td><td class="zentriert">4-4-2</td><td><a href="/spielbericht/index/spielbericht/108">1:1</a></td></tr>
            <tr><td>9</td><td class="zentriert">3-5-2</td><td><a href="/spielbericht/index/spielbericht/109">-:-</a></td></tr>
        </tbody></table></div>"#;
        let summary = parse_fixtures_summary_html(html);
        // Last 5 played matches are 104..108 -> three 4-2-3-1 vs one 4-3-3 and one 4-4-2
        assert_eq!(summary.modal_formation.as_deref(), Some("4-2-3-1"));
        assert_eq!(
            summary.recent_match_urls,
            vec![
                "https://www.transfermarkt.com/spielbericht/index/spielbericht/108",
                "https://www.transfermarkt.com/spielbericht/index/spielbericht/107",
                "https://www.transfermarkt.com/spielbericht/index/spielbericht/106",
                "https://www.transfermarkt.com/spielbericht/index/spielbericht/105",
                "https://www.transfermarkt.com/spielbericht/index/spielbericht/104",
            ]
        );
    }

    #[test]
    fn parse_match_report_lineup_real_layout_substitutes_header_next_to_formation() {
        // Real Transfermarkt markup (Lota Schwager 2-1 Atlético Colina, 8-nov-2026):
        // the "Substitutes" column header comes right after "Starting Line-up:".
        let html = r#"
        <div><a title="Atlético Colina" class="sb-vereinslink" href="/ac-colina/startseite/verein/71953/saison_id/2025">Atlético Colina</a></div>
        <div class="row"><div class="formation-subtitle"> Starting Line-up: 4-3-3 Attacking </div>
        <div class="unterueberschrift"> Substitutes </div></div>
        <div class="large-7 columns">
          <div class="formation-player-container" style="top: 80%; left: 40%;"><span class="formation-number-name"> <a href="/juan-jose-echave/profil/spieler/622351">Echave</a> </span></div>
          <div class="formation-player-container" style="top: 63%; left: 28%;"><span class="formation-number-name"> <a href="/ignacio-mesina/profil/spieler/842555">Mesina</a> </span></div>
        </div>
        <table class="bench-table"><tr><td><a href="/x/profil/spieler/1">Bench Guy</a></td></tr></table>"#;
        let (form, starters) = parse_tm_match_report_lineup(html, "71953");
        assert_eq!(form.as_deref(), Some("4-3-3"));
        assert_eq!(starters, vec!["622351".to_owned(), "842555".to_owned()]);
        let (_, _, spots) = parse_tm_match_report_lineup_spots(html, "71953");
        assert_eq!(spots.len(), 2);
        assert_eq!(spots[0].name, "Echave");
        assert_eq!(spots[0].usual_line, Some(0), "deepest = goalkeeper");
        assert!((spots[0].depth - 0.20).abs() < 1e-4);
        assert!((spots[1].side - 0.38).abs() < 1e-4);
    }

    #[test]
    fn fixtures_without_recent_formation_do_not_fall_back_to_old_season_entries() {
        let html = r#"<div class="responsive-table"><table><tbody>
            <tr><td>1</td><td class="zentriert">4-2-3-1</td><td><a href="/spielbericht/index/spielbericht/1">1:0</a></td></tr>
            <tr><td>2</td><td></td><td><a href="/spielbericht/index/spielbericht/2">1:1</a></td></tr>
            <tr><td>3</td><td></td><td><a href="/spielbericht/index/spielbericht/3">0:2</a></td></tr>
            <tr><td>4</td><td></td><td><a href="/spielbericht/index/spielbericht/4">2:1</a></td></tr>
            <tr><td>5</td><td></td><td><a href="/spielbericht/index/spielbericht/5">0:0</a></td></tr>
            <tr><td>6</td><td></td><td><a href="/spielbericht/index/spielbericht/6">3:1</a></td></tr>
        </tbody></table></div>"#;
        let summary = parse_fixtures_summary_html(html);
        assert_eq!(summary.modal_formation, None);
        assert_eq!(summary.last_recorded_formation.as_deref(), Some("4-2-3-1"));
        assert_eq!(summary.recent_match_urls.len(), 5);
    }

    #[test]
    fn formation_is_derived_from_starter_positions() {
        let f = |c: &[&str]| formation_from_positions(c);
        assert_eq!(
            f(&["CB", "CB", "LB", "RB", "CDM", "CM", "CM", "LW", "RW", "ST"]).as_deref(),
            Some("4-3-3")
        );
        assert_eq!(
            f(&["CB", "CB", "LB", "RB", "CDM", "CDM", "LM", "CAM", "RM", "ST"]).as_deref(),
            Some("4-4-1-1")
        );
        assert_eq!(
            f(&["CB", "CB", "LB", "RB", "CDM", "CDM", "CAM", "LW", "RW", "ST"]).as_deref(),
            Some("4-2-3-1")
        );
        assert_eq!(
            f(&["CB", "CB", "CB", "LM", "RM", "CM", "CM", "CAM", "CAM", "ST"]).as_deref(),
            Some("3-4-2-1")
        );
        assert_eq!(
            f(&["CB", "CB", "LB", "RB", "CM", "CM", "LM", "RM", "ST", "ST"]).as_deref(),
            Some("4-4-2")
        );
        assert_eq!(f(&["CB", "CB", "CB", "CB", "CB", "CB", "CM", "CM", "ST", "ST"]), None);
    }

    #[test]
    fn parse_match_report_lineup_away_team_ignores_page_header_links() {
        // Match header links both clubs right above the HOME lineup box: the away club
        // (985) must still get its own box, not the home team's XI/formation.
        let html = r#"
        <div class="sb-team"><a href="/home/startseite/verein/3008">Home FC</a></div>
        <div class="sb-team"><a href="/target/startseite/verein/985">Target FC</a></div>
        <div class="box">
            <a href="/home/startseite/verein/3008">Home FC</a>
            <div>Starting Line-up: 5-4-1</div>
            <span class="formation-number-name"><a href="/h/profil/spieler/111">H</a></span>
            <div>Substitutes</div>
        </div>
        <div class="box">
            <a href="/target/startseite/verein/985">Target FC</a>
            <div>Starting Line-up: 3-4-2-1</div>
            <span class="formation-number-name"><a href="/t/profil/spieler/201">T</a></span>
            <div>Substitutes</div>
        </div>"#;
        let (form, starters) = parse_tm_match_report_lineup(html, "985");
        assert_eq!(form.as_deref(), Some("3-4-2-1"));
        assert_eq!(starters, vec!["201".to_owned()]);
        let (home_form, home_starters) = parse_tm_match_report_lineup(html, "3008");
        assert_eq!(home_form.as_deref(), Some("5-4-1"));
        assert_eq!(home_starters, vec!["111".to_owned()]);
    }

    #[test]
    fn parse_match_report_lineup_extracts_target_team_formation_and_starters() {
        let html = r#"
        <div class="box">
            <a href="/other/startseite/verein/3008">Other FC</a>
            <div>Starting Line-up: 5-4-1</div>
            <div class="formation-player-container">
                <span class="formation-number-name"><a href="/other-gk/profil/spieler/111">GK</a></span>
            </div>
            <div>Substitutes</div>
        </div>
        <div class="box">
            <a href="/target/startseite/verein/985">Target FC</a>
            <div>Starting Line-up: 4-2-3-1</div>
            <div class="formation-player-container">
                <span class="formation-number-name"><a href="/gk/profil/spieler/201">Keeper</a></span>
            </div>
            <div class="formation-player-container">
                <span class="formation-number-name"><a href="/cf/profil/spieler/202">Striker</a></span>
            </div>
            <table class="bench-table"><tr><td>
            <span class="formation-number-name"><a href="/sub/profil/spieler/999">Sub</a></span>
            </td></tr></table>
        </div>"#;
        let (form, starters) = parse_tm_match_report_lineup(html, "985");
        assert_eq!(form.as_deref(), Some("4-2-3-1"));
        assert_eq!(starters, vec!["201".to_owned(), "202".to_owned()]);
    }
}

#[cfg(test)]
mod league_page_tests {
    use super::*;

    #[test]
    fn clubs_table_links_are_read() {
        // Shape of transfermarkt.com/.../startseite/wettbewerb/CHI3 (4-dic-2026).
        let html = r#"<html><head><title>Segunda División Profesional 2026 | Transfermarkt</title></head><body>
        <table class="items"><tbody>
        <tr><td><a href="/con-con-national/startseite/verein/95053/saison_id/2025"><img alt="x"></a></td>
            <td class="hauptlink"><a href="/con-con-national/startseite/verein/95053/saison_id/2025">Concón National</a></td>
            <td><a href="/concon-national/kader/verein/95053/saison_id/2025">28</a></td></tr>
        <tr><td class="hauptlink"><a href="https://www.transfermarkt.com/ac-colina/startseite/verein/71953/saison_id/2025">Atlético Colina  </a></td>
            <td><a href="/atletico-colina/kader/verein/71953/saison_id/2025">27</a></td></tr>
        </tbody></table></body></html>"#;
        let clubs = parse_league_clubs(html);
        assert_eq!(clubs.len(), 2);
        assert_eq!(clubs[0].0, "Concón National");
        assert_eq!(clubs[0].1.verein_id, 95053);
        assert_eq!(clubs[1].0, "Atlético Colina");
        assert_eq!(clubs[1].1.slug, "ac-colina");
    }

    #[test]
    fn squad_links_are_a_fallback_and_numbers_are_not_names() {
        let html = r#"<table class="items"><tr>
            <td><a href="/santiago-city/kader/verein/95713/saison_id/2025">Santiago City</a></td>
            <td><a href="/santiago-city/kader/verein/95713/saison_id/2025">28</a></td></tr></table>"#;
        let clubs = parse_league_clubs(html);
        assert_eq!(clubs.len(), 1);
        assert_eq!(clubs[0].0, "Santiago City");
        assert!(parse_league_clubs("<html><title>Just a moment...</title></html>").is_empty());
        assert_eq!(page_title("<html><title> Just a moment... </title></html>"), "Just a moment...");
        let waf = r#"<script src="https://x.token.awswaf.com/challenge.js"></script><div id="challenge-container"></div>"#;
        assert!(is_bot_challenge(202, waf));
        assert!(!is_bot_challenge(200, "<table class=\"items\"></table>"));
    }

    #[tokio::test]
    #[ignore = "needs network access"]
    async fn live_tm_league_chi3() {
        let clubs = fetch_transfermarkt_league_clubs(
            "https://www.transfermarkt.com/segunda-division-profesional-de-chile/startseite/wettbewerb/CHI3",
        )
        .await;
        match &clubs {
            Ok(c) => println!("{} clubes: {:?}", c.len(), c.iter().map(|x| &x.0).collect::<Vec<_>>()),
            Err(e) => println!("ERROR: {e}"),
        }
        if let Ok(html) = std::fs::read_to_string(league_debug_path()) {
            println!("--- debug ({} bytes) ---\n{}", html.len(), &html[..html.len().min(3000)]);
        }
        assert!(clubs.is_ok_and(|c| c.len() >= 10));
    }
}
