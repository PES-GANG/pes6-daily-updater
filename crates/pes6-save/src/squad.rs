//! PES 6 club squad rosters (32 players per club) and shirt numbers.

use crate::club::CLUB_TOTAL;
use crate::formation;

pub const NUM23_ADDR: usize = 657_956;
pub const NUM32_ADDR: usize = 659_635;
pub const SLOT23_ADDR: usize = 664_372;
pub const SLOT32_ADDR: usize = 667_730;

pub const CLUB_SQUAD_SIZE: usize = 32;
pub const CLUB_FORM_OFFSET: usize = 64; // club index c -> formation squad 64 + c

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SquadEntry {
    pub slot: usize,
    pub player_id: u16,
    /// Human-readable shirt number `1..=99` (None if unassigned / 0xFF).
    pub shirt_number: Option<u8>,
}

pub fn club_slot_base(club_idx: usize) -> usize {
    SLOT32_ADDR + club_idx * CLUB_SQUAD_SIZE * 2
}

pub fn club_num_base(club_idx: usize) -> usize {
    NUM32_ADDR + club_idx * CLUB_SQUAD_SIZE
}

pub fn club_form_squad(club_idx: usize) -> usize {
    CLUB_FORM_OFFSET + club_idx
}

/// Normalize a club's formation slot indirection so `slot[i]` maps directly to `i` (`0..32`).
/// Mirrors Compulsion's `Squads.fixForm(of, 73 + club_idx, true)`.
pub fn normalize_club_slots(data: &mut [u8], club_idx: usize) {
    if club_idx >= CLUB_TOTAL {
        return;
    }
    let form_sq = club_form_squad(club_idx);
    // Fast path: already identity-mapped (0..32)
    if (0..CLUB_SQUAD_SIZE).all(|i| usize::from(formation::get_slot(data, form_sq, i)) == i) {
        return;
    }
    let slot_base = club_slot_base(club_idx);
    let num_base = club_num_base(club_idx);

    let mut temp_slots = [0u8; CLUB_SQUAD_SIZE * 2];
    let mut temp_nums = [0u8; CLUB_SQUAD_SIZE];
    temp_slots.copy_from_slice(&data[slot_base..slot_base + CLUB_SQUAD_SIZE * 2]);
    temp_nums.copy_from_slice(&data[num_base..num_base + CLUB_SQUAD_SIZE]);

    let mut old_order = [0u8; CLUB_SQUAD_SIZE];
    for p in 0..CLUB_SQUAD_SIZE {
        let mapped = usize::from(formation::get_slot(data, form_sq, p)).min(CLUB_SQUAD_SIZE - 1);
        old_order[p] = mapped as u8;
        data[slot_base + p * 2] = temp_slots[mapped * 2];
        data[slot_base + p * 2 + 1] = temp_slots[mapped * 2 + 1];
        data[num_base + p] = temp_nums[mapped];
    }

    // Remap the 6 job indices (FK, CK, PK, Captain) to the new direct slot indices
    for j in 0..6 {
        let old_job = formation::get_job(data, form_sq, j);
        if let Some(new_idx) = old_order.iter().position(|&s| s == old_job) {
            formation::set_job(data, form_sq, j, new_idx as u8);
        }
    }

    for i in 0..CLUB_SQUAD_SIZE {
        formation::set_slot(data, form_sq, i, i as u8);
    }
}

/// Read all non-empty players in a club's squad (respecting current formation slot mapping).
pub fn read_club_squad(data: &[u8], club_idx: usize) -> Vec<SquadEntry> {
    if club_idx >= CLUB_TOTAL {
        return Vec::new();
    }
    let form_sq = club_form_squad(club_idx);
    let slot_base = club_slot_base(club_idx);
    let num_base = club_num_base(club_idx);

    let mut out = Vec::new();
    for p in 0..CLUB_SQUAD_SIZE {
        let mapped = usize::from(formation::get_slot(data, form_sq, p)).min(CLUB_SQUAD_SIZE - 1);
        let a = slot_base + mapped * 2;
        let pid = u16::from_le_bytes([data[a], data[a + 1]]);
        if pid != 0 {
            let raw_num = data[num_base + mapped];
            let shirt_number = if raw_num == 0xFF {
                None
            } else {
                Some(raw_num.saturating_add(1))
            };
            out.push(SquadEntry {
                slot: p,
                player_id: pid,
                shirt_number,
            });
        }
    }
    out
}

/// Compact bench slots `11..32` so there are no empty holes between bench players.
/// Expects `normalize_club_slots` to have been called.
pub fn tidy_bench(data: &mut [u8], club_idx: usize) {
    if club_idx >= CLUB_TOTAL {
        return;
    }
    let slot_base = club_slot_base(club_idx);
    let num_base = club_num_base(club_idx);
    let bench_len = CLUB_SQUAD_SIZE - 11;
    let mut temp_slots = vec![0u8; bench_len * 2];
    let mut temp_nums = vec![0xFFu8; bench_len];

    let mut out_idx = 0usize;
    for i in 11..CLUB_SQUAD_SIZE {
        let a = slot_base + i * 2;
        if !(data[a] == 0 && data[a + 1] == 0) {
            temp_slots[out_idx * 2] = data[a];
            temp_slots[out_idx * 2 + 1] = data[a + 1];
            temp_nums[out_idx] = data[num_base + i];
            out_idx += 1;
        }
    }
    data[slot_base + 22..slot_base + CLUB_SQUAD_SIZE * 2].copy_from_slice(&temp_slots);
    data[num_base + 11..num_base + CLUB_SQUAD_SIZE].copy_from_slice(&temp_nums);
}

