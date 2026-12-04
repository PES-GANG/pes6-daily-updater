//! High-level PES 6 PC Option File handle with validation, safe saving, and free-slot allocation.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::club::{CLUB_TOTAL, Pes6Club, read_all_clubs};
use crate::constants::OF_BYTE_LENGTH;
use crate::crypto::{decrypt_pc_option_file, encrypt_pc_option_file, verify_checksums, xor_pc_layer};
use crate::formation;
use crate::player::{
    NewPlayerSpec, PLAYER_FIRST_EDIT, PLAYER_FIRST_UNUSED, PLAYER_LAST_EDIT_EXCL,
    PLAYER_TOTAL_STD, Pes6Player, Pes6Position, PlayerBioUpdate, StatsAdjustment,
    adjust_player_stats, all_player_ids, compute_overall, initialize_new_player, player_address,
    update_player_bio,
};
use crate::squad::{self, SquadEntry};

/// Snapshot of a single player slot in a PES 6 club lineup/squad for visual preview.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pes6ClubSlotPreview {
    pub slot_index: usize,
    pub player_id: u16,
    pub name: String,
    pub shirt_number: u8,
    pub age: u8,
    pub overall: u8,
    pub reg_pos: String,
    pub form_role: String,
    pub pitch_x: u8,
    pub pitch_y: u8,
    pub is_captain: bool,
}

#[derive(Debug, Error)]
pub enum SaveError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid Option File size: expected {expected} bytes, got {actual} bytes")]
    InvalidSize { expected: usize, actual: usize },
    #[error("Option File checksum mismatch in block {0}")]
    BadChecksum(usize),
    #[error("validation failed: {0}")]
    Validation(String),
}

pub struct OptionFile {
    pub data: Vec<u8>,
}

impl OptionFile {
    /// Load and decrypt a PES 6 PC Option File (`KONAMI-WIN32PES6OPT` / `KONAMI-WIN32WEXUOPT`).
    pub fn load(path: &Path) -> Result<Self, SaveError> {
        let mut data = std::fs::read(path)?;
        if data.len() != OF_BYTE_LENGTH {
            return Err(SaveError::InvalidSize {
                expected: OF_BYTE_LENGTH,
                actual: data.len(),
            });
        }
        // Check checksums after removing PC XOR layer
        xor_pc_layer(&mut data);
        if let Err(block) = verify_checksums(&data) {
            return Err(SaveError::BadChecksum(block));
        }
        crate::crypto::decrypt_blocks(&mut data);
        Ok(Self { data })
    }

    /// Construct from already-encrypted raw PC bytes (useful for tests).
    pub fn from_encrypted_bytes(mut bytes: Vec<u8>) -> Result<Self, SaveError> {
        if bytes.len() != OF_BYTE_LENGTH {
            return Err(SaveError::InvalidSize {
                expected: OF_BYTE_LENGTH,
                actual: bytes.len(),
            });
        }
        decrypt_pc_option_file(&mut bytes);
        Ok(Self { data: bytes })
    }

    /// Validate structural integrity before saving.
    pub fn validate(&self) -> Result<(), SaveError> {
        if self.data.len() != OF_BYTE_LENGTH {
            return Err(SaveError::InvalidSize {
                expected: OF_BYTE_LENGTH,
                actual: self.data.len(),
            });
        }
        for c in 0..CLUB_TOTAL {
            let entries = squad::read_club_squad(&self.data, c);
            let mut seen = HashSet::new();
            for e in &entries {
                if player_address(e.player_id).is_none() {
                    return Err(SaveError::Validation(format!(
                        "club {c} references invalid player id {}",
                        e.player_id
                    )));
                }
                if !seen.insert(e.player_id) {
                    return Err(SaveError::Validation(format!(
                        "club {c} has duplicate player id {}",
                        e.player_id
                    )));
                }
            }
        }
        Ok(())
    }

