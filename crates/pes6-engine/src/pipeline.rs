//! End-to-end PES 6 daily update pipeline:
//! Load OF -> FotMob catalog -> Match clubs -> Fetch live squads/formations/captains
//! -> Apply transfers, player data updates, new players, shirts, formations, lineups, captains
//! -> Validate -> Backup -> Atomic save -> Report.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration as StdDuration;

use anyhow::{Context, Result};
use chrono::{Duration, Utc};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tokio::time::timeout;
use fl_sources::dates::Window;
use fl_sources::fotmob::{ClubsRequest, FotmobOptions, FotmobScraper};
use fl_sources::http::HttpClient;
use fl_sources::model::{SquadMember, Transfer, VerificationStatus};
use fl_sources::reconcile::reconcile_transfer_sources;
use fl_sources::soccerway::{SoccerwayRequest, fetch_soccerway_transfers};
use fl_sources::team_index::{self, TeamEntry};
use fl_sources::transfermarkt::{TransfermarktRequest, fetch_transfermarkt_transfers};
use fl_sources::{besoccer, sofascore, sortitoutsi, wikipedia};
use pes6_save::{
    NATION_FREE, NewPlayerSpec, OptionFile, Pes6Position, PlayerBioUpdate, StatsAdjustment,
    parse_nation_id,
};

use crate::config::{ProgressEvent, RunReport, UpdateOptions};
use crate::fallback_sources::{FallbackSource, fetch_fallback_squad};
use crate::matcher::{PlayerIndex, match_clubs};
use crate::paths::{cache_dir, catalog_cache_path, create_backup, save_report};

/// Quickly check which PES 6 clubs match the locally cached FotMob catalog (no network I/O).
/// Returns `club_index -> (fotmob_id, fotmob_name)`.
pub fn preview_fotmob_matches(clubs: &[pes6_save::Pes6Club]) -> HashMap<usize, (i64, String)> {
    let path = catalog_cache_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return HashMap::new();
    };
    let Ok(catalog) = team_index::parse_catalog(&text) else {
        return HashMap::new();
    };
    match_clubs(clubs, &catalog)
        .into_iter()
        .map(|m| (m.pes6_club.index, (m.fotmob_id, m.fotmob_name)))
        .collect()
}

pub type ProgressCallback = Arc<dyn Fn(ProgressEvent) + Send + Sync>;

fn emit(cb: &Option<ProgressCallback>, stage: &str, detail: impl Into<String>, current: usize, total: usize) {
    if let Some(f) = cb {
        f(ProgressEvent {
            stage: stage.to_owned(),
            detail: detail.into(),
            current,
            total,
        });
    }
}

