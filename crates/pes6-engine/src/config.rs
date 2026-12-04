//! Configuration, progress callbacks, and result report types for PES 6 Daily Edit.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Which real match the Starting XI and formation are copied from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FormationMode {
    /// Usual formation: the most used in the last 5 matches, copied from the last
    /// match played with it.
    #[default]
    Usual,
    /// Exactly the XI and formation of the most recent match.
    LastMatch,
}

/// Where new (missing) players are created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NewPlayerIds {
    /// Safe slots below 4414 only (empty ones, then duplicate/weakest free agents);
    /// 4784–4999 only as a last resort. Works with any PES6.exe.
    #[default]
    SafeSlots,
    /// Also the empty slots 4784–4999, right after the empty safe ones (needs PES6.exe
    /// patched with ml5000; without it those players show stats 1 in Master League).
    UnusedIds,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateOptions {
    pub save_path: PathBuf,
    pub transfers: bool,
    pub player_data: bool,
    pub update_stats: bool,
    /// Force full stat recalibration to the club's current division/country tier (bypasses ±2 cap).
    #[serde(default)]
    pub recalc_stats_by_division: bool,
    /// Rebuild every updated player's 26 abilities from the position template at his target
    /// level (keeping only ±4 of his own strengths), then apply the live bonuses once.
    #[serde(default)]
    pub rebalance_stats: bool,
    pub create_missing_players: bool,
    pub shirt_numbers: bool,
    pub captains: bool,
    pub formations: bool,
    pub lineups: bool,
    /// Habitual (most used in the last 5) or the last match.
    #[serde(default)]
    pub formation_mode: FormationMode,
    /// Where new players are created (safe slots < 4414, or also 4784–4999 with ml5000).
    #[serde(default)]
    pub new_player_ids: NewPlayerIds,
    pub preview: bool,
    /// Optional explicit set of PES 6 club indices (`0..140`) to update.
    /// `None` means all matched clubs.
    pub selected_clubs: Option<Vec<usize>>,
    /// Optional per-club manual FotMob team IDs (`pes6_club_index -> fotmob_id`).
    pub manual_fotmob_ids: HashMap<usize, i64>,
    /// Optional limit on number of clubs to process (None = all matched clubs).
    pub max_clubs: Option<usize>,
}

impl Default for UpdateOptions {
    fn default() -> Self {
        Self {
            save_path: PathBuf::new(),
            transfers: true,
            player_data: true,
            update_stats: true,
            recalc_stats_by_division: false,
            rebalance_stats: false,
            create_missing_players: true,
            shirt_numbers: true,
            captains: true,
            formations: true,
            lineups: true,
            formation_mode: FormationMode::Usual,
            new_player_ids: NewPlayerIds::SafeSlots,
            preview: false,
            selected_clubs: None,
            manual_fotmob_ids: HashMap::new(),
            max_clubs: None,
        }
    }
}

impl UpdateOptions {
    pub fn is_full(&self) -> bool {
        self.transfers
            && self.player_data
            && self.update_stats
            && self.create_missing_players
            && self.shirt_numbers
            && self.captains
            && self.formations
            && self.lineups
    }

    pub fn set_full(&mut self, enabled: bool) {
        self.transfers = enabled;
        self.player_data = enabled;
        self.update_stats = enabled;
        self.create_missing_players = enabled;
        self.shirt_numbers = enabled;
        self.captains = enabled;
        self.formations = enabled;
        self.lineups = enabled;
    }
}

