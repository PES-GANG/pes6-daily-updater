//! On-demand Transfermarkt club scraper (used when the user explicitly pastes a
//! Transfermarkt club URL, e.g. `https://www.transfermarkt.com/ac-colina/leistungsdaten/verein/71953`).
//!
//! - Squad & minutes played from `/<slug>/leistungsdaten/verein/<id>` (cached 12h).
//! - Starters (`last_starters`) selected by highest minutes played (top 1 GK + top 10 outfield).
//! - Modal formation from expanded fixtures `/<slug>/spielplandatum/verein/<id>/plus/1`.

use std::collections::HashMap;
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
        .join(format!("tm_{verein_id}.json"))
}

fn read_cached_tm(path: &Path, ttl: StdDuration) -> Option<SquadSnapshot> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    if SystemTime::now().duration_since(modified).ok()? > ttl {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_cached_tm(path: &Path, snap: &SquadSnapshot) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(snap) {
        let _ = std::fs::write(path, json);
    }
}

/// Map Transfermarkt position text (EN/ES) to `(coarse_pos, detailed_code)`.
fn map_tm_position(raw: &str) -> (&'static str, Option<&'static str>) {
    let p = raw.trim().to_ascii_lowercase();
    if p.contains("goalkeeper") || p.contains("portero") {
        ("GK", Some("GK"))
    } else if p.contains("centre-back") || p.contains("center-back") || p.contains("defensa central")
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
    } else if p.contains("central midfield")
        || p.contains("midfield")
        || p.contains("mediocentro")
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

fn parse_minutes(raw: &str) -> u32 {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().unwrap_or(0)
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
/// from Transfermarkt's header HTML (`div.data-header__club-info` & `div.data-header__market-value-wrapper`).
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
    let tier: u8 = if hl.contains("first tier") || hl.contains("primera división") || hl.contains("1. liga") {
        1
    } else if hl.contains("second tier") || hl.contains("segunda división") && !hl.contains("third tier") {
        2
    } else if hl.contains("third tier") {
        3
    } else if hl.contains("fourth tier") || hl.contains("fifth tier") || hl.contains("sixth tier") {
        4
    } else {
        2
    };

    let table_pos = Regex::new(r"(?is)Table position:\s*(\d+)")
        .ok()
        .and_then(|re| re.captures(&header_text))
        .and_then(|c| c.get(1)?.as_str().parse::<u8>().ok());

    let mv_text = Selector::parse("a.data-header__market-value-wrapper, div.data-header__market-value-wrapper")
        .ok()
        .and_then(|sel| doc.select(&sel).next())
        .map(|el| el.text().collect::<String>())
        .unwrap_or_default();
    let total_mv_eur = parse_eur_value(&mv_text);

    (country, tier, table_pos, total_mv_eur)
}

fn parse_eur_value(raw: &str) -> i64 {
    let re = match Regex::new(r"(?i)€\s*(\d+(?:[.,]\d+)?)\s*(bn|m|k|th\.)?") {
        Ok(r) => r,
        Err(_) => return 0,
    };
    let Some(caps) = re.captures(raw) else {
        return 0;
    };
    let num_str = caps.get(1).map(|m| m.as_str().replace(',', ".")).unwrap_or_default();
    let val: f64 = num_str.parse().unwrap_or(0.0);
    let unit = caps
        .get(2)
        .map(|m| m.as_str().to_ascii_lowercase())
        .unwrap_or_default();
    let mult = match unit.as_str() {
        "bn" => 1_000_000_000.0,
        "m" => 1_000_000.0,
        "k" | "th." => 1_000.0,
        _ => 1.0,
    };
    (val * mult).round() as i64
}

/// Compute the club's baseline PES 6 OVR from FIFA country strength, division tier,
/// total club market value, and league table position.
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
    if let Some(pos) = table_pos {
        if pos <= 3 {
            base += 1;
        } else if pos >= 14 {
            base -= 1;
        }
    }
    base.clamp(58, 86)
}

