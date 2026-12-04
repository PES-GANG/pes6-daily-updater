//! End-to-end PES 6 daily update pipeline:
//! Load OF -> FotMob catalog -> Match clubs -> Fetch live squads/formations/captains
//! -> Apply transfers, player data updates, new players, shirts, formations, lineups, captains
//! -> Validate -> Backup -> Atomic save -> Report.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration as StdDuration;

use anyhow::{Context, Result};
use chrono::{Duration, Utc};
use fl_sources::dates::Window;
use fl_sources::fotmob::{ClubsRequest, FotmobOptions, FotmobScraper};
use fl_sources::http::HttpClient;
use fl_sources::model::SquadMember;
use fl_sources::team_index::{self, TeamEntry};
use pes6_save::{
    NATION_FREE, NewPlayerSpec, OptionFile, Pes6Position, PlayerBioUpdate, StatsAdjustment,
    parse_nation_id,
};

use crate::config::{ProgressEvent, RunReport, UpdateOptions};
use crate::matcher::{ClubMatchKind, PlayerIndex, match_clubs};
use crate::paths::{cache_dir, catalog_cache_path, create_backup, save_report};

#[derive(Debug, Clone)]
pub struct FotmobMatchPreview {
    pub fotmob_id: i64,
    pub fotmob_name: String,
    pub needs_review: bool,
    pub reason: String,
}

/// Quickly check which PES 6 clubs match the locally cached FotMob catalog (no network I/O).
/// Returns `club_index -> FotmobMatchPreview`.
pub fn preview_fotmob_matches(clubs: &[pes6_save::Pes6Club]) -> HashMap<usize, FotmobMatchPreview> {
    let path = catalog_cache_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return HashMap::new();
    };
    let Ok(catalog) = team_index::parse_catalog(&text) else {
        return HashMap::new();
    };
    match_clubs(clubs, &catalog)
        .into_iter()
        .map(|m| {
            let needs_review = m.needs_review();
            let reason = match m.match_kind {
                ClubMatchKind::Exact => "coincidencia exacta".to_owned(),
                ClubMatchKind::Normalized => "name / alias normalization".to_owned(),
                ClubMatchKind::Fuzzy => format!("fuzzy match ({:.0}%)", m.score),
            };
            (
                m.pes6_club.index,
                FotmobMatchPreview {
                    fotmob_id: m.fotmob_id,
                    fotmob_name: m.fotmob_name,
                    needs_review,
                    reason,
                },
            )
        })
        .collect()
}

pub type ProgressCallback = Arc<dyn Fn(ProgressEvent) + Send + Sync>;