#[derive(Debug, Clone)]
pub struct ProgressEvent {
    pub stage: String,
    pub detail: String,
    pub current: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClubPreviewSnapshot {
    pub club_index: usize,
    pub club_name: String,
    pub formation: Option<String>,
    pub source: String,
    pub slots: Vec<pes6_save::Pes6ClubSlotPreview>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunReport {
    pub preview: bool,
    pub save_path: PathBuf,
    pub backup_path: Option<PathBuf>,
    pub report_path: Option<PathBuf>,
    pub total_clubs_in_save: usize,
    pub matched_clubs: usize,
    pub scraped_clubs: usize,
    pub sources_summary: Vec<String>,
    pub corroborated_transfers: Vec<String>,
    pub transfers_applied: Vec<String>,
    pub players_updated: Vec<String>,
    pub stats_updated: Vec<String>,
    pub players_created: Vec<String>,
    pub shirts_updated: usize,
    pub captains_updated: Vec<String>,
    pub formations_updated: Vec<String>,
    pub lineups_optimized: usize,
    pub skipped_items: Vec<String>,
    pub warnings: Vec<String>,
    #[serde(default)]
    pub club_previews: Vec<ClubPreviewSnapshot>,
}

impl RunReport {
    pub fn render_text(&self) -> String {
        let mut out = String::new();
        let mode = if self.preview {
            "PREVIEW (no changes written)"
        } else {
            "APPLIED"
        };
        out.push_str(&format!("PES 6 Daily Edit Report — {mode}\n"));
        out.push_str(&format!("Option File: {}\n", self.save_path.display()));
        if let Some(ref b) = self.backup_path {
            out.push_str(&format!("Backup:      {}\n", b.display()));
        }
        out.push_str(&format!(
            "Clubs:       {}/{} matched, {} updated from live data\n",
            self.matched_clubs, self.total_clubs_in_save, self.scraped_clubs
        ));
        out.push_str(&format!(
            "Summary:     {} transfers ({} cross-checked), {} bio updated, {} stats adjusted, {} players created, {} shirts, {} captains, {} formations, {} lineups\n\n",
            self.transfers_applied.len(),
            self.corroborated_transfers.len(),
            self.players_updated.len(),
            self.stats_updated.len(),
            self.players_created.len(),
            self.shirts_updated,
            self.captains_updated.len(),
            self.formations_updated.len(),
            self.lineups_optimized,
        ));

        if !self.sources_summary.is_empty() {
            out.push_str("=== SOURCES CONSULTED ===\n");
            for line in &self.sources_summary {
                out.push_str(&format!("  @ {line}\n"));
            }
            out.push('\n');
        }
        if !self.corroborated_transfers.is_empty() {
            out.push_str(&format!(
                "=== MULTI-SOURCE RECONCILED TRANSFERS ({}) ===\n",
                self.corroborated_transfers.len()
            ));
            for line in &self.corroborated_transfers {
                out.push_str(&format!("  ✔ {line}\n"));
            }
            out.push('\n');
        }

        if !self.transfers_applied.is_empty() {
            out.push_str(&format!(
                "=== TRANSFERS ({}) ===\n",
                self.transfers_applied.len()
            ));
            for line in &self.transfers_applied {
                out.push_str(&format!("  + {line}\n"));
            }
            out.push('\n');
        }
        if !self.players_created.is_empty() {
            out.push_str(&format!(
                "=== NEW PLAYERS CREATED ({}) ===\n",
                self.players_created.len()
            ));
            for line in &self.players_created {
                out.push_str(&format!("  * {line}\n"));
            }
            out.push('\n');
        }
        if !self.stats_updated.is_empty() {
            out.push_str(&format!(
                "=== PLAYER STATS ADJUSTED ({}) ===\n",
                self.stats_updated.len()
            ));
            for line in &self.stats_updated {
                out.push_str(&format!("  ^ {line}\n"));
            }
            out.push('\n');
        }
        if !self.players_updated.is_empty() {
            out.push_str(&format!(
                "=== PLAYER DATA UPDATED ({}) ===\n",
                self.players_updated.len()
            ));
            for line in &self.players_updated {
                out.push_str(&format!("  ~ {line}\n"));
            }
            out.push('\n');
        }
        if !self.formations_updated.is_empty() {
            out.push_str(&format!(
                "=== FORMATIONS ({}) ===\n",
                self.formations_updated.len()
            ));
            for line in &self.formations_updated {
                out.push_str(&format!("  # {line}\n"));
            }
            out.push('\n');
        }
        if !self.captains_updated.is_empty() {
            out.push_str(&format!(
                "=== CAPTAINS ({}) ===\n",
                self.captains_updated.len()
            ));
            for line in &self.captains_updated {
                out.push_str(&format!("  C {line}\n"));
            }
            out.push('\n');
        }
        if !self.skipped_items.is_empty() {
            out.push_str(&format!("=== SKIPPED ({}) ===\n", self.skipped_items.len()));
            for line in &self.skipped_items {
                out.push_str(&format!("  - {line}\n"));
            }
            out.push('\n');
        }
        if !self.warnings.is_empty() {
            out.push_str(&format!("=== WARNINGS ({}) ===\n", self.warnings.len()));
            for line in &self.warnings {
                out.push_str(&format!("  ! {line}\n"));
            }
        }
        out
    }
}
