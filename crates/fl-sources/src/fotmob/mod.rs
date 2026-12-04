//! FotMob: the live transfer feed, per-club team payloads (transfers, squads,
//! shirt numbers, captains, last lineup, formation) and their parsers.
//!
//! Failure policy: any failed *fetch* of the feed or of
//! a requested club aborts the scrape with [`FotmobError::Incomplete`] — a
//! partial snapshot must never be applied. A payload that *parses* oddly never
//! aborts anything: the affected fields are simply missing (one shifted
//! payload never kills every club's gather).

pub(crate) mod cache;
pub(crate) mod parse;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use futures_util::future::try_join_all;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use self::cache::{CachedLineup, TEAM_CACHE_TTL, TeamPayloadCache};
pub use self::parse::window_disposition;
use self::parse::{
    Disposition, extract_captain, extract_shirt_number_updates, extract_squad_snapshot,
    extract_transfers_from_team_data, lineup_from_match_page_checked, parse_fotmob_item,
    payload_team_name, recent_team_match_pages_dated,
};
use crate::dates::{DateError, DateRange, SinceDate, Window, resolve_date_range};
use crate::http::{HttpClient, HttpError, Request, Response, RetryPolicy};
use crate::model::{CaptainUpdate, ScrapeResult, SquadSnapshot, Transfer, merge_transfers};

pub const TRANSFERS_URL: &str = "https://www.fotmob.com/transfers";
/// Safety bound on feed pagination (a broken endpoint must not loop forever).
pub const AUTO_PAGE_LIMIT: u32 = 250;

/// Headers FotMob API requests carry.
pub const DEFAULT_HEADERS: [(&str, &str); 3] = [
    (
        "User-Agent",
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) \
         Chrome/128.0.0.0 Safari/537.36",
    ),
    ("Accept", "application/json, text/plain, */*"),
    ("Referer", TRANSFERS_URL),
];

/// Headers for rendered match pages (override Accept/Referer of the defaults).
const PAGE_HEADERS: [(&str, &str); 2] = [
    ("Accept", "text/html,application/xhtml+xml"),
    ("Referer", "https://www.fotmob.com/"),
];

/// Feed page URL (`orderBy=lastModified`, EUR fees).
pub fn feed_url(page: u32, popular_only: bool) -> String {
    format!(
        "https://www.fotmob.com/api/data/transfers?orderBy=lastModified&page={page}&minFeeCurrency=EUR&popular={popular_only}"
    )
}

#[derive(Debug, thiserror::Error)]
pub enum FotmobError {
    /// The source failed before a complete snapshot was read; apply nothing.
    #[error("{0}")]
    Incomplete(String),
    #[error("scrape cancelled")]
    Cancelled,
}

impl From<DateError> for FotmobError {
    fn from(error: DateError) -> Self {
        Self::Incomplete(error.to_string())
    }
}

fn map_http(error: HttpError, label: &str) -> FotmobError {
    match error {
        HttpError::Cancelled => FotmobError::Cancelled,
        HttpError::Status { status, .. } => {
            FotmobError::Incomplete(format!("{label} returned HTTP {status}"))
        }
        HttpError::Transport { source, .. } => {
            FotmobError::Incomplete(format!("Error fetching {label}: {source}"))
        }
        HttpError::Json { message, .. } => {
            FotmobError::Incomplete(format!("Error fetching {label}: {message}"))
        }
    }
}

/// Tunables of a [`FotmobScraper`].
#[derive(Debug, Clone)]
pub struct FotmobOptions {
    /// Directory of the per-team payload cache; `None` disables caching.
    pub cache_dir: Option<PathBuf>,
    /// Cached payloads younger than this are reused without a request.
    pub cache_ttl: Duration,
    /// Clubs fetched concurrently.
    pub club_concurrency: usize,
    /// Pause after each club that needed a network request (held while the
    /// club's concurrency slot is taken).
    pub club_cooldown: StdDuration,
    pub retry: RetryPolicy,
}