/// Resolve a recent-lineup starter name to a PES 6 player of the club's new squad.
/// Exact (accent/case-folded) name first; then surname + first initial ("E. Pulgar"),
/// then a unique surname match — match pages often show shorter names than squad lists.
fn match_starter_name(name: &str, members: &[(u16, Option<u8>, String)]) -> Option<u16> {
    let target = fl_text::fold_text(name);
    if target.is_empty() {
        return None;
    }
    if let Some((pid, _, _)) = members
        .iter()
        .find(|(_, _, n)| fl_text::fold_text(n) == target)
    {
        return Some(*pid);
    }
    let tokens = |s: &str| -> Vec<String> {
        fl_text::fold_text(s)
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let t = tokens(name);
    let (Some(first), Some(last)) = (t.first(), t.last()) else {
        return None;
    };
    let initial = first.chars().next();
    let same_last: Vec<&(u16, Option<u8>, String)> = members
        .iter()
        .filter(|(_, _, n)| tokens(n).last() == Some(last))
        .collect();
    if t.len() > 1 {
        let with_initial: Vec<_> = same_last
            .iter()
            .filter(|(_, _, n)| tokens(n).first().and_then(|f| f.chars().next()) == initial)
            .collect();
        if with_initial.len() == 1 {
            return Some(with_initial[0].0);
        }
    }
    if same_last.len() == 1 {
        return Some(same_last[0].0);
    }
    // Compound surnames: "C. Melivilu Fuentes" (Flashscore) is "Cristián Melivilu" in
    // the squad. Every surname token (not initials) is tried, and only a single,
    // initial-compatible squad player is accepted.
    let initials: Vec<char> = t
        .iter()
        .filter(|x| x.chars().count() == 1)
        .filter_map(|x| x.chars().next())
        .collect();
    let surnames: Vec<&String> = t.iter().filter(|x| x.chars().count() >= 3).collect();
    if same_last.is_empty() && !surnames.is_empty() && !initials.is_empty() {
        let found: Vec<&(u16, Option<u8>, String)> = members
            .iter()
            .filter(|(_, _, n)| {
                let mt = tokens(n);
                surnames.iter().any(|s| mt.contains(s))
                    && mt.first().and_then(|f| f.chars().next()).is_some_and(|c| initials.contains(&c))
            })
            .collect();
        if found.len() == 1 {
            return Some(found[0].0);
        }
    }
    None
}

fn emit(
    cb: &Option<ProgressCallback>,
    stage: &str,
    detail: impl Into<String>,
    current: usize,
    total: usize,
) {
    if let Some(f) = cb {
        f(ProgressEvent {
            stage: stage.to_owned(),
            detail: detail.into(),
            current,
            total,
        });
    }
}

/// Estimate a realistic PES 6 target overall (56..=91) from FotMob rating, Transfermarkt
/// country/division/minutes model (`estimated_ovr`), market value, club average tier, and age.
fn estimate_target_overall(member: &SquadMember, club_tier: u8, age: u8) -> u8 {
    // 0. Explicit model-estimated OVR (e.g. Transfermarkt country + division tier + minutes)
    if let Some(ovr) = member.estimated_ovr {
        return ovr.clamp(56, 91);
    }
    // 1. FotMob season rating if available (e.g. 6.50..8.30)
    if let Some(r100) = member.rating_x100 {
        let r = f64::from(r100) / 100.0;
        let delta = ((r - 6.85) * 8.0).round() as i32;
        return (i32::from(club_tier) + delta).clamp(60, 91) as u8;
    }
    // 2. FotMob market value in EUR if available
    if member.transfer_value > 0 {
        let mv = member.transfer_value;
        let mv_tier = if mv >= 80_000_000 {
            87
        } else if mv >= 40_000_000 {
            84
        } else if mv >= 15_000_000 {
            81
        } else if mv >= 5_000_000 {
            78
        } else if mv >= 1_500_000 {
            75
        } else if mv >= 500_000 {
            72
        } else {
            69
        };
        // Blend 65% market value tier + 35% club tier so it stays balanced with the patch
        let blended = (i32::from(mv_tier) * 65 + i32::from(club_tier) * 35) / 100;
        return blended.clamp(60, 90) as u8;
    }
    // 3. Fallback (no FotMob stats, e.g., Wikipedia ES): club average + age curve
    if age <= 19 {
        club_tier.saturating_sub(4).max(60)
    } else if age >= 35 {
        club_tier.saturating_sub(1).max(62)
    } else {
        club_tier.saturating_sub(1).max(62)
    }
}

/// Resolve a club's real baseline PES 6 OVR tier from live data first (Transfermarkt
/// country/division/table/MV or FotMob squad median market value), falling back to the
/// existing Option File slot average only when no live tier data is available.
fn resolve_club_tier(snap: &fl_sources::model::SquadSnapshot, of_fallback: u8) -> u8 {
    // 1. Explicit division/country tier from Transfermarkt
    if let Some(ovr) = snap.club_tier_ovr {
        return ovr.clamp(56, 88);
    }
    // 2. Median individual market value of the FotMob squad (tracks promotions/relegations cleanly)
    let mut mvs: Vec<i64> = snap
        .members
        .iter()
        .map(|m| m.transfer_value)
        .filter(|&v| v > 0)
        .collect();
    if mvs.len() >= 3 {
        mvs.sort_unstable();
        let med = mvs[mvs.len() / 2];
        let tier = if med >= 30_000_000 {
            83
        } else if med >= 15_000_000 {
            80
        } else if med >= 5_000_000 {
            77
        } else if med >= 1_500_000 {
            74
        } else if med >= 500_000 {
            71
        } else if med >= 150_000 {
            68
        } else if med >= 50_000 {
            65
        } else {
            62
        };
        return tier;
    }
    // 3. Fallback: existing Option File slot average
    of_fallback
}

/// Compute a safe, position-aware PES 6 stat adjustment for an existing player from FotMob/Transfermarkt data.
/// When `recalc_by_division` is enabled OR `|target - current| >= 8` (club relegated/replaced),
/// releases the ±2 cap so players reach their new division level in a single pass.
fn compute_stats_adjustment(
    member: &SquadMember,
    current_overall: u8,
    club_tier: u8,
    recalc_by_division: bool,
) -> Option<(StatsAdjustment, String)> {
    let has_rating = member.rating_x100.is_some();
    let has_value = member.transfer_value > 0;
    let has_model = member.estimated_ovr.is_some();
    let has_perf = member.goals > 0 || member.assists > 0;
    if !has_rating && !has_value && !has_model && !has_perf && !recalc_by_division {
        return None;
    }

    let mut adj = StatsAdjustment::default();
    let mut reason_parts: Vec<String> = Vec::new();

    let age = if member.age >= 16 && member.age <= 44 {
        member.age as u8
    } else {
        24
    };
    let target_ovr = member
        .estimated_ovr
        .unwrap_or_else(|| estimate_target_overall(member, club_tier, age));
    let div_diff = i32::from(target_ovr) - i32::from(current_overall);

    if recalc_by_division || div_diff.abs() >= 8 {
        if div_diff.abs() >= 2 {
            let delta = div_diff.clamp(-18, 18) as i8;
            adj.core_delta = delta;
            reason_parts.push(format!("div_recalc=OVR {target_ovr} ({delta:+})"));
        }
    } else if let Some(r100) = member.rating_x100 {
        let r = f64::from(r100) / 100.0;
        let delta = ((r - 6.85) * 4.5).round().clamp(-4.0, 5.0) as i8;
        adj.core_delta = delta;
        reason_parts.push(format!("rating={r:.2} ({delta:+})"));
    } else if has_value {
        if div_diff.abs() >= 3 {
            let delta = (div_diff / 3).clamp(-2, 3) as i8;
            adj.core_delta = delta;
            let mv_m = member.transfer_value as f64 / 1_000_000.0;
            reason_parts.push(format!("val=€{mv_m:.1}M ({delta:+})"));
        }
    } else if let Some(tm_ovr) = member.estimated_ovr {
        if div_diff.abs() >= 4 {
            let delta = (div_diff / 3).clamp(-2, 2) as i8;
            adj.core_delta = delta;
            reason_parts.push(format!("tm_model=OVR {tm_ovr} ({delta:+})"));
        }
    }

    if member.goals >= 12 {
        adj.shooting_bonus = 2;
        reason_parts.push(format!("{}G (+2 shot)", member.goals));
    } else if member.goals >= 5 {
        adj.shooting_bonus = 1;
        reason_parts.push(format!("{}G (+1 shot)", member.goals));
    }

    if member.assists >= 9 {
        adj.passing_bonus = 2;
        reason_parts.push(format!("{}A (+2 pass)", member.assists));
    } else if member.assists >= 4 {
        adj.passing_bonus = 1;
        reason_parts.push(format!("{}A (+1 pass)", member.assists));
    }

    if member.ycards >= 7 || member.rcards >= 2 {
        adj.aggression_bonus = 1;
    }

    // Gentle age curve (only when FotMob data is present)
    if member.age >= 35 {
        adj.pace_delta = -1;
        adj.mentality_bonus += 1;
    } else if member.age >= 16 && member.age <= 21 && member.transfer_value >= 10_000_000 {
        adj.pace_delta = 1;
    }

    // Apply specialized 17-factor bonuses (minutes/PPG/subs/height/team GF-GC/both-footed)
    if member.stamina_bonus != 0 {
        adj.stamina_bonus = member.stamina_bonus;
    }
    if member.mentality_bonus != 0 {
        adj.mentality_bonus = (adj.mentality_bonus + member.mentality_bonus).clamp(-2, 3);
    }
    if member.agility_bonus != 0 {
        adj.agility_bonus = member.agility_bonus;
    }
    if member.defence_bonus != 0 {
        adj.defence_bonus = member.defence_bonus;
    }
    if member.physical_bonus != 0 {
        adj.physical_bonus = member.physical_bonus;
    }
    if member
        .foot
        .as_deref()
        .is_some_and(|f| f.eq_ignore_ascii_case("both"))
    {
        adj.both_footed = true;
    }

    if adj.is_noop() {
        return None;
    }
    Some((adj, reason_parts.join(", ")))
}

/// Load FotMob club catalog from 30-day cache or crawl FotMob sitemaps.
async fn load_or_crawl_catalog(
    http: &HttpClient,
    progress: &Option<ProgressCallback>,
) -> Result<Vec<TeamEntry>> {
    let path = catalog_cache_path();
    let max_age = StdDuration::from_secs(30 * 24 * 3600);
    if let Ok(meta) = std::fs::metadata(&path) {
        if let Ok(modified) = meta.modified() {
            if modified.elapsed().unwrap_or(max_age) < max_age {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    if let Ok(entries) = team_index::parse_catalog(&text) {
                        if !entries.is_empty() {
                            emit(
                                progress,
                                "Catalog",
                                format!("Loaded {} FotMob clubs from cache", entries.len()),
                                1,
                                1,
                            );
                            return Ok(entries);
                        }
                    }
                }
            }
        }
    }

    emit(
        progress,
        "Catalog",
        "Downloading FotMob club catalog (cached for 30 days)...",
        0,
        1,
    );
    let mut on_progress = |done: usize, total: usize| {
        emit(
            progress,
            "Catalog",
            format!("Downloading FotMob club sitemaps ({done}/{total})..."),
            done,
            total.max(1),
        );
    };
    let entries = team_index::crawl(http, &mut on_progress)
        .await
        .context("Failed to download FotMob club catalog")?;

    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, team_index::render_catalog(&entries));
    Ok(entries)
}