/// Parse Transfermarkt `/<slug>/leistungsdaten/verein/<id>` HTML into `(members, starters_by_minutes)`.
fn parse_squad_stats_html(html_str: &str) -> (Vec<SquadMember>, Vec<String>) {
    let (country, tier, table_pos, total_mv_eur) = parse_tm_club_context(html_str);
    let club_base_ovr = compute_club_base_ovr(&country, tier, table_pos, total_mv_eur);

    let doc = Html::parse_document(html_str);
    let Ok(row_sel) = Selector::parse("table.items > tbody > tr") else {
        return (Vec::new(), Vec::new());
    };
    let Ok(num_sel) = Selector::parse("div.rn_nummer") else {
        return (Vec::new(), Vec::new());
    };
    let Ok(name_desktop_sel) = Selector::parse("td.hauptlink span.hide-for-small a") else {
        return (Vec::new(), Vec::new());
    };
    let Ok(name_fallback_sel) = Selector::parse("td.hauptlink a") else {
        return (Vec::new(), Vec::new());
    };
    let Ok(inline_tr_sel) = Selector::parse("table.inline-table tr") else {
        return (Vec::new(), Vec::new());
    };
    let Ok(flag_sel) = Selector::parse("img.flaggenrahmen") else {
        return (Vec::new(), Vec::new());
    };
    let Ok(td_sel) = Selector::parse("td") else {
        return (Vec::new(), Vec::new());
    };
    let Ok(rechts_sel) = Selector::parse("td.rechts") else {
        return (Vec::new(), Vec::new());
    };

    let mut parsed: Vec<(SquadMember, u32)> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for row in doc.select(&row_sel) {
        let name = row
            .select(&name_desktop_sel)
            .next()
            .or_else(|| row.select(&name_fallback_sel).next())
            .map(|el| el.text().collect::<String>().trim().to_owned())
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let fold = fl_text::fold_text(&name);
        if !seen.insert(fold) {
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
        let (position, detailed) = map_tm_position(&pos_raw);
        let extra_positions = detailed.map(|d| vec![d.to_owned()]).unwrap_or_default();

        let nationality = row
            .select(&flag_sel)
            .next()
            .and_then(|img| img.value().attr("title"))
            .unwrap_or("")
            .trim()
            .to_owned();

        // Direct child tds after inline-table: age is the first centered 2-digit number (15..=48)
        let mut age = 0u32;
        let mut centered_nums: Vec<u32> = Vec::new();
        for td in row.select(&td_sel) {
            if td.value().classes().any(|c| c == "zentriert") {
                let txt = td.text().collect::<String>();
                let trimmed = txt.trim();
                if let Ok(v) = trimmed.parse::<u32>() {
                    if age == 0 && (15..=48).contains(&v) {
                        age = v;
                    } else {
                        centered_nums.push(v);
                    }
                }
            }
        }
        // In standard TM leistungsdaten table, goals is typically the last centered integer before minutes
        let goals = centered_nums.last().copied().filter(|&g| g <= 50).unwrap_or(0);

        let minutes = row
            .select(&rechts_sel)
            .filter_map(|td| {
                let t = td.text().collect::<String>();
                let trimmed = t.trim();
                if trimmed.contains('\'') {
                    Some(parse_minutes(trimmed))
                } else {
                    None
                }
            })
            .next()
            .unwrap_or(0);

        parsed.push((
            SquadMember {
                player_name: name,
                player_id_fotmob: None,
                position: position.to_owned(),
                extra_positions,
                nationality,
                age,
                height_cm: None,
                shirt_number,
                rating_x100: None,
                goals,
                assists: 0,
                ycards: 0,
                rcards: 0,
                transfer_value: 0,
                estimated_ovr: None,
            },
            minutes,
        ));
    }

    // Select Starting XI by minutes played: #1 GK by minutes + top 10 outfield players by minutes
    let mut gks: Vec<(usize, u32)> = parsed
        .iter()
        .enumerate()
        .filter(|(_, (m, _))| m.position == "GK")
        .map(|(i, (_, mins))| (i, *mins))
        .collect();
    gks.sort_by(|a, b| b.1.cmp(&a.1));

    let mut outfield: Vec<(usize, u32)> = parsed
        .iter()
        .enumerate()
        .filter(|(_, (m, _))| m.position != "GK")
        .map(|(i, (_, mins))| (i, *mins))
        .collect();
    outfield.sort_by(|a, b| b.1.cmp(&a.1));

    let mut starter_indices = std::collections::HashSet::new();
    let mut starters: Vec<String> = Vec::with_capacity(11);
    if let Some(&(idx, mins)) = gks.first() {
        if mins > 0 {
            starter_indices.insert(idx);
            starters.push(parsed[idx].0.player_name.clone());
        }
    }
    for (idx, mins) in outfield.into_iter().take(10) {
        if mins > 0 {
            starter_indices.insert(idx);
            starters.push(parsed[idx].0.player_name.clone());
        }
    }

    // Assign automated PES 6 OVR to every player from Country + Division Tier + Minutes + Goals + Age
    for (idx, (m, mins)) in parsed.iter_mut().enumerate() {
        let mut ovr = club_base_ovr;
        if starter_indices.contains(&idx) {
            ovr += 2;
        } else if *mins < 250 {
            ovr -= 2;
        }
        if m.goals >= 10 {
            ovr += 2;
        } else if m.goals >= 5 {
            ovr += 1;
        }
        if m.age > 0 {
            if (23..=30).contains(&m.age) {
                ovr += 1;
            } else if m.age <= 19 {
                ovr -= 2;
            } else if m.age >= 36 {
                ovr -= 1;
            }
        }
        m.estimated_ovr = Some(ovr.clamp(56, 91) as u8);
    }

    let members = parsed.into_iter().map(|(m, _)| m).collect();
    (members, starters)
}

/// Extract the modal (most frequently played) formation from Transfermarkt expanded fixtures HTML
/// (`/spielplandatum/verein/<id>/plus/1`).
fn parse_fixtures_formation_html(html_str: &str) -> Option<String> {
    let doc = Html::parse_document(html_str);
    let td_sel = Selector::parse("td.zentriert").ok()?;
    let form_re = Regex::new(r"^([345]-[1-5]-[1-5](?:-[1-3])?)\b").ok()?;

    let mut counts: HashMap<String, (usize, usize)> = HashMap::new();
    let mut order = 0usize;
    for td in doc.select(&td_sel) {
        let txt = td.text().collect::<String>();
        let trimmed = txt.trim();
        if let Some(caps) = form_re.captures(trimmed) {
            let f = caps.get(1)?.as_str().to_owned();
            order += 1;
            let entry = counts.entry(f).or_insert((0, 0));
            entry.0 += 1;
            entry.1 = order; // most recent occurrence wins ties
        }
    }

    counts
        .into_iter()
        .max_by_key(|(_, (cnt, last_seen))| (*cnt, *last_seen))
        .map(|(f, _)| f)
}

/// Fetch a Transfermarkt club's squad stats (with starters by minutes played) and
/// expanded fixtures modal formation, cached for 12 hours.
pub async fn fetch_transfermarkt_club(
    http: &HttpClient,
    club_name: &str,
    tm_ref: &TransfermarktClubRef,
    club_index: usize,
    want_formation: bool,
) -> Option<SquadSnapshot> {
    let cpath = tm_cache_path(tm_ref.verein_id);
    if let Some(cached) = read_cached_tm(&cpath, StdDuration::from_secs(12 * 3600)) {
        return Some(cached);
    }

    let stats_url = format!(
        "https://www.transfermarkt.com/{}/leistungsdaten/verein/{}",
        tm_ref.slug, tm_ref.verein_id
    );
    let headers = [
        (
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        ),
        ("Accept-Language", "en-US,en;q=0.9,es;q=0.8"),
    ];

    let resp = http
        .get_ok(&Request::get(&stats_url).headers(headers), &RetryPolicy::NONE)
        .await
        .ok()?;
    let stats_html = resp.text();
    let (members, last_starters) = parse_squad_stats_html(&stats_html);
    if members.is_empty() {
        return None;
    }

    let mut formation = None;
    let mut formation_source_url = String::new();
    if want_formation {
        let fix_url = format!(
            "https://www.transfermarkt.com/{}/spielplandatum/verein/{}/plus/1",
            tm_ref.slug, tm_ref.verein_id
        );
        if let Ok(fresp) = http
            .get_ok(&Request::get(&fix_url).headers(headers), &RetryPolicy::NONE)
            .await
        {
            let fhtml = fresp.text();
            if let Some(f) = parse_fixtures_formation_html(&fhtml) {
                formation = Some(f);
                formation_source_url = fix_url;
            }
        }
    }

    let snap = SquadSnapshot {
        club_name: club_name.to_owned(),
        team_id_fotmob: -((club_index as i64) + 700_000),
        members,
        source_url: stats_url,
        complete: true,
        primary_league_id: None,
        formation,
        formation_source_url,
        last_starters,
    };
    write_cached_tm(&cpath, &snap);
    Some(snap)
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
    let headers = [
        (
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        ),
        ("Accept-Language", "en-US,en;q=0.9,es;q=0.8"),
    ];
    let resp = http
        .get_ok(&Request::get(url).headers(headers), &RetryPolicy::NONE)
        .await
        .map_err(|e| anyhow::anyhow!("No se pudo descargar la liga desde Transfermarkt: {e}"))?;
    let html_str = resp.text();
    let doc = Html::parse_document(&html_str);
    let table_sel = Selector::parse("table.items").unwrap();
    let link_sel = Selector::parse("a[href*=\"/startseite/verein/\"]").unwrap();
    let href_re = Regex::new(r"/([^/]+)/startseite/verein/(\d+)").unwrap();

    let mut seen_ids = std::collections::HashSet::new();
    let mut clubs = Vec::new();

    // Prefer links inside table.items, fallback to full document
    let link_els: Vec<scraper::ElementRef<'_>> = if let Some(tbl) = doc.select(&table_sel).next() {
        let v: Vec<_> = tbl.select(&link_sel).collect();
        if v.is_empty() {
            doc.select(&link_sel).collect()
        } else {
            v
        }
    } else {
        doc.select(&link_sel).collect()
    };

    for a in link_els {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let Some(caps) = href_re.captures(href) else {
            continue;
        };
        let slug = caps.get(1).map(|m| m.as_str()).unwrap_or("").trim();
        let Ok(verein_id) = caps
            .get(2)
            .map(|m| m.as_str())
            .unwrap_or("")
            .parse::<i64>()
        else {
            continue;
        };
        let name = a.text().collect::<String>().trim().to_owned();
        if name.is_empty() || slug.is_empty() || verein_id <= 0 {
            continue;
        }
        if seen_ids.insert(verein_id) {
            clubs.push((
                name,
                TransfermarktClubRef {
                    slug: slug.to_owned(),
                    verein_id,
                },
            ));
        }
    }
    if clubs.is_empty() {
        anyhow::bail!("No se encontraron equipos en esa página de liga de Transfermarkt");
    }
    Ok(clubs)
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

    let mut used_ids = std::collections::HashSet::new();
    let mut matched = Vec::new();

    for club in pes6_clubs {
        let key = club.name.trim().to_lowercase();
        let clean = fl_text::clean_club_name(&club.name);
        let core = crate::matcher::normalize_club_core(&club.name);

        // 1. Exact clean or core match
        let exact = tm_prepped.iter().find(|(_, tc, tcore, r)| {
            !used_ids.contains(&r.verein_id)
                && ((!clean.is_empty() && *tc == clean) || (!core.is_empty() && *tcore == core))
        });
        if let Some(&(_, _, _, r)) = exact {
            used_ids.insert(r.verein_id);
            matched.push((key, r.clone()));
            continue;
        }

        // 2. Fuzzy match within the same league (>= 78.0)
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