impl Default for FotmobOptions {
    fn default() -> Self {
        Self {
            cache_dir: None,
            cache_ttl: TEAM_CACHE_TTL,
            club_concurrency: 4,
            club_cooldown: StdDuration::from_millis(500),
            retry: RetryPolicy::FOTMOB,
        }
    }
}

/// Scope of the global transfer-feed scrape.
#[derive(Debug, Clone, Default)]
pub struct FeedRequest {
    /// Page cap; `None` = [`AUTO_PAGE_LIMIT`] (reaching it is an error).
    pub max_pages: Option<u32>,
    pub popular_only: bool,
    pub since: Option<SinceDate>,
    pub window: Window,
}

/// Date scope for club scrapes.
#[derive(Debug, Clone, Default)]
pub struct ClubsRequest {
    pub since: Option<SinceDate>,
    pub window: Window,
    /// Do not open a finished match page when the team payload has no last
    /// lineup (callers that never use formations).
    pub skip_match_formations: bool,
}

/// Progress callback: `(message, index, total)`.
pub type ProgressFn<'a> = &'a (dyn Fn(&str, usize, usize) + Send + Sync);

pub struct FotmobScraper {
    http: HttpClient,
    options: FotmobOptions,
}

enum ObjectFetch {
    NotModified,
    Object(Value, Response),
}

struct ClubResult {
    transfers: Vec<Transfer>,
    pending: Vec<Transfer>,
    roster_updates: Vec<Transfer>,
    snapshot: SquadSnapshot,
    captains: Vec<CaptainUpdate>,
}

struct ClubRun<'a> {
    cache: &'a TeamPayloadCache,
    permits: Semaphore,
    range: DateRange,
    now: DateTime<Utc>,
    total: usize,
    /// Clubs whose payload has been processed so far (progress counter).
    done: AtomicUsize,
    progress: Option<ProgressFn<'a>>,
    skip_match_formations: bool,
}

impl FotmobScraper {
    pub fn new(http: HttpClient, options: FotmobOptions) -> Self {
        Self { http, options }
    }

    async fn fetch_object(
        &self,
        url: &str,
        label: &str,
        extra_headers: &[(String, String)],
    ) -> Result<ObjectFetch, FotmobError> {
        let request = Request::get(url)
            .headers(DEFAULT_HEADERS)
            .headers(extra_headers.iter().cloned());
        let response = self
            .http
            .execute(&request, &self.options.retry)
            .await
            .map_err(|e| map_http(e, label))?;
        match response.status {
            304 => Ok(ObjectFetch::NotModified),
            200 => {
                let value: Value = response
                    .json()
                    .map_err(|e| FotmobError::Incomplete(format!("Error fetching {label}: {e}")))?;
                if value.is_object() {
                    Ok(ObjectFetch::Object(value, response))
                } else {
                    Err(FotmobError::Incomplete(format!(
                        "{label} returned a non-object JSON payload"
                    )))
                }
            }
            status => Err(FotmobError::Incomplete(format!(
                "{label} returned HTTP {status}"
            ))),
        }
    }