/// Run the full PES 6 Daily Edit pipeline.
pub async fn run_update(
    options: &UpdateOptions,
    progress: Option<ProgressCallback>,
) -> Result<RunReport> {
    let mut report = RunReport {
        preview: options.preview,
        save_path: options.save_path.clone(),
        ..RunReport::default()
    };

    // 1. Load and validate PES 6 Option File
    emit(
        &progress,
        "Loading Option File",
        format!("Reading {}", options.save_path.display()),
        0,
        1,
    );
    let mut of = OptionFile::load(&options.save_path).with_context(|| {
        format!(
            "Could not load PES 6 Option File: {}",
            options.save_path.display()
        )
    })?;
    of.validate()
        .context("The selected PES 6 Option File failed pre-update validation")?;

    let clubs = of.clubs();
    report.total_clubs_in_save = clubs.len();

    // 2. Load/crawl FotMob club catalog
    let http = HttpClient::live().context("Failed to initialize HTTP client")?;
    let catalog = load_or_crawl_catalog(&http, &progress).await?;

    // 3. Match PES 6 clubs to FotMob clubs
    emit(
        &progress,
        "Matching clubs",
        format!("Matching {} PES 6 clubs against FotMob...", clubs.len()),
        0,
        1,
    );
    let mut all_matched = match_clubs(&clubs, &catalog);

    // Apply manual FotMob ID overrides
    if !options.manual_fotmob_ids.is_empty() {
        all_matched.retain(|m| !options.manual_fotmob_ids.contains_key(&m.pes6_club.index));
        for (&club_idx, &fm_id) in &options.manual_fotmob_ids {
            if fm_id > 0 {
                if let Some(club) = clubs.iter().find(|c| c.index == club_idx) {
                    all_matched.push(crate::matcher::MatchedClub {
                        pes6_club: club.clone(),
                        fotmob_id: fm_id,
                        fotmob_name: club.name.clone(),
                        score: 100.0,
                        match_kind: ClubMatchKind::Exact,
                    });
                }
            }
        }
        all_matched.sort_by_key(|m| m.pes6_club.index);
    }

    // Load explicit Transfermarkt URLs (take priority for those clubs)
    let tm_clubs = crate::transfermarkt::load_transfermarkt_clubs();
    let mut tm_selected: Vec<(usize, String, crate::transfermarkt::TransfermarktClubRef)> =
        Vec::new();
    let mut override_indices: HashSet<usize> = HashSet::new();
    for c in &clubs {
        let allowed = match &options.selected_clubs {
            Some(sel) => sel.contains(&c.index),
            None => true,
        };
        if !allowed {
            continue;
        }
        let key = c.name.trim().to_lowercase();
        if let Some(tm_ref) = tm_clubs.get(&key) {
            override_indices.insert(c.index);
            tm_selected.push((c.index, c.name.clone(), tm_ref.clone()));
        }
    }

    let all_matched_indices: HashSet<usize> =
        all_matched.iter().map(|m| m.pes6_club.index).collect();

    // Sources are fixed (FotMob + Transfermarkt): a selected club found in neither is
    // reported so the user can link it to Transfermarkt (club or league URL) in the GUI.
    for c in &clubs {
        let active = !c.name.trim().is_empty()
            && !c.name.starts_with("Edited ")
            && !c.name.starts_with("Team ");
        let selected = options
            .selected_clubs
            .as_ref()
            .is_none_or(|sel| sel.contains(&c.index));
        if active
            && selected
            && options.selected_clubs.is_some()
            && !all_matched_indices.contains(&c.index)
            && !override_indices.contains(&c.index)
        {
            report.warnings.push(format!(
                "{}: sin FotMob ni Transfermarkt — vincúlalo a Transfermarkt para actualizarlo",
                c.name
            ));
        }
    }

    let mut matched = all_matched;
    matched.retain(|m| !override_indices.contains(&m.pes6_club.index));
    if let Some(ref allowed) = options.selected_clubs {
        let allowed_set: HashSet<usize> = allowed.iter().copied().collect();
        matched.retain(|m| allowed_set.contains(&m.pes6_club.index));
    }
    if let Some(limit) = options.max_clubs {
        matched.truncate(limit);
    }

    report.matched_clubs = matched.len() + tm_selected.len();

    let mut club_by_fotmob: HashMap<i64, (usize, String)> = matched
        .iter()
        .map(|m| (m.fotmob_id, (m.pes6_club.index, m.pes6_club.name.clone())))
        .collect();
    let fotmob_ids: Vec<i64> = matched.iter().map(|m| m.fotmob_id).collect();

    // 4. #1 Primary source: FotMob (12x parallel SSR + 12h cache)
    let mut scrape = if !fotmob_ids.is_empty() {
        let scraper = FotmobScraper::new(
            http.clone(),
            FotmobOptions {
                cache_dir: Some(cache_dir().join("fotmob_teams")),
                cache_ttl: Duration::hours(12),
                club_concurrency: 12,
                club_cooldown: StdDuration::from_millis(40),
                ..FotmobOptions::default()
            },
        );

        let req = ClubsRequest {
            since: None,
            window: Window::default(),
            skip_match_formations: !options.formations,
        };

        let cb_clone = progress.clone();
        let on_club = move |msg: &str, idx: usize, total: usize| {
            emit(&cb_clone, "FotMob (#1)", msg.to_owned(), idx, total);
        };

        scraper
            .fetch_clubs(&fotmob_ids, &req, Utc::now(), Some(&on_club))
            .await
            .context("Failed to fetch live club data from FotMob")?
    } else {
        fl_sources::model::ScrapeResult::default()
    };

    // Fetch explicit Transfermarkt clubs (17-factor model: stats/plus/1 + kader/plus/1 + fixtures/plus/1)
    if !tm_selected.is_empty() {
        let total_tm = tm_selected.len();
        let mut tm_hits = 0usize;
        for (i, (club_idx, club_name, tm_ref)) in tm_selected.into_iter().enumerate() {
            emit(
                &progress,
                "Transfermarkt",
                format!(
                    "Fetching {club_name} (17-factor model + 5-match tactics) ({}/{total_tm})...",
                    i + 1
                ),
                i + 1,
                total_tm,
            );
            if let Some(tm_res) = crate::transfermarkt::fetch_transfermarkt_club(
                &http,
                &club_name,
                &tm_ref,
                club_idx,
                options.formations,
            )
            .await
            {
                let synth_id = tm_res.snapshot.team_id_fotmob;
                club_by_fotmob.insert(synth_id, (club_idx, club_name.clone()));
                if let Some(cap) = tm_res.captain {
                    scrape
                        .captain_updates
                        .push(fl_sources::model::CaptainUpdate {
                            club_name: club_name.clone(),
                            team_id_fotmob: synth_id,
                            player_name: cap,
                            player_id_fotmob: None,
                            age: 0,
                            nationality: String::new(),
                            source: "transfermarkt".to_owned(),
                            source_url: tm_res.snapshot.source_url.clone(),
                        });
                }
                scrape.squad_snapshots.push(tm_res.snapshot);
                tm_hits += 1;
            }
        }
        if tm_hits > 0 {
            report.sources_summary.push(format!(
                "Transfermarkt (modelo 17 factores): {tm_hits} club(es)"
            ));
        }
    }

    // 4b. #3 Sofascore (global): located lineups of every club's last matches, a second
    // opinion for the consensus (4c) and the only lineup source for clubs whose
    // FotMob/Transfermarkt data has none. Requests are paced and retried; finished
    // matches are cached on disk.
    let mut lineup_status: HashMap<usize, String> = HashMap::new();
    if (options.formations || options.lineups) && !scrape.squad_snapshots.is_empty() {
        let mut sofa_ids = crate::sofascore::load_sofascore_teams();
        let mut ids_changed = false;
        let events_cache = cache_dir().join("sofascore_events");
        let total = scrape.squad_snapshots.len();
        let (mut hits, mut consecutive_failures) = (0usize, 0usize);
        for i in 0..total {
            if consecutive_failures >= 3 {
                report.warnings.push(format!(
                    "SofaScore dejó de responder (bloqueado o sin conexión) tras {hits} club(es): \
                     el resto usó solo FotMob/Transfermarkt. Prueba de nuevo más tarde o por grupos con --clubs."
                ));
                for j in i..total {
                    lineup_status
                        .entry(j)
                        .or_insert_with(|| "SofaScore bloqueado en esta corrida".to_owned());
                }
                break;
            }
            let snap = &mut scrape.squad_snapshots[i];
            let pes_name = club_by_fotmob
                .get(&snap.team_id_fotmob)
                .map(|(_, n)| n.clone())
                .unwrap_or_else(|| snap.club_name.clone());
            emit(
                &progress,
                "SofaScore (#3)",
                format!("Alineaciones recientes de {pes_name} ({}/{total})...", i + 1),
                i + 1,
                total,
            );
            let key = pes_name.trim().to_lowercase();
            let team_id = match sofa_ids.get(&key).copied() {
                Some(id) if id > 0 => Some(id),
                Some(_) => {
                    lineup_status.insert(i, "desvinculado de SofaScore a mano".to_owned());
                    None
                }
                None => {
                    let mut found = None;
                    let mut failed = false;
                    for q in fl_sources::sofascore_lineups::search_queries(&[
                        snap.club_name.as_str(),
                        pes_name.as_str(),
                    ]) {
                        match fl_sources::sofascore_lineups::find_team(&http, &q).await {
                            Ok(Some((id, _))) => {
                                found = Some(id);
                                break;
                            }
                            Ok(None) => {}
                            Err(_) => {
                                failed = true;
                                break;
                            }
                        }
                    }
                    if found.is_some() {
                        // Saved below, once its lineups fit the squad.
                    } else if failed {
                        consecutive_failures += 1;
                        lineup_status.insert(i, "SofaScore no respondió".to_owned());
                    } else {
                        lineup_status.insert(
                            i,
                            "no encontrado en SofaScore (pega la URL del club de SofaScore o Flashscore en la GUI)".to_owned(),
                        );
                    }
                    found
                }
            };
            let Some(team_id) = team_id else {
                continue;
            };
            let auto_found = !sofa_ids.contains_key(&key);
            match fl_sources::sofascore_lineups::recent_tactics(&http, team_id, 5, Some(&events_cache))
                .await
            {
                Ok(Some(t)) => {
                    consecutive_failures = 0;
                    let squad: Vec<String> = snap.members.iter().map(|m| m.player_name.clone()).collect();
                    if auto_found
                        && !fl_sources::lineup_consensus::lineups_fit_squad(&t.lineups, &squad)
                    {
                        lineup_status.insert(
                            i,
                            if t.lineups.is_empty() {
                                "SofaScore: el equipo encontrado no tiene alineaciones para confirmarlo"
                            } else {
                                "SofaScore encontró un homónimo con otro plantel (pega la URL del club)"
                            }
                            .to_owned(),
                        );
                        continue;
                    }
                    if auto_found {
                        sofa_ids.insert(key.clone(), team_id);
                        ids_changed = true;
                    }
                    hits += 1;
                    snap.lineup_candidates.extend(t.lineups.iter().cloned());
                    // Without a recent lineup elsewhere, SofaScore's names still help
                    // even when no XI could be located.
                    if !snap.tactics_recent {
                        if let Some(f) = t.formation.clone() {
                            snap.formation = Some(f);
                            snap.formation_source_url = t.source_url.clone();
                            snap.tactics_recent = true;
                        }
                        if t.starters.len() >= 9 {
                            snap.last_starters = t.starters.clone();
                            snap.tactics_recent = true;
                        }
                    }
                    if t.failed_matches > 0 {
                        lineup_status.insert(
                            i,
                            format!("SofaScore: {} partido(s) no se pudieron bajar", t.failed_matches),
                        );
                    }
                }
                Ok(None) => {
                    consecutive_failures = 0;
                    lineup_status.insert(i, "SofaScore no tiene alineaciones de sus últimos partidos".to_owned());
                }
                Err(e) if e == "cancelled" => break,
                Err(_) => {
                    consecutive_failures += 1;
                    lineup_status.insert(i, "SofaScore no respondió".to_owned());
                }
            }
        }
        if ids_changed {
            crate::sofascore::save_sofascore_teams(&sofa_ids);
        }
        if hits > 0 {
            report
                .sources_summary
                .push(format!("SofaScore (#3): alineaciones de {hits} club(es)"));
        }
    }

    // 4b2. #4 Flashscore (global): located lineups with explicit rows (formation lines),
    // a third opinion for the consensus. Same pacing / caching / failure rules.
    if (options.formations || options.lineups) && !scrape.squad_snapshots.is_empty() {
        let mut fs_links = crate::flashscore::load_flashscore_teams();
        let mut links_changed = false;
        let fs_cache = cache_dir().join("flashscore_events");
        // Why Flashscore gave nothing for a club (joined to SofaScore's note below).
        let mut fs_note: HashMap<usize, &'static str> = HashMap::new();
        let total = scrape.squad_snapshots.len();
        let (mut hits, mut consecutive_failures) = (0usize, 0usize);
        for i in 0..total {
            if consecutive_failures >= 3 {
                report.warnings.push(format!(
                    "Flashscore dejó de responder (bloqueado o sin conexión) tras {hits} club(es): \
                     el resto se votó sin Flashscore."
                ));
                for j in i..total {
                    fs_note.entry(j).or_insert("Flashscore bloqueado en esta corrida");
                }
                break;
            }
            let snap = &mut scrape.squad_snapshots[i];
            let pes_name = club_by_fotmob
                .get(&snap.team_id_fotmob)
                .map(|(_, n)| n.clone())
                .unwrap_or_else(|| snap.club_name.clone());
            emit(
                &progress,
                "Flashscore (#4)",
                format!("Alineaciones recientes de {pes_name} ({}/{total})...", i + 1),
                i + 1,
                total,
            );
            let key = pes_name.trim().to_lowercase();
            let squad: Vec<String> = snap.members.iter().map(|m| m.player_name.clone()).collect();
            // A saved link (auto-found earlier, or pasted by hand) is tried first. A team
            // found by name is accepted only when it has located lineups AND they fit the
            // squad: a homonym with no lineups (San Marcos de Arica vs another "San
            // Marcos") must not win just because there is nothing to compare. A saved
            // link that gives no lineups falls back to the search, and is replaced when
            // the search finds the right club.
            let saved = fs_links.get(&key).cloned();
            if saved.as_deref() == Some("") {
                continue; // unlinked by hand
            }
            let mut candidates: Vec<fl_sources::flashscore_lineups::FlashscoreTeam> = saved
                .as_deref()
                .and_then(fl_sources::flashscore_lineups::FlashscoreTeam::from_link)
                .into_iter()
                .collect();
            let saved_count = candidates.len();
            let mut searched = false;
            let (mut homonym, mut no_lineups, mut no_matches) = (false, false, false);
            let mut idx = 0;
            loop {
                if idx == candidates.len() {
                    if searched {
                        break;
                    }
                    searched = true;
                    let mut found_any = Vec::new();
                    let mut search_failed = false;
                    for q in fl_sources::sofascore_lineups::search_queries(&[
                        snap.club_name.as_str(),
                        pes_name.as_str(),
                    ]) {
                        match fl_sources::flashscore_lineups::find_teams(&http, &q).await {
                            Ok(found) => found_any.extend(found),
                            Err(_) => {
                                search_failed = true;
                                break;
                            }
                        }
                    }
                    if search_failed {
                        consecutive_failures += 1;
                        fs_note.insert(i, "Flashscore no respondió");
                    }
                    let mut added = 0;
                    for t in found_any {
                        if added < 3 && !candidates.iter().any(|c| c.id == t.id) {
                            candidates.push(t);
                            added += 1;
                        }
                    }
                    if candidates.is_empty() && !search_failed {
                        fs_note.insert(i, "no encontrado en Flashscore");
                    }
                    if idx == candidates.len() {
                        break;
                    }
                }
                let team = candidates[idx].clone();
                let is_saved = idx < saved_count;
                idx += 1;
                match fl_sources::flashscore_lineups::recent_lineups(&http, &team, 5, Some(&fs_cache)).await {
                    Ok(found) => {
                        consecutive_failures = 0;
                        if found.lineups.is_empty() {
                            if found.matches_checked == 0 {
                                no_matches = true;
                            } else {
                                no_lineups = true;
                            }
                            continue;
                        }
                        if !is_saved
                            && !fl_sources::lineup_consensus::lineups_fit_squad(&found.lineups, &squad)
                        {
                            homonym = true;
                            continue;
                        }
                        if !is_saved {
                            fs_links.insert(key.clone(), team.link());
                            links_changed = true;
                        }
                        hits += 1;
                        // Flashscore found a lineup SofaScore couldn't: the club's note no
                        // longer explains a missing lineup.
                        if snap.lineup_candidates.is_empty() {
                            lineup_status.remove(&i);
                        }
                        snap.lineup_candidates.extend(found.lineups);
                        fs_note.remove(&i);
                        (homonym, no_lineups, no_matches) = (false, false, false);
                        break;
                    }
                    Err(e) if e == "cancelled" => break,
                    Err(_) => {
                        consecutive_failures += 1;
                        fs_note.insert(i, "Flashscore no respondió");
                        break;
                    }
                }
            }
            if homonym {
                fs_note.insert(i, "Flashscore solo tiene homónimos con otro plantel (pega la URL del club)");
            } else if no_lineups {
                fs_note.insert(i, "Flashscore no tiene alineaciones de sus últimos partidos");
            } else if no_matches {
                fs_note.insert(i, "Flashscore no muestra partidos terminados");
            }
        }
        for (i, note) in fs_note {
            if scrape.squad_snapshots[i].lineup_candidates.is_empty() {
                let merged = match lineup_status.get(&i) {
                    Some(prev) => format!("{prev}; {note}"),
                    None => note.to_owned(),
                };
                lineup_status.insert(i, merged);
            }
        }
        if links_changed {
            crate::flashscore::save_flashscore_teams(&fs_links);
        }
        if hits > 0 {
            report
                .sources_summary
                .push(format!("Flashscore (#4): alineaciones de {hits} club(es)"));
        }
    }

    // 4c. Consensus: vote every source's located XIs of the same matches into one
    // reference / latest lineup per club, and say per club how much the sources agree.
    if options.formations || options.lineups {
        for (i, snap) in scrape.squad_snapshots.iter_mut().enumerate() {
            let pes_name = club_by_fotmob
                .get(&snap.team_id_fotmob)
                .map(|(_, n)| n.clone())
                .unwrap_or_else(|| snap.club_name.clone());
            match fl_sources::lineup_consensus::reconcile(&snap.lineup_candidates) {
                Some(c) => {
                    let multi_source = c.matches.iter().any(|m| m.sources.len() >= 2);
                    if c.reference.is_some() {
                        snap.reference_lineup = c.reference.clone();
                        snap.latest_lineup = c.latest.clone();
                        snap.tactics_recent = true;
                    }
                    if let (Some(f), true) = (c.formation.clone(), multi_source || snap.formation.is_none()) {
                        snap.formation = Some(f);
                        if let Some(r) = &c.reference {
                            snap.formation_source_url = r.match_url.clone();
                        }
                    }
                    let mut line = format!("Alineación {pes_name}: {}", c.summary());
                    if let Some(note) = lineup_status.get(&i) {
                        line.push_str(&format!(" · {note}"));
                    }
                    report.sources_summary.push(line);
                }
                None if snap.reference_lineup.is_none() => {
                    let why = lineup_status
                        .get(&i)
                        .cloned()
                        .unwrap_or_else(|| "ninguna fuente publicó alineaciones de sus últimos partidos".to_owned());
                    let fallback = if snap.tactics_recent {
                        "se usan la formación y los titulares sin ubicación"
                    } else {
                        "se usa la última formación registrada o una derivada del plantel"
                    };
                    report
                        .warnings
                        .push(format!("{pes_name}: sin alineación ubicada — {why}; {fallback}."));
                }
                None => {}
            }
        }
    }

    // Clubs matched on FotMob whose page has no squad (FotMob sometimes stops publishing
    // it, e.g. Nacional of Uruguay on 4-dic-2026): say so instead of skipping silently.
    {
        let got: HashSet<i64> = scrape
            .squad_snapshots
            .iter()
            .map(|s| s.team_id_fotmob)
            .collect();
        for &fm_id in &fotmob_ids {
            if !got.contains(&fm_id) {
                if let Some((_, name)) = club_by_fotmob.get(&fm_id) {
                    report.warnings.push(format!(
                        "{name}: FotMob (#{fm_id}) no publica su plantel ahora. Vincúlalo con la URL de Transfermarkt del club (en su fila) para actualizarlo."
                    ));
                }
            }
        }
    }

    if scrape.squad_snapshots.is_empty() {
        report
            .warnings
            .push("No selected club returned data from FotMob or Transfermarkt.".to_owned());
        // Still show the club's current state in the preview and keep the report.
        if let Some(sel) = options.selected_clubs.as_ref().filter(|s| s.len() == 1) {
            let cid = sel[0];
            let cname = clubs
                .get(cid)
                .map(|c| c.name.clone())
                .unwrap_or_else(|| format!("Club #{cid}"));
            report.club_previews.push(crate::config::ClubPreviewSnapshot {
                club_index: cid,
                club_name: cname,
                formation: None,
                source: "Sin cambios: ninguna fuente trajo datos (ver avisos)".to_owned(),
                slots: of.club_lineup_preview(cid),
            });
        }
        if let Ok(rpath) = save_report(&report.render_text()) {
            report.report_path = Some(rpath);
        }
        return Ok(report);
    }

    report.scraped_clubs = scrape.squad_snapshots.len();
    report.sources_summary.push(format!(
        "FotMob (#1): {} squads, {} transfers, {} captains",
        scrape.squad_snapshots.len(),
        scrape.transfers.len(),
        scrape.captain_updates.len()
    ));

    // Index captains by FotMob team ID
    let mut captain_by_team: HashMap<i64, String> = HashMap::new();
    for cap in &scrape.captain_updates {
        captain_by_team.insert(cap.team_id_fotmob, cap.player_name.clone());
    }

    // Build initial player-to-club map and player index
    let mut player_clubs: HashMap<u16, usize> = HashMap::new();
    for club in &clubs {
        for entry in of.club_squad(club.index) {
            player_clubs.insert(entry.player_id, club.index);
        }
    }
    let player_index = PlayerIndex::build(of.players(), &player_clubs);

    // 5. Apply updates per club (using O(1) free-slot queue and O(1) player_clubs map)
    let total_snaps = scrape.squad_snapshots.len();
    let mut claimed_players: HashSet<u16> = HashSet::new();
    let use_unused = options.new_player_ids == crate::config::NewPlayerIds::UnusedIds;
    let mut free_slots = of.collect_free_player_slots_with(use_unused);
    report.sources_summary.push(
        if use_unused {
            "Jugadores nuevos: cupos vacíos < 4414 y 4784–4999 (PES6.exe con ml5000)"
        } else {
            "Jugadores nuevos: cupos seguros < 4414 (4784–4999 solo como último recurso)"
        }
        .to_owned(),
    );
    let mut club_average_overall: HashMap<usize, u8> = HashMap::new();

    // Precompute average overall rating per club so newly created players match their club's tier
    for club in &clubs {
        let sq = of.club_squad(club.index);
        let ratings: Vec<u32> = sq
            .iter()
            .filter_map(|e| of.player(e.player_id).map(|p| u32::from(p.overall)))
            .collect();
        let avg = if ratings.is_empty() {
            72
        } else {
            (ratings.iter().sum::<u32>() / ratings.len() as u32).clamp(60, 86) as u8
        };
        club_average_overall.insert(club.index, avg);
    }

    for (snap_idx, snap) in scrape.squad_snapshots.iter().enumerate() {
        let Some(&(club_idx, ref pes6_club_name)) = club_by_fotmob.get(&snap.team_id_fotmob) else {
            continue;
        };
        emit(
            &progress,
            "Applying updates",
            format!("Updating {pes6_club_name} ({}/{total_snaps})", snap_idx + 1),
            snap_idx + 1,
            total_snaps.max(1),
        );

        let mut target_member_ids: Vec<(u16, Option<u8>, String)> = Vec::new();
        let mut matched_real_ids: HashSet<u16> = HashSet::new();

        // If FotMob lists > 32 players, prioritize players with shirt numbers, existing PES 6 matches,
        // and senior players (never blindly truncating forwards at the end of the list!).
        let current_club_ids: HashSet<u16> = of
            .club_squad(club_idx)
            .into_iter()
            .map(|e| e.player_id)
            .collect();
        let mut prioritized_members: Vec<&fl_sources::model::SquadMember> =
            snap.members.iter().collect();
        if prioritized_members.len() > 32 {
            // PES 6 holds 32 players per club. Keep, in this order: the real starters of
            // the last matches (e.g. Colo-Colo's 18-year-old Gedeón Díaz, starter but
            // new to the OF), players already in the club, players who have played this
            // season, then shirt numbers and age. Before, youngsters new to the OF were
            // always the ones cut, even when they were starting.
            let starter_keys: HashSet<String> = snap
                .last_starters
                .iter()
                .map(|n| fl_text::fold_text(n))
                .chain(
                    snap.reference_lineup
                        .iter()
                        .flat_map(|r| r.players.iter().map(|p| fl_text::fold_text(&p.name))),
                )
                .collect();
            let is_gk = |m: &fl_sources::model::SquadMember| {
                m.position.eq_ignore_ascii_case("GK")
                    || m.position.to_ascii_lowercase().contains("keeper")
                    || m.extra_positions.iter().any(|p| p.eq_ignore_ascii_case("GK"))
            };
            prioritized_members.sort_by_key(|m| {
                let starter = starter_keys.contains(&fl_text::fold_text(&m.player_name));
                let already_here = player_index
                    .match_member(m, club_idx, &claimed_players)
                    .is_some_and(|pid| current_club_ids.contains(&pid));
                let has_played = m.rating_x100.is_some() || m.goals > 0 || m.assists > 0;
                let has_shirt = m.shirt_number.is_some_and(|n| (1..=99).contains(&n));
                let is_senior = m.age >= 20;
                (
                    std::cmp::Reverse(starter),
                    std::cmp::Reverse(already_here),
                    std::cmp::Reverse(has_played),
                    std::cmp::Reverse(has_shirt),
                    std::cmp::Reverse(is_senior),
                    std::cmp::Reverse(m.age),
                )
            });
            // Always keep 3 goalkeepers (when the source lists them).
            let kept_gk = prioritized_members[..32].iter().filter(|m| is_gk(m)).count();
            if kept_gk < 3 {
                let extra: Vec<&fl_sources::model::SquadMember> = prioritized_members[32..]
                    .iter()
                    .copied()
                    .filter(|m| is_gk(m))
                    .take(3 - kept_gk)
                    .collect();
                for gk in extra {
                    // replace the lowest-priority outfield player in the 32
                    if let Some(pos) = prioritized_members[..32].iter().rposition(|m| !is_gk(m)) {
                        prioritized_members[pos] = gk;
                    }
                }
            }
            prioritized_members.truncate(32);
            let dropped = snap.members.len() - 32;
            report.skipped_items.push(format!(
                "{pes6_club_name}: {} jugadores en la fuente, PES 6 admite 32 — quedaron fuera {dropped} (sin minutos esta temporada primero)",
                snap.members.len()
            ));
        }

        for member in prioritized_members {
            let shirt = member
                .shirt_number
                .and_then(|n| u8::try_from(n).ok())
                .filter(|&n| (1..=99).contains(&n));

            if let Some(pid) = player_index.match_member(member, club_idx, &claimed_players) {
                claimed_players.insert(pid);
                matched_real_ids.insert(pid);
                target_member_ids.push((pid, shirt, member.player_name.clone()));

                let extra_pos: Vec<Pes6Position> = member
                    .extra_positions
                    .iter()
                    .filter_map(|p| Pes6Position::from_modern_label(p))
                    .collect();

                // Update player bio/position/height/foot data if requested
                if options.player_data {
                    let left_footed = member.foot.as_deref().and_then(|f| {
                        match f.to_ascii_lowercase().as_str() {
                            "left" => Some(true),
                            "right" => Some(false),
                            _ => None,
                        }
                    });
                    let resolved_pos = if matches!(
                        member.position.to_ascii_uppercase().as_str(),
                        "DEF" | "MID" | "FWD"
                    ) {
                        member
                            .extra_positions
                            .first()
                            .and_then(|p| Pes6Position::from_modern_label(p))
                            .or_else(|| Pes6Position::from_modern_label(&member.position))
                    } else {
                        Pes6Position::from_modern_label(&member.position)
                    };
                    let bio = PlayerBioUpdate {
                        age: (member.age >= 15 && member.age <= 46).then_some(member.age as u8),
                        height_cm: member.height_cm,
                        weight_kg: None,
                        nationality_id: parse_nation_id(&member.nationality),
                        left_footed,
                        reg_pos: resolved_pos,
                        extra_positions: extra_pos.clone(),
                    };
                    if of.update_player_bio(pid, &bio) {
                        report.players_updated.push(format!(
                            "{} ({pes6_club_name}) [age={}, h={}, nat={}, pos={}]",
                            member.player_name,
                            member.age,
                            member
                                .height_cm
                                .map_or("-".to_owned(), |h| format!("{h}cm")),
                            member.nationality,
                            member.position
                        ));
                    }
                }

                // Adjust existing player's 26 PES 6 stats from FotMob/Transfermarkt
                if options.update_stats {
                    let of_fallback = club_average_overall.get(&club_idx).copied().unwrap_or(72);
                    let club_tier = resolve_club_tier(snap, of_fallback);
                    let cur_ov = of.player(pid).map(|p| p.overall).unwrap_or(club_tier);
                    let mut rebalanced = false;
                    if options.rebalance_stats {
                        let age = if (16..=44).contains(&member.age) { member.age as u8 } else { 24 };
                        let target = member
                            .estimated_ovr
                            .unwrap_or_else(|| estimate_target_overall(member, club_tier, age));
                        rebalanced = of.rebalance_player_abilities(pid, target);
                    }
                    let base_ov = of.player(pid).map(|p| p.overall).unwrap_or(cur_ov);
                    if let Some((mut adj, mut reason)) = compute_stats_adjustment(
                        member,
                        base_ov,
                        club_tier,
                        options.recalc_stats_by_division,
                    ) {
                        if rebalanced {
                            // The level is already set by the rebalance: only the bonuses remain.
                            adj.core_delta = 0;
                            reason = format!("rebalanceado; {reason}");
                        }
                        if of.adjust_player_stats(pid, &adj) || rebalanced {
                            let new_ov = of.player(pid).map(|p| p.overall).unwrap_or(cur_ov);
                            report.stats_updated.push(format!(
                                "{} ({pes6_club_name}): OVR {cur_ov} -> {new_ov} [{reason}]",
                                member.player_name
                            ));
                        }
                    }
                }
            } else if options.create_missing_players {
                // Create missing player in a free PES 6 slot
                let reg_pos = if matches!(
                    member.position.to_ascii_uppercase().as_str(),
                    "DEF" | "MID" | "FWD"
                ) {
                    member
                        .extra_positions
                        .first()
                        .and_then(|p| Pes6Position::from_modern_label(p))
                        .or_else(|| Pes6Position::from_modern_label(&member.position))
                } else {
                    Pes6Position::from_modern_label(&member.position)
                }
                .unwrap_or(Pes6Position::Cm);
                let extra_pos: Vec<Pes6Position> = member
                    .extra_positions
                    .iter()
                    .filter_map(|p| Pes6Position::from_modern_label(p))
                    .collect();
                let nat_id = parse_nation_id(&member.nationality).unwrap_or(NATION_FREE);
                let age = if member.age >= 16 && member.age <= 44 {
                    member.age as u8
                } else {
                    22
                };
                let of_fallback = club_average_overall.get(&club_idx).copied().unwrap_or(72);
                let club_tier = resolve_club_tier(snap, of_fallback);
                let target_ov = estimate_target_overall(member, club_tier, age);
                let (default_h, default_w) = match reg_pos {
                    Pes6Position::Gk => (189, 82),
                    Pes6Position::Cb | Pes6Position::Cwp => (186, 80),
                    Pes6Position::Cf => (182, 77),
                    _ => (178, 73),
                };
                let left_footed = member
                    .foot
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case("left"));
                let spec = NewPlayerSpec {
                    full_name: member.player_name.clone(),
                    age,
                    height_cm: member.height_cm.unwrap_or(default_h),
                    weight_kg: default_w,
                    nationality_id: nat_id,
                    left_footed,
                    reg_pos,
                    extra_positions: extra_pos,
                    target_overall: target_ov,
                };
                let next_free = loop {
                    match free_slots.pop_front() {
                        Some(id) if !claimed_players.contains(&id) => break Some(id),
                        Some(_) => continue,
                        None => break None,
                    }
                };
                if let Some(new_id) = next_free.filter(|&id| of.create_player_in_slot(id, &spec)) {
                    let profile_adj = StatsAdjustment {
                        stamina_bonus: member.stamina_bonus,
                        mentality_bonus: member.mentality_bonus,
                        agility_bonus: member.agility_bonus,
                        defence_bonus: member.defence_bonus,
                        physical_bonus: member.physical_bonus,
                        both_footed: member
                            .foot
                            .as_deref()
                            .is_some_and(|f| f.eq_ignore_ascii_case("both")),
                        ..StatsAdjustment::default()
                    };
                    if !profile_adj.is_noop() {
                        of.adjust_player_stats(new_id, &profile_adj);
                    }
                    claimed_players.insert(new_id);
                    matched_real_ids.insert(new_id);
                    player_clubs.remove(&new_id);
                    target_member_ids.push((new_id, shirt, member.player_name.clone()));
                    report.players_created.push(format!(
                        "{} -> slot ID {} ({pes6_club_name}, {}, OVR ~{target_ov})",
                        member.player_name,
                        new_id,
                        reg_pos.label()
                    ));
                } else {
                    report.skipped_items.push(format!(
                        "{} ({pes6_club_name}): no free player slots left in Option File",
                        member.player_name
                    ));
                }
            } else {
                report.skipped_items.push(format!(
                    "{} ({pes6_club_name}): not found in Option File",
                    member.player_name
                ));
            }
        }

        // Apply transfers (releases first to free space if club is near 32 cap, then incoming)
        if options.transfers {
            let current_squad = of.club_squad(club_idx);
            let incoming_count = target_member_ids
                .iter()
                .filter(|(pid, _, _)| !current_squad.iter().any(|e| e.player_id == *pid))
                .count();

            // Release players who are no longer in FotMob's real squad if needed to fit incoming
            // or if we have a solid matched squad (>= 14 players)
            if matched_real_ids.len() >= 14 || current_squad.len() + incoming_count > 32 {
                let mut departed: Vec<u16> = current_squad
                    .iter()
                    .map(|e| e.player_id)
                    .filter(|pid| !matched_real_ids.contains(pid))
                    .collect();
                // Sort lowest-rated departures first so if we only trim overflow we keep stars
                departed.sort_by_key(|&pid| of.player(pid).map(|p| p.overall).unwrap_or(0));

                let min_keep = 16usize.min(32usize.saturating_sub(incoming_count));
                for pid in departed {
                    let cur_len = of.club_squad(club_idx).len();
                    if cur_len <= min_keep {
                        break;
                    }
                    let pname = of
                        .player(pid)
                        .map(|p| p.name)
                        .unwrap_or_else(|| format!("ID {pid}"));
                    if of.release_player(club_idx, pid) {
                        player_clubs.remove(&pid);
                        report
                            .transfers_applied
                            .push(format!("{pname}: {pes6_club_name} -> Free Agent"));
                    }
                }
            }

            // Add incoming players (O(1) using tracked player_clubs map)
            for &(pid, shirt, ref display_name) in &target_member_ids {
                let prev_club = player_clubs.get(&pid).copied();
                if prev_club != Some(club_idx) {
                    let from_name = prev_club
                        .and_then(|c| clubs.get(c).map(|cl| cl.name.as_str()))
                        .unwrap_or("Free Agent");
                    if of.transfer_player_from(pid, prev_club, club_idx, shirt) {
                        player_clubs.insert(pid, club_idx);
                        report
                            .transfers_applied
                            .push(format!("{display_name}: {from_name} -> {pes6_club_name}"));
                    } else {
                        report.skipped_items.push(format!(
                            "{display_name} -> {pes6_club_name}: club squad full (32/32)"
                        ));
                    }
                }
            }
        }

        // Apply real shirt numbers
        if options.shirt_numbers {
            for &(pid, shirt, _) in &target_member_ids {
                if let Some(num) = shirt {
                    if of.set_shirt_number(club_idx, pid, num) {
                        report.shirts_updated += 1;
                    }
                }
            }
        }

        // Reference XI: the last match played with the usual formation, with every
        // starter's real pitch location → exact PES 6 formation and places.
        let chosen = match options.formation_mode {
            crate::config::FormationMode::Usual => {
                snap.reference_lineup.as_ref().or(snap.latest_lineup.as_ref())
            }
            crate::config::FormationMode::LastMatch => {
                snap.latest_lineup.as_ref().or(snap.reference_lineup.as_ref())
            }
        };
        let real = if options.formations && options.lineups {
            chosen
                .filter(|r| r.players.len() == 11)
                .and_then(|r| {
                    let spots: Vec<pes6_save::real_lineup::PitchSpot> = r
                        .players
                        .iter()
                        .map(|p| pes6_save::real_lineup::PitchSpot {
                            depth: p.depth,
                            side: p.side,
                            usual_line: p.usual_line,
                        })
                        .collect();
                    pes6_save::real_lineup::build_real_formation_labeled(
                        &spots,
                        r.formation.as_deref(),
                    )
                    .map(|f| (r, f))
                })
        } else {
            None
        };

        // Resolve captain ID if available
        let captain_id = if options.captains {
            captain_by_team
                .get(&snap.team_id_fotmob)
                .and_then(|cap_name| {
                    let cap_folded = fl_text::fold_text(cap_name);
                    target_member_ids
                        .iter()
                        .find(|(_, _, name)| fl_text::fold_text(name) == cap_folded)
                        .map(|(pid, _, _)| *pid)
                })
        } else {
            None
        };

        if let Some((r, rf)) = &real {
            if of.write_formation_abc(club_idx, &rf.places) {
                report.formations_updated.push(format!(
                    "{pes6_club_name}: {} ({}: once real del partido {})",
                    rf.label(),
                    match options.formation_mode {
                        crate::config::FormationMode::Usual => "formación habitual",
                        crate::config::FormationMode::LastMatch => "último partido",
                    },
                    r.match_url
                ));
            }
            let mut starters: [Option<u16>; 11] = [None; 11];
            for k in 0..11 {
                let p = &r.players[rf.order[k]];
                starters[k] = match_starter_name(&p.name, &target_member_ids);
                if starters[k].is_none() {
                    report.skipped_items.push(format!(
                        "{pes6_club_name}: titular real \"{}\" no está en el plantel; se usó el mejor del plantel para ese puesto",
                        p.name
                    ));
                }
            }
            let lineup_captain = r
                .players
                .iter()
                .find(|p| p.captain)
                .and_then(|p| match_starter_name(&p.name, &target_member_ids));
            let cap = if options.captains {
                captain_id.or(lineup_captain)
            } else {
                None
            };
            if of.write_real_lineup(club_idx, &rf.places, &starters, cap) {
                report.lineups_optimized += 1;
                if let Some(cid) = cap {
                    let cname = of.player(cid).map(|p| p.name).unwrap_or_default();
                    report
                        .captains_updated
                        .push(format!("{pes6_club_name}: {cname}"));
                }
            }
        } else {
        // Apply real formation
            if options.formations {
                if let Some(ref form) = snap.formation {
                    if of.apply_formation(club_idx, form) {
                        report
                            .formations_updated
                            .push(format!(
                                "{pes6_club_name}: {form}{}",
                                if snap.formation_source_url.contains("sofascore.") {
                                    " (SofaScore, últimos partidos)"
                                } else if snap.formation_source_url.ends_with("#last-recorded") {
                                    " (última registrada en Transfermarkt)"
                                } else if snap.formation_source_url.ends_with("#derived-from-starters") {
                                    " (deducida de las posiciones del XI)"
                                } else {
                                    ""
                                }
                            ));
                    }
                }
            }
        // Resolve real starter IDs from FotMob's last lineup (if present)
            let mut real_starter_ids: Vec<u16> = Vec::new();
            for sname in &snap.last_starters {
                if let Some(pid) = match_starter_name(sname, &target_member_ids) {
                    if !real_starter_ids.contains(&pid) {
                        real_starter_ids.push(pid);
                    }
                }
            }
    
            // Optimize Starting XI + bench (using real starter hints + 2-opt positional refinement)
            if options.lineups {
                if of.optimize_lineup_with_starters(club_idx, captain_id, &real_starter_ids) {
                    report.lineups_optimized += 1;
                }
            } else if let Some(cid) = captain_id {
                if of.set_captain(club_idx, cid) {
                    let cname = of.player(cid).map(|p| p.name).unwrap_or_default();
                    report
                        .captains_updated
                        .push(format!("{pes6_club_name}: {cname}"));
                }
            }
    
            if options.lineups {
                if let Some(cid) = captain_id {
                    if of.set_captain(club_idx, cid) {
                        let cname = of.player(cid).map(|p| p.name).unwrap_or_default();
                        report
                            .captains_updated
                            .push(format!("{pes6_club_name}: {cname}"));
                    }
                }
            }
        }

        let source_label = if snap.source_url.contains("transfermarkt.") {
            if let Some((_, ctx)) = snap.source_url.split_once('#') {
                format!("Transfermarkt ({ctx})")
            } else {
                "Transfermarkt (modelo 17 factores)".to_owned()
            }
        } else if snap.source_url.contains("fotmob.com") {
            "FotMob".to_owned()
        } else {
            snap.source_url.clone()
        };
        report
            .club_previews
            .push(crate::config::ClubPreviewSnapshot {
                club_index: club_idx,
                club_name: pes6_club_name.clone(),
                formation: snap.formation.clone(),
                source: source_label,
                slots: of.club_lineup_preview(club_idx),
            });
    }

    // If the user previewed a single club that had no live data source, still return its current PES 6 state
    if report.club_previews.is_empty()
        && let Some(ref sel) = options.selected_clubs
        && sel.len() == 1
    {
        let cid = sel[0];
        let cname = clubs
            .get(cid)
            .map(|c| c.name.clone())
            .unwrap_or_else(|| format!("Club #{cid}"));
        report
            .club_previews
            .push(crate::config::ClubPreviewSnapshot {
                club_index: cid,
                club_name: cname,
                formation: None,
                source: "Sin cambios (sin fuente en vivo)".to_owned(),
                slots: of.club_lineup_preview(cid),
            });
    }

    // 6. Post-update validation & save
    emit(
        &progress,
        "Validating",
        "Checking Option File integrity...",
        0,
        1,
    );
    of.validate()
        .context("Post-update validation failed; nothing was written")?;

    if !options.preview {
        emit(
            &progress,
            "Saving",
            "Creating backup and writing Option File...",
            0,
            1,
        );
        let backup =
            create_backup(&options.save_path).context("Failed to create backup before saving")?;
        report.backup_path = Some(backup);
        of.save(&options.save_path)
            .context("Failed to write updated Option File")?;
    }

    let report_text = report.render_text();
    if let Ok(rpath) = save_report(&report_text) {
        report.report_path = Some(rpath);
    }

    emit(&progress, "Done", "Update complete!", 1, 1);
    Ok(report)
}