/// Pick the lowest unused shirt number `1..=99` in a club.
pub fn next_free_shirt(data: &[u8], club_idx: usize, preferred: Option<u8>) -> u8 {
    let squad = read_club_squad(data, club_idx);
    let used: std::collections::HashSet<u8> = squad.iter().filter_map(|e| e.shirt_number).collect();
    if let Some(pref) = preferred {
        if (1..=99).contains(&pref) && !used.contains(&pref) {
            return pref;
        }
    }
    for n in 1..=99u8 {
        if !used.contains(&n) {
            return n;
        }
    }
    99
}

/// Find which club (if any) currently registers `player_id`.
pub fn find_player_club(data: &[u8], player_id: u16) -> Option<usize> {
    if player_id == 0 {
        return None;
    }
    for c in 0..CLUB_TOTAL {
        let slot_base = club_slot_base(c);
        for p in 0..CLUB_SQUAD_SIZE {
            let a = slot_base + p * 2;
            let pid = u16::from_le_bytes([data[a], data[a + 1]]);
            if pid == player_id {
                return Some(c);
            }
        }
    }
    None
}

/// Remove `player_id` from `club_idx`. If they were in the starting XI (`0..11`),
/// promotes the first available bench player into their slot so the XI stays full.
pub fn remove_player_from_club(data: &mut [u8], club_idx: usize, player_id: u16) -> bool {
    if club_idx >= CLUB_TOTAL || player_id == 0 {
        return false;
    }
    normalize_club_slots(data, club_idx);
    let slot_base = club_slot_base(club_idx);
    let num_base = club_num_base(club_idx);

    let mut found_slot = None;
    for i in 0..CLUB_SQUAD_SIZE {
        let a = slot_base + i * 2;
        if u16::from_le_bytes([data[a], data[a + 1]]) == player_id {
            found_slot = Some(i);
            break;
        }
    }
    let Some(slot) = found_slot else {
        return false;
    };

    data[slot_base + slot * 2] = 0;
    data[slot_base + slot * 2 + 1] = 0;
    data[num_base + slot] = 0xFF;

    // If removed from starting XI, pull a bench player into that slot
    if slot < 11 {
        for b in 11..CLUB_SQUAD_SIZE {
            let ba = slot_base + b * 2;
            if !(data[ba] == 0 && data[ba + 1] == 0) {
                data[slot_base + slot * 2] = data[ba];
                data[slot_base + slot * 2 + 1] = data[ba + 1];
                data[num_base + slot] = data[num_base + b];
                data[ba] = 0;
                data[ba + 1] = 0;
                data[num_base + b] = 0xFF;
                break;
            }
        }
    }

    tidy_bench(data, club_idx);
    true
}

/// Add `player_id` to `club_idx` in the first empty slot (preferring bench `11..32`,
/// then any empty starter slot). Returns `false` if the club already has 32 players
/// or the player is already registered there.
pub fn add_player_to_club(
    data: &mut [u8],
    club_idx: usize,
    player_id: u16,
    preferred_shirt: Option<u8>,
) -> bool {
    if club_idx >= CLUB_TOTAL || player_id == 0 {
        return false;
    }
    normalize_club_slots(data, club_idx);
    let slot_base = club_slot_base(club_idx);
    let num_base = club_num_base(club_idx);

    // Already in club?
    for i in 0..CLUB_SQUAD_SIZE {
        let a = slot_base + i * 2;
        if u16::from_le_bytes([data[a], data[a + 1]]) == player_id {
            return true;
        }
    }

    // Find an empty slot (bench first so we don't accidentally displace a starter)
    let empty_slot = (11..CLUB_SQUAD_SIZE)
        .chain(0..11)
        .find(|&i| {
            let a = slot_base + i * 2;
            data[a] == 0 && data[a + 1] == 0
        });
    let Some(slot) = empty_slot else {
        return false;
    };

    let shirt = next_free_shirt(data, club_idx, preferred_shirt);
    let bytes = player_id.to_le_bytes();
    data[slot_base + slot * 2] = bytes[0];
    data[slot_base + slot * 2 + 1] = bytes[1];
    data[num_base + slot] = shirt.saturating_sub(1);
    tidy_bench(data, club_idx);
    true
}

/// Assign a specific shirt number (`1..=99`) to `player_id` in `club_idx`.
/// If another player in the club already wears `shirt`, swaps their numbers so
/// there are never duplicate shirt numbers.
pub fn set_player_shirt_number(
    data: &mut [u8],
    club_idx: usize,
    player_id: u16,
    shirt: u8,
) -> bool {
    if club_idx >= CLUB_TOTAL || !(1..=99).contains(&shirt) {
        return false;
    }
    normalize_club_slots(data, club_idx);
    let slot_base = club_slot_base(club_idx);
    let num_base = club_num_base(club_idx);

    let target_slot = (0..CLUB_SQUAD_SIZE).find(|&i| {
        let a = slot_base + i * 2;
        u16::from_le_bytes([data[a], data[a + 1]]) == player_id
    });
    let Some(slot) = target_slot else {
        return false;
    };

    let encoded = shirt - 1;
    let current = data[num_base + slot];
    if current == encoded {
        return false;
    }

    // Swap if someone else already wears `encoded`
    for i in 0..CLUB_SQUAD_SIZE {
        if i != slot && data[num_base + i] == encoded {
            let a = slot_base + i * 2;
            if !(data[a] == 0 && data[a + 1] == 0) {
                data[num_base + i] = if current == 0xFF {
                    next_free_shirt(data, club_idx, None).saturating_sub(1)
                } else {
                    current
                };
            }
        }
    }
    data[num_base + slot] = encoded;
    true
}