    /// Fetch the global transfer feed, page by page, until it is empty or
    /// repeats. The feed is ordered by modification time, so an old item is
    /// no stop signal.
    pub async fn fetch_transfers(
        &self,
        request: &FeedRequest,
        now: DateTime<Utc>,
    ) -> Result<ScrapeResult, FotmobError> {
        let today = now.date_naive();
        let (start, end) = resolve_date_range(request.since.as_ref(), request.window, today)?;
        if let Some(start) = start {
            tracing::info!(
                "Scraping FotMob transfers window: {start} to {}",
                end.map_or("latest".to_owned(), |e| e.to_string())
            );
        }
        let page_limit = request.max_pages.unwrap_or(AUTO_PAGE_LIMIT);
        let mut transfers = Vec::new();
        let mut pending = Vec::new();
        let mut seen_pages: HashSet<[u8; 32]> = HashSet::new();
        for page in 1..=page_limit {
            let label = format!("FotMob page {page}");
            let url = feed_url(page, request.popular_only);
            tracing::debug!("Fetching FotMob API page {page}: {url}");
            let ObjectFetch::Object(data, _) = self.fetch_object(&url, &label, &[]).await? else {
                return Err(FotmobError::Incomplete(format!(
                    "{label} returned HTTP 304"
                )));
            };
            let raw_transfers = match data.get("transfers") {
                None => &[][..],
                Some(Value::Array(items)) => items.as_slice(),
                Some(_) => {
                    return Err(FotmobError::Incomplete(format!(
                        "{label} returned an invalid transfers field"
                    )));
                }
            };
            if raw_transfers.is_empty() {
                tracing::info!("FotMob page {page} returned empty transfers list. Stopping.");
                return Ok(ScrapeResult {
                    transfers,
                    pending_transfers: pending,
                    ..ScrapeResult::default()
                });
            }
            let signature: [u8; 32] =
                Sha256::digest(Value::Array(raw_transfers.to_vec()).to_string().as_bytes()).into();
            if !seen_pages.insert(signature) {
                tracing::warn!("FotMob page {page} repeated an earlier page. Stopping pagination.");
                return Ok(ScrapeResult {
                    transfers,
                    pending_transfers: pending,
                    ..ScrapeResult::default()
                });
            }
            tracing::info!("FotMob page {page} returned {} items", raw_transfers.len());

            let (mut eligible, mut parsed, mut malformed) = (0usize, 0usize, 0usize);
            for item in raw_transfers {
                if !item.is_object() {
                    malformed += 1;
                    continue;
                }
                if crate::lenient::is_truthy(item.get("contractExtension").unwrap_or(&Value::Null))
                {
                    continue;
                }
                eligible += 1;
                let Some(transfer) = parse_fotmob_item(item) else {
                    malformed += 1;
                    continue;
                };
                parsed += 1;
                match window_disposition(&transfer, start, end, today) {
                    Disposition::Keep => transfers.push(transfer),
                    Disposition::Pending => pending.push(transfer),
                    Disposition::Drop => {}
                }
            }
            if eligible > 0 && parsed == 0 {
                return Err(FotmobError::Incomplete(format!(
                    "{label} contained {eligible} transfer items but none matched the expected schema"
                )));
            }
            if malformed > 5.max(raw_transfers.len() / 2) {
                return Err(FotmobError::Incomplete(format!(
                    "{label} was mostly malformed ({malformed}/{} items)",
                    raw_transfers.len()
                )));
            }
        }
        Err(FotmobError::Incomplete(format!(
            "FotMob pagination reached safety limit ({page_limit} pages) before an empty or repeated page"
        )))
    }

    /// Team payload through the cache: fetch directly from FotMob's public SSR team page
    /// (`__NEXT_DATA__`), avoiding the wasted HTTP 401 roundtrip on `/api/data/teams`.
    async fn fetch_team(
        &self,
        team_id: i64,
        cache: &TeamPayloadCache,
        now: DateTime<Utc>,
    ) -> Result<Arc<Value>, FotmobError> {
        self.fetch_team_ssr(team_id, cache, now).await
    }