#[cfg(test)]
mod starter_name_tests {
    use super::match_starter_name;

    #[test]
    fn starter_names_match_exact_initial_and_unique_surname() {
        let squad = vec![
            (10u16, None, "Arturo Vidal".to_owned()),
            (11, None, "Erick Pulgar".to_owned()),
            (12, None, "Javier Correa".to_owned()),
            (13, None, "Maximiliano Correa".to_owned()),
        ];
        assert_eq!(match_starter_name("Arturo Vidal", &squad), Some(10));
        assert_eq!(match_starter_name("Árturo VIDAL", &squad), Some(10));
        assert_eq!(match_starter_name("E. Pulgar", &squad), Some(11));
        assert_eq!(match_starter_name("Pulgar", &squad), Some(11));
        assert_eq!(match_starter_name("J. Correa", &squad), Some(12));
        assert_eq!(match_starter_name("Correa", &squad), None); // ambiguo
        assert_eq!(match_starter_name("Nadie", &squad), None);
    }
}

#[cfg(test)]
mod match_starter_tests {
    use super::match_starter_name;

    fn squad() -> Vec<(u16, Option<u8>, String)> {
        [
            (1, "Cristián Melivilu"),
            (2, "Lucas Díaz"),
            (3, "Gonzalo Díaz"),
            (4, "Juan Agustín Martínez"),
            (5, "Francisco Marchant"),
        ]
        .into_iter()
        .map(|(id, n)| (id, None, n.to_owned()))
        .collect()
    }

    #[test]
    fn flashscore_style_names_find_the_squad_player() {
        let s = squad();
        assert_eq!(match_starter_name("F. Marchant", &s), Some(5));
        assert_eq!(match_starter_name("G. Diaz", &s), Some(3));
        assert_eq!(match_starter_name("L. Diaz", &s), Some(2));
        assert_eq!(match_starter_name("C. Melivilu Fuentes", &s), Some(1));
        assert_eq!(match_starter_name("J. A. Martinez", &s), Some(4));
        assert_eq!(match_starter_name("X. Melivilu Fuentes", &s), None);
    }
}