/// Estimate a realistic PES 6 target overall (60..=90) from FotMob rating, market value,
/// club average tier, and age.
fn estimate_target_overall(member: &SquadMember, club_tier: u8, age: u8) -> u8 {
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

/// Compute a safe, position-aware PES 6 stat adjustment for an existing player from FotMob data.
/// Returns `None` when no FotMob performance/value data is available (preserving patch stats untouched).
fn compute_stats_adjustment(
    member: &SquadMember,
    current_overall: u8,
    club_tier: u8,
) -> Option<(StatsAdjustment, String)> {
    let has_rating = member.rating_x100.is_some();
    let has_value = member.transfer_value > 0;
    let has_perf = member.goals > 0 || member.assists > 0;
    if !has_rating && !has_value && !has_perf {
        return None;
    }

    let mut adj = StatsAdjustment::default();
    let mut reason_parts: Vec<String> = Vec::new();

    if let Some(r100) = member.rating_x100 {
        let r = f64::from(r100) / 100.0;
        let delta = ((r - 6.85) * 4.5).round().clamp(-4.0, 5.0) as i8;
        adj.core_delta = delta;
        reason_parts.push(format!("rating={r:.2} ({delta:+})"));
    } else if has_value {
        let target = estimate_target_overall(member, club_tier, member.age as u8);
        let diff = i32::from(target) - i32::from(current_overall);
        if diff.abs() >= 3 {
            let delta = (diff / 3).clamp(-2, 3) as i8;
            adj.core_delta = delta;
            let mv_m = member.transfer_value as f64 / 1_000_000.0;
            reason_parts.push(format!("val=€{mv_m:.1}M ({delta:+})"));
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
        adj.mentality_bonus = 1;
    } else if member.age >= 16 && member.age <= 21 && member.transfer_value >= 10_000_000 {
        adj.pace_delta = 1;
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
    let mut of = OptionFile::load(&options.save_path)
        .with_context(|| format!("Could not load PES 6 Option File: {}", options.save_path.display()))?;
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

    // Apply manual FotMob ID overrides (from options.manual_fotmob_ids or FotMob URLs in custom_club_urls)
    let mut manual_ids = options.manual_fotmob_ids.clone();
    for (&club_idx, url) in &options.custom_club_urls {
        if let Some(id) = crate::paths::parse_fotmob_id_input(url) {
            manual_ids.entry(club_idx).or_insert(id);
        }
    }
    if !manual_ids.is_empty() {
        all_matched.retain(|m| !manual_ids.contains_key(&m.pes6_club.index));
        for (&club_idx, &fm_id) in &manual_ids {
            if fm_id > 0 {
                if let Some(club) = clubs.iter().find(|c| c.index == club_idx) {
                    all_matched.push(crate::matcher::MatchedClub {
                        pes6_club: club.clone(),
                        fotmob_id: fm_id,
                        fotmob_name: club.name.clone(),
                        score: 100.0,
                    });
                }
            }
        }
        all_matched.sort_by_key(|m| m.pes6_club.index);
    }

    let all_matched_indices: HashSet<usize> =
        all_matched.iter().map(|m| m.pes6_club.index).collect();

    let mut matched = all_matched;
    if let Some(ref allowed) = options.selected_clubs {
        let allowed_set: HashSet<usize> = allowed.iter().copied().collect();
        matched.retain(|m| allowed_set.contains(&m.pes6_club.index));
    }
    if let Some(limit) = options.max_clubs {
        matched.truncate(limit);
    }

    // Identify clubs requested (or active) that truly did NOT match FotMob
    let mut unmatched_clubs: Vec<&pes6_save::Pes6Club> = clubs
        .iter()
        .filter(|c| {
            let active = !c.name.trim().is_empty()
                && !c.name.starts_with("Edited ")
                && !c.name.starts_with("Team ");
            if !active || all_matched_indices.contains(&c.index) {
                return false;
            }
            match &options.selected_clubs {
                Some(allowed) => allowed.contains(&c.index),
                None => options.fallback_source != FallbackSource::None
                    || options.custom_club_urls.contains_key(&c.index),
            }
        })
        .collect();
    if let Some(limit) = options.max_clubs {
        unmatched_clubs.truncate(limit.saturating_sub(matched.len()));
    }

    report.matched_clubs = matched.len();

    let mut club_by_fotmob: HashMap<i64, (usize, String)> = matched
        .iter()
        .map(|m| (m.fotmob_id, (m.pes6_club.index, m.pes6_club.name.clone())))
        .collect();
    let fotmob_ids: Vec<i64> = matched.iter().map(|m| m.fotmob_id).collect();

    // 4. Fetch live FotMob payloads (squads, transfers, formations, captains)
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
            emit(&cb_clone, "Fetching live data", msg.to_owned(), idx, total);
        };

        scraper
            .fetch_clubs(&fotmob_ids, &req, Utc::now(), Some(&on_club))
            .await
            .context("Failed to fetch live club data from FotMob")?
    } else {
        fl_sources::model::ScrapeResult::default()
    };

    // 4a. Fallback sources for clubs not present in FotMob — run up to 8 clubs IN PARALLEL!
    if !unmatched_clubs.is_empty()
        && (options.fallback_source != FallbackSource::None || !options.custom_club_urls.is_empty())
    {
        let total_unmatched = unmatched_clubs.len();
        let sem = Arc::new(Semaphore::new(8));
        let done_counter = Arc::new(AtomicUsize::new(0));
        let fallback_src = options.fallback_source;

        let futs = unmatched_clubs.iter().map(|club| {
            let http_c = http.clone();
            let sem_c = sem.clone();
            let done_c = done_counter.clone();
            let prog_c = progress.clone();
            let club_name = club.name.clone();
            let club_idx = club.index;
            let custom_url = options.custom_club_urls.get(&club_idx).cloned();
            async move {
                let _permit = sem_c.acquire().await.ok();
                let res = timeout(
                    StdDuration::from_secs(20),
                    fetch_fallback_squad(
                        &http_c,
                        &club_name,
                        club_idx,
                        fallback_src,
                        custom_url.as_deref(),
                    ),
                )
                .await
                .ok()
                .flatten();
                let finished = done_c.fetch_add(1, Ordering::Relaxed) + 1;
                emit(
                    &prog_c,
                    "Fuentes alternativas",
                    format!("Fuentes alternativas ({finished}/{total_unmatched}) — {club_name}"),
                    finished,
                    total_unmatched,
                );
                (club_idx, club_name, res)
            }
        });

        let results = join_all(futs).await;
        let mut fallback_hits = 0usize;
        for (club_idx, club_name, res) in results {
            if let Some((snap, provider)) = res {
                club_by_fotmob.insert(snap.team_id_fotmob, (club_idx, club_name.clone()));
                report.sources_summary.push(format!(
                    "Fallback {provider}: {club_name} ({} jugadores)",
                    snap.members.len()
                ));
                scrape.squad_snapshots.push(snap);
                fallback_hits += 1;
            } else {
                report.warnings.push(format!(
                    "{club_name}: no encontrado en FotMob ni en {}",
                    options.fallback_source.label()
                ));
            }
        }
        report.matched_clubs += fallback_hits;
    }

    if scrape.squad_snapshots.is_empty() {
        report
            .warnings
            .push("Ningún club seleccionado pudo obtener plantilla desde FotMob ni fuentes alternativas.".to_owned());
        return Ok(report);
    }

    report.scraped_clubs = scrape.squad_snapshots.len();
    report.sources_summary.push(format!(
        "FotMob: {} squads, {} transfers, {} captains",
        scrape.squad_snapshots.len(),
        scrape.transfers.len(),
        scrape.captain_updates.len()
    ));

    // 4b. Multi-source cross-checking — ALL 6 sources run IN PARALLEL with 18s per-source timeout
    // and a 6-hour disk cache so repeated runs take <0.05s!
    #[derive(Serialize, Deserialize)]
    struct CrossCheckCache {
        dated: Vec<Transfer>,
        fast_signals: Vec<Transfer>,
        corroborators: Vec<Transfer>,
        summary: Vec<String>,
    }

    let mut reconciled_transfers: Vec<Transfer> = Vec::new();
    if options.transfers && options.cross_check_sources {
        let cc_cache_path = cache_dir().join("cross_check_cache.json");
        let cc_ttl = StdDuration::from_secs(6 * 3600);
        let cached_cc = std::fs::metadata(&cc_cache_path)
            .ok()
            .and_then(|m| m.modified().ok())
            .filter(|t| t.elapsed().unwrap_or(cc_ttl) < cc_ttl)
            .and_then(|_| std::fs::read_to_string(&cc_cache_path).ok())
            .and_then(|s| serde_json::from_str::<CrossCheckCache>(&s).ok());

        let (dated_extra, fast_signals, corroborators) = if let Some(c) = cached_cc {
            emit(
                &progress,
                "Cross-checking sources",
                "Usando contraste multifuente en caché (válido 6h)...",
                6,
                6,
            );
            report.sources_summary.extend(c.summary);
            (c.dated, c.fast_signals, c.corroborators)
        } else {
            let today = Utc::now().date_naive();
            let window = Window::default();
            let target_clubs: Vec<String> = matched.iter().map(|m| m.fotmob_name.clone()).collect();
            let per_source_timeout = StdDuration::from_secs(18);

            emit(
                &progress,
                "Cross-checking sources",
                "Consultando 6 fuentes en paralelo (Wikipedia, Transfermarkt, Sortitoutsi, BeSoccer, Sofascore, Soccerway)...",
                1,
                6,
            );

            let tm_req = TransfermarktRequest {
                since: None,
                window,
                today,
                max_pages: Some(3),
            };
            let mut sw_req = SoccerwayRequest::new(today, target_clubs.clone());
            sw_req.window = window;

            let (wiki_res, tm_res, st_res, bs_res, ss_res, sw_res) = tokio::join!(
                timeout(per_source_timeout, wikipedia::fetch_wikipedia_transfers(&http, None, window, today)),
                timeout(per_source_timeout, fetch_transfermarkt_transfers(&http, &tm_req)),
                timeout(per_source_timeout, sortitoutsi::fetch_sortitoutsi_transfers(&http, None, today)),
                timeout(per_source_timeout, besoccer::fetch_besoccer_transfers(&http, None, window, today)),
                timeout(per_source_timeout, sofascore::fetch_sofascore_transfers(&http, None, window, today, &target_clubs)),
                timeout(per_source_timeout, fetch_soccerway_transfers(&http, &sw_req)),
            );

            let mut dated_extra: Vec<Transfer> = Vec::new();
            let mut fast_signals: Vec<Transfer> = Vec::new();
            let mut corroborators: Vec<Transfer> = Vec::new();
            let mut summary: Vec<String> = Vec::new();

            match wiki_res {
                Ok(Ok(items)) => {
                    let (dated, undated): (Vec<_>, Vec<_>) =
                        items.into_iter().partition(|t| !t.date.is_empty());
                    let wiki_corr: Vec<Transfer> = undated
                        .into_iter()
                        .filter(|t| t.verification_status == VerificationStatus::Corroborator)
                        .collect();
                    summary.push(format!(
                        "Wikipedia: {} dated transfers, {} route corroborators",
                        dated.len(),
                        wiki_corr.len()
                    ));
                    dated_extra.extend(dated);
                    corroborators.extend(wiki_corr);
                }
                Ok(Err(e)) => report.warnings.push(format!("Wikipedia unavailable: {e}")),
                Err(_) => report.warnings.push("Wikipedia timed out (18s)".to_owned()),
            }
            match tm_res {
                Ok(Ok(tm)) => {
                    summary.push(format!("Transfermarkt: {} dated transfers", tm.len()));
                    dated_extra.extend(tm);
                }
                Ok(Err(e)) => report.warnings.push(format!("Transfermarkt unavailable: {e}")),
                Err(_) => report.warnings.push("Transfermarkt timed out (18s)".to_owned()),
            }
            match st_res {
                Ok(Ok(st)) => {
                    summary.push(format!("Sortitoutsi: {} fast signals", st.len()));
                    fast_signals.extend(st);
                }
                Ok(Err(e)) => report.warnings.push(format!("Sortitoutsi unavailable: {e}")),
                Err(_) => report.warnings.push("Sortitoutsi timed out (18s)".to_owned()),
            }
            match bs_res {
                Ok(Ok(bs)) => {
                    summary.push(format!("BeSoccer: {} corroboration routes", bs.len()));
                    corroborators.extend(bs);
                }
                Ok(Err(e)) => report.warnings.push(format!("BeSoccer unavailable: {e}")),
                Err(_) => report.warnings.push("BeSoccer timed out (18s)".to_owned()),
            }
            match ss_res {
                Ok(Ok(ss)) => {
                    summary.push(format!("Sofascore: {} corroboration routes", ss.len()));
                    corroborators.extend(ss);
                }
                Ok(Err(e)) => report.warnings.push(format!("Sofascore unavailable: {e}")),
                Err(_) => report.warnings.push("Sofascore timed out (18s)".to_owned()),
            }
            match sw_res {
                Ok(Ok(sw)) => {
                    summary.push(format!("Soccerway: {} corroboration routes", sw.len()));
                    corroborators.extend(sw);
                }
                Ok(Err(e)) => report.warnings.push(format!("Soccerway unavailable: {e}")),
                Err(_) => report.warnings.push("Soccerway timed out (18s)".to_owned()),
            }

            report.sources_summary.extend(summary.clone());
            if let Some(parent) = cc_cache_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let to_cache = CrossCheckCache {
                dated: dated_extra.clone(),
                fast_signals: fast_signals.clone(),
                corroborators: corroborators.clone(),
                summary,
            };
            if let Ok(json) = serde_json::to_string(&to_cache) {
                let _ = std::fs::write(&cc_cache_path, json);
            }
            (dated_extra, fast_signals, corroborators)
        };

        let batches = vec![scrape.transfers.clone(), dated_extra];
        reconciled_transfers = reconcile_transfer_sources(batches, fast_signals, corroborators);
    }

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
    let mut free_slots = of.collect_free_player_slots();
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
            prioritized_members.sort_by_key(|m| {
                let already_here = player_index
                    .match_member(m, club_idx, &claimed_players)
                    .is_some_and(|pid| current_club_ids.contains(&pid));
                let has_shirt = m.shirt_number.is_some_and(|n| (1..=99).contains(&n));
                let is_senior = m.age >= 20;
                (
                    std::cmp::Reverse(already_here),
                    std::cmp::Reverse(has_shirt),
                    std::cmp::Reverse(is_senior),
                    std::cmp::Reverse(m.age),
                )
            });
            prioritized_members.truncate(32);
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

                // Update player bio/position/height data if requested
                if options.player_data {
                    let bio = PlayerBioUpdate {
                        age: (member.age >= 15 && member.age <= 46).then_some(member.age as u8),
                        height_cm: member.height_cm,
                        weight_kg: None,
                        nationality_id: parse_nation_id(&member.nationality),
                        left_footed: None,
                        reg_pos: Pes6Position::from_modern_label(&member.position),
                        extra_positions: extra_pos.clone(),
                    };
                    if of.update_player_bio(pid, &bio) {
                        report.players_updated.push(format!(
                            "{} ({pes6_club_name}) [age={}, h={}, nat={}, pos={}]",
                            member.player_name,
                            member.age,
                            member.height_cm.map_or("-".to_owned(), |h| format!("{h}cm")),
                            member.nationality,
                            member.position
                        ));
                    }
                }

                // Adjust existing player's 26 PES 6 stats from FotMob rating / value / goals / assists
                if options.update_stats {
                    let club_tier = club_average_overall.get(&club_idx).copied().unwrap_or(72);
                    let cur_ov = of.player(pid).map(|p| p.overall).unwrap_or(club_tier);
                    if let Some((adj, reason)) =
                        compute_stats_adjustment(member, cur_ov, club_tier)
                    {
                        if of.adjust_player_stats(pid, &adj) {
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
                let reg_pos =
                    Pes6Position::from_modern_label(&member.position).unwrap_or(Pes6Position::Cm);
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
                let club_tier = club_average_overall.get(&club_idx).copied().unwrap_or(72);
                let target_ov = estimate_target_overall(member, club_tier, age);
                let (default_h, default_w) = match reg_pos {
                    Pes6Position::Gk => (189, 82),
                    Pes6Position::Cb | Pes6Position::Cwp => (186, 80),
                    Pes6Position::Cf => (182, 77),
                    _ => (178, 73),
                };
                let spec = NewPlayerSpec {
                    full_name: member.player_name.clone(),
                    age,
                    height_cm: member.height_cm.unwrap_or(default_h),
                    weight_kg: default_w,
                    nationality_id: nat_id,
                    left_footed: false,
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
                        report.transfers_applied.push(format!(
                            "{display_name}: {from_name} -> {pes6_club_name}"
                        ));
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

        // Apply real formation
        if options.formations {
            if let Some(ref form) = snap.formation {
                if of.apply_formation(club_idx, form) {
                    report
                        .formations_updated
                        .push(format!("{pes6_club_name}: {form}"));
                }
            }
        }

        // Resolve captain ID if available
        let captain_id = if options.captains {
            captain_by_team.get(&snap.team_id_fotmob).and_then(|cap_name| {
                let cap_folded = fl_text::fold_text(cap_name);
                target_member_ids
                    .iter()
                    .find(|(_, _, name)| fl_text::fold_text(name) == cap_folded)
                    .map(|(pid, _, _)| *pid)
            })
        } else {
            None
        };

        // Optimize Starting XI + bench
        if options.lineups {
            if of.optimize_lineup(club_idx, captain_id) {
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

    // 5b. Apply multi-source reconciled transfers for matched clubs (catches breaking transfers
    // verified by Transfermarkt/Wikipedia/corroborators not yet reflected on FotMob's squad page)
    if options.transfers && !reconciled_transfers.is_empty() {
        let matched_club_keys: Vec<(usize, String, String)> = matched
            .iter()
            .map(|m| {
                (
                    m.pes6_club.index,
                    m.pes6_club.name.clone(),
                    fl_text::clean_club_name(&m.fotmob_name),
                )
            })
            .collect();

        for tr in &reconciled_transfers {
            let has_secondary = tr
                .sources
                .iter()
                .any(|s| !s.eq_ignore_ascii_case("fotmob"));
            if !has_secondary && tr.sources.len() < 2 {
                continue;
            }
            let dest_raw = if tr.to_club_full_name.is_empty() {
                &tr.to_club
            } else {
                &tr.to_club_full_name
            };
            let dest_clean = fl_text::clean_club_name(dest_raw);
            if dest_clean.is_empty() {
                continue;
            }
            let target_club = matched_club_keys.iter().find(|(_, _, clean)| {
                *clean == dest_clean || fl_text::fuzz::token_set_ratio(clean, &dest_clean) >= 92.0
            });
            let Some(&(club_idx, ref pes6_club_name, _)) = target_club else {
                continue;
            };

            let synthetic_member = SquadMember {
                player_name: tr.player_name.clone(),
                player_id_fotmob: tr.player_id_fotmob,
                position: tr.position.clone(),
                nationality: tr.nationality.clone(),
                age: tr.age,
                shirt_number: tr.shirt_number,
                ..SquadMember::default()
            };
            let sources_tag = tr.sources.join(", ");
            let shirt = tr
                .shirt_number
                .and_then(|n| u8::try_from(n).ok())
                .filter(|&n| (1..=99).contains(&n));

            if let Some(pid) = player_index.match_member(&synthetic_member, club_idx, &HashSet::new()) {
                let already_in = of.find_player_club(pid) == Some(club_idx);
                if already_in {
                    report.corroborated_transfers.push(format!(
                        "{} -> {pes6_club_name} (confirmed by [{sources_tag}])",
                        tr.player_name
                    ));
                } else if of.transfer_player(pid, club_idx, shirt) {
                    report.corroborated_transfers.push(format!(
                        "{} -> {pes6_club_name} (applied via [{sources_tag}])",
                        tr.player_name
                    ));
                    report.transfers_applied.push(format!(
                        "{}: {} -> {pes6_club_name} [{sources_tag}]",
                        tr.player_name, tr.from_club
                    ));
                }
            }
        }
    }

    // 6. Post-update validation & save
    emit(&progress, "Validating", "Checking Option File integrity...", 0, 1);
    of.validate()
        .context("Post-update validation failed; nothing was written")?;

    if !options.preview {
        emit(&progress, "Saving", "Creating backup and writing Option File...", 0, 1);
        let backup = create_backup(&options.save_path)
            .context("Failed to create backup before saving")?;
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