    async fn fetch_team_ssr(
        &self,
        team_id: i64,
        cache: &TeamPayloadCache,
        now: DateTime<Utc>,
    ) -> Result<Arc<Value>, FotmobError> {
        let url = format!("https://www.fotmob.com/teams/{team_id}/overview");
        let label = format!("FotMob team page {team_id}");
        let request = Request::get(&url)
            .headers(DEFAULT_HEADERS)
            .headers(PAGE_HEADERS);
        let response = self
            .http
            .execute(&request, &self.options.retry)
            .await
            .map_err(|e| map_http(e, &label))?;
        if response.status != 200 {
            return Err(FotmobError::Incomplete(format!(
                "{label} returned HTTP {}",
                response.status
            )));
        }
        let html = response.text();
        let marker = "id=\"__NEXT_DATA__\"";
        let start_tag = html.find(marker).ok_or_else(|| {
            FotmobError::Incomplete(format!("{label} missing __NEXT_DATA__ script"))
        })?;
        let json_start = html[start_tag..]
            .find('>')
            .map(|i| start_tag + i + 1)
            .ok_or_else(|| FotmobError::Incomplete(format!("{label} malformed __NEXT_DATA__")))?;
        let json_end = html[json_start..]
            .find("</script>")
            .map(|i| json_start + i)
            .ok_or_else(|| FotmobError::Incomplete(format!("{label} unclosed __NEXT_DATA__")))?;
        let root: Value = serde_json::from_str(&html[json_start..json_end])
            .map_err(|e| FotmobError::Incomplete(format!("{label} invalid JSON: {e}")))?;
        let key = format!("team-{team_id}");
        let team_obj = root
            .get("props")
            .and_then(|p| p.get("pageProps"))
            .and_then(|p| p.get("fallback"))
            .and_then(|f| f.get(&key))
            .filter(|v| v.is_object())
            .cloned()
            .ok_or_else(|| FotmobError::Incomplete(format!("{label} missing fallback['{key}']")))?;
        Ok(cache.update(team_id, team_obj, &response, now))
    }