    /// Encrypt, recalculate checksums, and write to `path` atomically.
    pub fn save(&self, path: &Path) -> Result<(), SaveError> {
        self.validate()?;
        let mut out = self.data.clone();
        encrypt_pc_option_file(&mut out);

        // Atomic write via temp file in the same directory
        let tmp = path.with_extension("pes6tmp");
        std::fs::write(&tmp, &out)?;
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn clubs(&self) -> Vec<Pes6Club> {
        read_all_clubs(&self.data)
    }

    pub fn club_leagues(&self) -> Vec<crate::league::Pes6LeagueGroup> {
        crate::league::read_club_leagues(&self.data)
    }

    pub fn players(&self) -> Vec<Pes6Player> {
        all_player_ids()
            .filter_map(|id| Pes6Player::read(&self.data, id))
            .collect()
    }

    pub fn player(&self, id: u16) -> Option<Pes6Player> {
        Pes6Player::read(&self.data, id)
    }

    pub fn club_squad(&self, club_idx: usize) -> Vec<SquadEntry> {
        squad::read_club_squad(&self.data, club_idx)
    }

    pub fn find_player_club(&self, player_id: u16) -> Option<usize> {
        squad::find_player_club(&self.data, player_id)
    }

    /// Collect all player IDs currently registered in any club.
    pub fn registered_club_players(&self) -> HashSet<u16> {
        let mut set = HashSet::new();
        for c in 0..CLUB_TOTAL {
            for e in squad::read_club_squad(&self.data, c) {
                set.insert(e.player_id);
            }
        }
        set
    }

    /// Collect all player IDs currently registered in any national team (`0..64`).
    pub fn registered_national_players(&self) -> HashSet<u16> {
        let mut set = HashSet::new();
        for team in 0..64usize {
            let base = squad::SLOT23_ADDR + team * 23 * 2;
            for p in 0..23usize {
                let a = base + p * 2;
                let pid = u16::from_le_bytes([self.data[a], self.data[a + 1]]);
                if pid != 0 {
                    set.insert(pid);
                }
            }
        }
        set
    }

    /// Count how many slots are available for creating new players (every unattached slot
    /// below 4414 or in `4784..=4999` / `32768..32952`).
    pub fn available_creation_slots(&self) -> usize {
        self.ordered_free_slots(&HashSet::new()).len()
    }

    /// Find a free player slot to create a missing player (first of [`Self::ordered_free_slots`]).
    pub fn find_free_player_slot(&self) -> Option<u16> {
        self.find_free_player_slot_excluding(&HashSet::new())
    }

    pub fn find_free_player_slot_excluding(&self, exclude: &HashSet<u16>) -> Option<u16> {
        self.ordered_free_slots(exclude).into_iter().next()
    }

    /// Precompute all currently free/recyclable player slot IDs in priority order
    /// (see [`Self::ordered_free_slots`]).
    pub fn collect_free_player_slots(&self) -> std::collections::VecDeque<u16> {
        self.ordered_free_slots(&HashSet::new()).into_iter().collect()
    }

    /// Like [`Self::collect_free_player_slots`]; with `use_unused_ids` (PES6.exe patched with
    /// ml5000, so ids `4784..=4999` keep their stats in Master League) the empty slots of
    /// that range come right after the empty slots below 4414, before any free agent is
    /// overwritten.
    pub fn collect_free_player_slots_with(
        &self,
        use_unused_ids: bool,
    ) -> std::collections::VecDeque<u16> {
        let safe = self.ordered_free_slots(&HashSet::new());
        if !use_unused_ids {
            return safe.into_iter().collect();
        }
        let is_unused_range = |id: u16| (PLAYER_FIRST_UNUSED..=PLAYER_TOTAL_STD).contains(&id);
        let empty_unused: Vec<u16> = safe
            .iter()
            .copied()
            .filter(|&id| {
                is_unused_range(id)
                    && Pes6Player::read(&self.data, id).is_some_and(|p| p.is_unused_slot())
            })
            .collect();
        let mut out: Vec<u16> = Vec::with_capacity(safe.len());
        let mut inserted = false;
        for id in safe {
            if empty_unused.contains(&id) {
                continue;
            }
            let empty_low = id < 4414
                && Pes6Player::read(&self.data, id).is_some_and(|p| p.is_unused_slot());
            if !inserted && !empty_low {
                out.extend(empty_unused.iter().copied());
                inserted = true;
            }
            out.push(id);
        }
        if !inserted {
            out.extend(empty_unused);
        }
        out.into_iter().collect()
    }

    /// Free player slots in priority order. In Master League PES 6 only keeps the stats of
    /// players with ids below 4784 (about 45 loops and tables of PES6.exe stop at 4784), so a
    /// player created in `4784..=4999` shows stats 0/1 there. Edited-player ids
    /// (`32768..32952`) are outside that range too. Order:
    /// 1. Empty slots in `1473..4414` (unattached).
    /// 2. Duplicate free agents in `1473..4414`: copies of a player already in a squad (same
    ///    name and nationality, age within 3 years). Replacing them loses nothing.
    /// 3. The other free agents in `1473..4414`, weakest first.
    /// 4. Last resort (they lose their stats in Master League): unattached slots in
    ///    `4784..=4999` and `32768..32952`, empty ones first.
    pub fn ordered_free_slots(&self, exclude: &HashSet<u16>) -> Vec<u16> {
        let mut registered = self.registered_club_players();
        registered.extend(self.registered_national_players());

        let key = |name: &str| fl_text::normalize_alnum(name).replace(' ', "");
        let mut by_name: std::collections::HashMap<String, Vec<(u8, u8)>> = std::collections::HashMap::new();
        for &id in &registered {
            if let Some(p) = Pes6Player::read(&self.data, id) {
                let k = key(&p.name);
                if k.len() >= 3 {
                    by_name.entry(k).or_default().push((p.nationality_id, p.age));
                }
            }
        }

        let mut empty = Vec::new();
        let mut dups: Vec<(u8, u16)> = Vec::new();
        let mut rest: Vec<(u8, u16)> = Vec::new();
        for id in (1473..4414u16).rev() {
            if registered.contains(&id) || exclude.contains(&id) {
                continue;
            }
            let Some(p) = Pes6Player::read(&self.data, id) else { continue };
            if p.is_unused_slot() {
                empty.push(id);
                continue;
            }
            let copy = by_name.get(&key(&p.name)).is_some_and(|v| {
                v.iter().any(|&(nat, age)| nat == p.nationality_id && age.abs_diff(p.age) <= 3)
            });
            if copy {
                dups.push((p.overall, id));
            } else {
                rest.push((p.overall, id));
            }
        }
        dups.sort();
        rest.sort();

        let mut late_empty = Vec::new();
        let mut late = Vec::new();
        for id in (PLAYER_FIRST_UNUSED..=PLAYER_TOTAL_STD).chain(PLAYER_FIRST_EDIT..PLAYER_LAST_EDIT_EXCL) {
            if registered.contains(&id) || exclude.contains(&id) {
                continue;
            }
            if Pes6Player::read(&self.data, id).is_some_and(|p| p.is_unused_slot()) {
                late_empty.push(id);
            } else {
                late.push(id);
            }
        }

        let mut out = empty;
        out.extend(dups.into_iter().map(|(_, id)| id));
        out.extend(rest.into_iter().map(|(_, id)| id));
        out.extend(late_empty);
        out.extend(late);
        out
    }

    /// Populate a specific pre-allocated free slot ID with a new player (`O(1)`).
    pub fn create_player_in_slot(&mut self, id: u16, spec: &NewPlayerSpec) -> bool {
        initialize_new_player(&mut self.data, id, spec)
    }

    /// Transfer `player_id` to `to_club` when `prev_club` is already known (`O(1)`).
    pub fn transfer_player_from(
        &mut self,
        player_id: u16,
        prev_club: Option<usize>,
        to_club: usize,
        preferred_shirt: Option<u8>,
    ) -> bool {
        if let Some(prev) = prev_club {
            if prev == to_club {
                if let Some(shirt) = preferred_shirt {
                    squad::set_player_shirt_number(&mut self.data, to_club, player_id, shirt);
                }
                return true;
            }
            squad::remove_player_from_club(&mut self.data, prev, player_id);
        }
        squad::add_player_to_club(&mut self.data, to_club, player_id, preferred_shirt)
    }

    /// Create a new player in a free slot and return their assigned player ID.
    pub fn create_player(&mut self, spec: &NewPlayerSpec) -> Option<u16> {
        self.create_player_excluding(spec, &HashSet::new())
    }

    /// Create a new player in a free slot while skipping any IDs in `exclude`.
    pub fn create_player_excluding(
        &mut self,
        spec: &NewPlayerSpec,
        exclude: &HashSet<u16>,
    ) -> Option<u16> {
        let id = self.find_free_player_slot_excluding(exclude)?;
        if initialize_new_player(&mut self.data, id, spec) {
            Some(id)
        } else {
            None
        }
    }

    /// Update an existing player's biographical/position data.
    pub fn update_player_bio(&mut self, id: u16, upd: &PlayerBioUpdate) -> bool {
        update_player_bio(&mut self.data, id, upd)
    }

    /// Rebuild a player's abilities for `target_overall` (see [`rebalance_player_abilities`]).
    pub fn rebalance_player_abilities(&mut self, id: u16, target_overall: u8) -> bool {
        crate::player::rebalance_player_abilities(&mut self.data, id, target_overall)
    }

    /// Gently adjust an existing player's PES 6 stats from live performance data.
    pub fn adjust_player_stats(&mut self, id: u16, adj: &StatsAdjustment) -> bool {
        adjust_player_stats(&mut self.data, id, adj)
    }

    /// Transfer `player_id` to `to_club` (removing them from their previous club if any).
    pub fn transfer_player(
        &mut self,
        player_id: u16,
        to_club: usize,
        preferred_shirt: Option<u8>,
    ) -> bool {
        if let Some(prev) = squad::find_player_club(&self.data, player_id) {
            if prev == to_club {
                if let Some(shirt) = preferred_shirt {
                    squad::set_player_shirt_number(&mut self.data, to_club, player_id, shirt);
                }
                return true;
            }
            squad::remove_player_from_club(&mut self.data, prev, player_id);
        }
        squad::add_player_to_club(&mut self.data, to_club, player_id, preferred_shirt)
    }

    pub fn release_player(&mut self, club_idx: usize, player_id: u16) -> bool {
        squad::remove_player_from_club(&mut self.data, club_idx, player_id)
    }

    pub fn set_shirt_number(&mut self, club_idx: usize, player_id: u16, shirt: u8) -> bool {
        squad::set_player_shirt_number(&mut self.data, club_idx, player_id, shirt)
    }

    pub fn set_captain(&mut self, club_idx: usize, player_id: u16) -> bool {
        formation::set_club_captain(&mut self.data, club_idx, player_id)
    }

    pub fn apply_formation(&mut self, club_idx: usize, formation_name: &str) -> bool {
        formation::apply_club_formation(&mut self.data, club_idx, formation_name)
    }

    /// Write a formation built from a real lineup to A, B and C (neutral arrows).
    pub fn write_formation_abc(
        &mut self,
        club_idx: usize,
        places: &[crate::real_lineup::Place; 11],
    ) -> bool {
        crate::real_lineup::write_formation_abc(&mut self.data, club_idx, places)
    }

    /// Put the real starters in their exact places, sort the bench and set the captain.
    pub fn write_real_lineup(
        &mut self,
        club_idx: usize,
        places: &[crate::real_lineup::Place; 11],
        starters: &[Option<u16>; 11],
        captain: Option<u16>,
    ) -> bool {
        crate::real_lineup::write_real_lineup(&mut self.data, club_idx, places, starters, captain)
    }

    pub fn optimize_lineup(&mut self, club_idx: usize, preferred_captain: Option<u16>) -> bool {
        formation::optimize_club_lineup(&mut self.data, club_idx, preferred_captain)
    }

    pub fn optimize_lineup_with_starters(
        &mut self,
        club_idx: usize,
        preferred_captain: Option<u16>,
        preferred_starters: &[u16],
    ) -> bool {
        formation::optimize_club_lineup_with_starters(
            &mut self.data,
            club_idx,
            preferred_captain,
            preferred_starters,
        )
    }

    /// Decode a club's custom 64x64 RGBA emblem from the Option File (if assigned).
    pub fn club_emblem_rgba(&self, club_idx: usize) -> Option<(usize, usize, Vec<u8>)> {
        crate::club::read_club_emblem_rgba(&self.data, club_idx)
    }

    /// Build a visual preview snapshot of how a club's Starting XI, bench, formation coordinates,
    /// shirt numbers, and captain currently look in this Option File.
    pub fn club_lineup_preview(&self, club_idx: usize) -> Vec<Pes6ClubSlotPreview> {
        if club_idx >= CLUB_TOTAL {
            return Vec::new();
        }
        let pos_label = |p: Pes6Position| -> &'static str {
            match p {
                Pes6Position::Gk => "GK",
                Pes6Position::Cwp => "CWP",
                Pes6Position::Cb => "CB",
                Pes6Position::Sb => "SB",
                Pes6Position::Dm => "DMF",
                Pes6Position::Wb => "WB",
                Pes6Position::Cm => "CMF",
                Pes6Position::Sm => "SMF",
                Pes6Position::Am => "AMF",
                Pes6Position::Wg => "WF",
                Pes6Position::Ss => "SS",
                Pes6Position::Cf => "CF",
            }
        };

        let form_squad = squad::club_form_squad(club_idx);
        let slot_base = squad::club_slot_base(club_idx);
        let num_base = squad::club_num_base(club_idx);
        let captain_slot = formation::get_job(&self.data, form_squad, formation::JOB_CAPTAIN);

        let mut out = Vec::new();
        for i in 0..squad::CLUB_SQUAD_SIZE {
            let mapped = formation::get_slot(&self.data, form_squad, i) as usize;
            let raw_slot = if mapped < squad::CLUB_SQUAD_SIZE {
                mapped
            } else {
                i
            };
            let a = slot_base + raw_slot * 2;
            let pid = u16::from_le_bytes([self.data[a], self.data[a + 1]]);
            if pid == 0 {
                continue;
            }
            let raw_num = self.data[num_base + raw_slot];
            let shirt_number = if raw_num < 99 { raw_num + 1 } else { 0 };
            let Some(player) = Pes6Player::read(&self.data, pid) else {
                continue;
            };
            let overall = compute_overall(&self.data, pid, player.reg_pos);
            let reg_pos = pos_label(player.reg_pos).to_owned();
            let (form_role, pitch_x, pitch_y) = if i < 11 {
                let code = formation::get_pos(&self.data, form_squad, 0, i);
                let role = pos_label(formation::form_pos_to_pes6(code)).to_owned();
                let (x, y) = formation::get_xy(&self.data, form_squad, 0, i);
                (role, x, y)
            } else {
                (String::new(), 0, 0)
            };
            out.push(Pes6ClubSlotPreview {
                slot_index: i,
                player_id: pid,
                name: player.name,
                shirt_number,
                age: player.age,
                overall,
                reg_pos,
                form_role,
                pitch_x,
                pitch_y,
                is_captain: i < 11 && (i as u8) == captain_slot,
            });
        }
        out
    }
}