    /// Read a team's modal formation and most frequent starters across its last 5
    /// finished match pages (so a single cup rotation does not overwrite the club's
    /// real tactical shape or regular Starting XI).
    pub(crate) async fn fetch_recent_team_tactics(
        &self,
        data: &Value,
        team_id: i64,
        team_name: &str,
        cache: &TeamPayloadCache,
    ) -> Result<
        Option<(
            Option<String>,
            String,
            Vec<String>,
            Option<crate::model::RealLineup>,
            Option<crate::model::RealLineup>,
            Vec<crate::model::RealLineup>,
        )>,
        FotmobError,
    > {
        let pages = recent_team_match_pages_dated(data, team_id, 5);
        if pages.is_empty() {
            return Ok(None);
        }
        let details = data.get("details");
        let mut names: Vec<String> = vec![team_name.to_owned()];
        for (_, match_team_name, _) in &pages {
            if let Some(n) = match_team_name {
                names.push(n.clone());
            }
        }
        for key in ["name", "shortName"] {
            names.push(crate::lenient::str_or_empty(
                details.and_then(|d| d.get(key)),
            ));
        }
        let mut visible_names: Vec<String> = Vec::new();
        for name in names.into_iter().filter(|n| !n.is_empty()) {
            if !visible_names.contains(&name) {
                visible_names.push(name);
            }
        }

        // Check up to 5 most recent finished matches (cached per match page URL)
        let mut observed_formations: Vec<(String, String)> = Vec::new();
        // (match index, page url, formation, spots) for every match with a full located XI
        let mut located: Vec<(usize, String, Option<String>, Vec<crate::model::LineupSpot>)> =
            Vec::new();
        let mut dates: Vec<chrono::NaiveDate> = Vec::new();
        let mut starter_counts: std::collections::HashMap<String, (usize, usize, String)> =
            std::collections::HashMap::new();
        for (match_idx, (page_url, _, played_on)) in pages.into_iter().enumerate() {
            dates.push(played_on);
            let (formation, starters, spots) = match cache.lineup(team_id, &page_url, &visible_names) {
                CachedLineup::Known {
                    formation,
                    starters,
                    spots,
                } => (formation, starters, spots),
                CachedLineup::Missing => {
                    let request = Request::get(page_url.as_str())
                        .headers(DEFAULT_HEADERS)
                        .headers(PAGE_HEADERS);
                    let html = match self.http.execute(&request, &self.options.retry).await {
                        Ok(response) if response.status == 200 => response.text(),
                        Ok(_) => continue,
                        Err(HttpError::Cancelled) => return Err(FotmobError::Cancelled),
                        Err(_) => continue,
                    };
                    let expected_id = page_url
                        .rsplit('/')
                        .next()
                        .and_then(|tail| tail.parse::<i64>().ok());
                    let lineup =
                        lineup_from_match_page_checked(&html, team_id, &visible_names, expected_id);
                    let (formation, starters, spots) = lineup
                        .map(|l| (l.formation, l.starters, l.spots))
                        .unwrap_or((None, Vec::new(), Vec::new()));
                    // Only remember pages that really had a lineup: an empty parse
                    // (page not ready yet, wrong fixture, layout change) must be retried
                    // on the next run instead of being frozen in the cache forever.
                    if formation.is_some() || starters.len() >= 11 {
                        cache.set_lineup(
                            team_id,
                            &page_url,
                            &visible_names,
                            formation.clone(),
                            starters.clone(),
                            spots.clone(),
                        );
                    }
                    (formation, starters, spots)
                }
            };
            if spots.len() == 11 {
                located.push((match_idx, page_url.clone(), formation.clone(), spots));
            }
            if let Some(f) = formation {
                observed_formations.push((f, page_url));
            }
            for sname in starters {
                let key = fl_text::fold_text(&sname);
                if key.is_empty() {
                    continue;
                }
                starter_counts
                    .entry(key)
                    .and_modify(|(c, first_idx, _)| {
                        *c += 1;
                        if match_idx < *first_idx {
                            *first_idx = match_idx;
                        }
                    })
                    .or_insert((1, match_idx, sname));
            }
        }

        let best_formation = if observed_formations.is_empty() {
            None
        } else {
            let mut counts: std::collections::HashMap<String, (usize, usize, String)> =
                std::collections::HashMap::new();
            for (idx, (form, url)) in observed_formations.into_iter().enumerate() {
                counts
                    .entry(form)
                    .and_modify(|(c, _, _)| *c += 1)
                    .or_insert((1, idx, url));
            }
            counts
                .into_iter()
                .max_by(|(_, (c1, i1, _)), (_, (c2, i2, _))| c1.cmp(c2).then_with(|| i2.cmp(i1)))
                .map(|(form, (_, _, url))| (form, url))
        };

        let mut ranked_starters: Vec<(usize, usize, String)> =
            starter_counts.into_values().collect();
        ranked_starters.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let top_starters: Vec<String> = ranked_starters
            .into_iter()
            .take(11)
            .map(|(_, _, name)| name)
            .collect();

        if best_formation.is_none() && top_starters.is_empty() {
            return Ok(None);
        }
        let (formation, source_url) = match best_formation {
            Some((f, url)) => (Some(f), url),
            None => (None, String::new()),
        };
        // Reference XI: the most recent match played with the usual (modal) formation;
        // without a formation label, the most recent located lineup.
        located.sort_by_key(|(idx, _, _, _)| *idx);
        let located_lineup = |idx: usize,
                              url: &String,
                              f: &Option<String>,
                              spots: &Vec<crate::model::LineupSpot>| crate::model::RealLineup {
            match_url: url.clone(),
            formation: f.clone(),
            players: spots.clone(),
            source: "FotMob".to_owned(),
            match_date: dates.get(idx).copied(),
            measured: true,
        };
        let reference = located
            .iter()
            .find(|(_, _, f, _)| formation.is_some() && f == &formation)
            .or_else(|| located.first())
            .map(|(idx, url, f, spots)| located_lineup(*idx, url, f, spots));
        let latest = located
            .first()
            .map(|(idx, url, f, spots)| located_lineup(*idx, url, f, spots));
        let candidates: Vec<crate::model::RealLineup> = located
            .iter()
            .map(|(idx, url, f, spots)| located_lineup(*idx, url, f, spots))
            .collect();
        Ok(Some((formation, source_url, top_starters, reference, latest, candidates)))
    }

    async fn fetch_club(&self, run: &ClubRun<'_>, team_id: i64) -> Result<ClubResult, FotmobError> {
        let _slot = run
            .permits
            .acquire()
            .await
            .expect("semaphore is never closed");
        tracing::info!("Fetching FotMob club {team_id}...");
        let cached = run.cache.fresh_payload(team_id, run.now);
        let used_network = cached.is_none();
        let data = match cached {
            Some(data) => data,
            None => {
                self.fetch_team(team_id, run.cache, run.now)
                    .await
                    .map_err(|error| match error {
                        FotmobError::Incomplete(message) => FotmobError::Incomplete(format!(
                            "Club scrape incomplete at FotMob team {team_id}: {message}"
                        )),
                        other => other,
                    })?
            }
        };

        let team_name = payload_team_name(&data, &team_id.to_string());
        if let Some(progress) = run.progress {
            let done = run.done.fetch_add(1, Ordering::Relaxed) + 1;
            progress(&format!("FotMob squads — {team_name}"), done, run.total);
        }
        let today = run.now.date_naive();
        let (transfers, pending) =
            extract_transfers_from_team_data(&data, run.range.0, run.range.1, today);
        let roster_updates = extract_shirt_number_updates(&data, team_id, &team_name);
        let mut snapshot = extract_squad_snapshot(&data, team_id, &team_name);
        let recent_tactics = if snapshot.complete && !run.skip_match_formations {
            self.fetch_recent_team_tactics(&data, team_id, &snapshot.club_name, run.cache)
                .await?
        } else {
            None
        };
        if let Some((formation, source_url, starters, reference, latest, candidates)) =
            recent_tactics
        {
            snapshot.latest_lineup = latest;
            snapshot.lineup_candidates = candidates;
            if reference.is_some() {
                snapshot.reference_lineup = reference;
                snapshot.tactics_recent = true;
            }
            if let Some(form) = formation {
                snapshot.formation = Some(form);
                snapshot.formation_source_url = source_url;
            }
            if !starters.is_empty() {
                snapshot.last_starters = starters;
                snapshot.tactics_recent = true;
            }
        }
        let captains = extract_captain(&data, team_id, &team_name)
            .into_iter()
            .collect();

        // Cooldown while independent clubs progress concurrently; payloads
        // served from the fresh cache made no team API request.
        if used_network {
            self.http
                .pause(self.options.club_cooldown)
                .await
                .map_err(|e| map_http(e, "club cooldown"))?;
        }
        Ok(ClubResult {
            transfers,
            pending,
            roster_updates,
            snapshot,
            captains,
        })
    }

    /// Fetch cached team payloads for FotMob club ids and extract dated
    /// transfers, squads, shirt numbers and captains. Any failed club aborts
    /// the whole scrape. Only complete squads become snapshots.
    pub async fn fetch_clubs(
        &self,
        club_ids: &[i64],
        request: &ClubsRequest,
        now: DateTime<Utc>,
        progress: Option<ProgressFn<'_>>,
    ) -> Result<ScrapeResult, FotmobError> {
        let mut seen = HashSet::new();
        let targets: Vec<i64> = club_ids
            .iter()
            .copied()
            .filter(|id| *id > 0 && seen.insert(*id))
            .collect();
        if targets.is_empty() {
            return Err(FotmobError::Incomplete(
                "No FotMob club IDs requested".to_owned(),
            ));
        }
        let range = resolve_date_range(request.since.as_ref(), request.window, now.date_naive())?;
        let cache =
            TeamPayloadCache::new(self.options.cache_dir.as_deref(), self.options.cache_ttl);
        let run = ClubRun {
            cache: &cache,
            permits: Semaphore::new(self.options.club_concurrency.max(1)),
            range,
            now,
            total: targets.len(),
            done: AtomicUsize::new(0),
            progress,
            skip_match_formations: request.skip_match_formations,
        };
        let results = try_join_all(
            targets
                .iter()
                .map(|team_id| self.fetch_club(&run, *team_id)),
        )
        .await;
        cache.save();
        let results = results?;

        let mut out = ScrapeResult::default();
        let (mut transfers, mut pending, mut roster) = (Vec::new(), Vec::new(), Vec::new());
        for club in results {
            transfers.extend(club.transfers);
            pending.extend(club.pending);
            roster.extend(club.roster_updates);
            if club.snapshot.complete {
                out.squad_snapshots.push(club.snapshot);
            }
            out.captain_updates.extend(club.captains);
        }
        out.transfers = merge_transfers(transfers);
        out.roster_updates = merge_transfers(roster);
        out.pending_transfers = merge_transfers(pending);
        Ok(out)
    }
}
