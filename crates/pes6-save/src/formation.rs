//! PES 6 formations, pitch coordinates, tactics/strategies, jobs (captain/set-pieces),
//! and Starting XI + bench optimization.

use crate::club::CLUB_TOTAL;
use crate::player::{Pes6Position, compute_overall, has_position};
use crate::squad::{CLUB_SQUAD_SIZE, club_form_squad, club_num_base, club_slot_base, normalize_club_slots};

pub const FORM_START_ADDR: usize = 677_202;
pub const FORM_SQUAD_SIZE: usize = 364;
pub const FORM_ABC_SIZE: usize = 82;

pub const JOB_LONG_FK: usize = 0;
pub const JOB_SHORT_FK: usize = 1;
pub const JOB_LEFT_CK: usize = 2;
pub const JOB_RIGHT_CK: usize = 3;
pub const JOB_PENALTY: usize = 4;
pub const JOB_CAPTAIN: usize = 5;

pub fn get_slot(data: &[u8], squad: usize, i: usize) -> u8 {
    data[FORM_START_ADDR + 6 + FORM_SQUAD_SIZE * squad + i]
}

pub fn set_slot(data: &mut [u8], squad: usize, i: usize, p: u8) {
    data[FORM_START_ADDR + 6 + FORM_SQUAD_SIZE * squad + i] = p;
}

pub fn get_job(data: &[u8], squad: usize, job: usize) -> u8 {
    data[FORM_START_ADDR + 111 + FORM_SQUAD_SIZE * squad + job]
}

pub fn set_job(data: &mut [u8], squad: usize, job: usize, starter_slot: u8) {
    data[FORM_START_ADDR + 111 + FORM_SQUAD_SIZE * squad + job] = starter_slot;
}

pub fn get_pos(data: &[u8], squad: usize, abc: usize, i: usize) -> u8 {
    data[FORM_START_ADDR + 138 + FORM_SQUAD_SIZE * squad + abc * FORM_ABC_SIZE + i]
}

pub fn set_pos(data: &mut [u8], squad: usize, abc: usize, i: usize, pos_code: u8) {
    data[FORM_START_ADDR + 138 + FORM_SQUAD_SIZE * squad + abc * FORM_ABC_SIZE + i] = pos_code;
}

pub fn set_xy(data: &mut [u8], squad: usize, abc: usize, i: usize, x: u8, y: u8) {
    if i == 0 || i > 10 {
        return;
    }
    let base = FORM_START_ADDR + 118 + FORM_SQUAD_SIZE * squad + abc * FORM_ABC_SIZE + 2 * (i - 1);
    data[base] = x;
    data[base + 1] = y;
}

pub fn set_strategy(data: &mut [u8], squad: usize, button: usize, strat: u8) {
    if button < 4 {
        data[FORM_START_ADDR + 102 + FORM_SQUAD_SIZE * squad + button] = strat;
    }
}

pub fn set_team_setting(data: &mut [u8], squad: usize, abc: usize, setting: usize, val: u8) {
    if setting < 5 {
        data[FORM_START_ADDR + 194 + FORM_SQUAD_SIZE * squad + abc * FORM_ABC_SIZE + setting] = val;
    }
}

/// Map a PES 6 formation position code (`0..=40`) to a [`Pes6Position`].
pub fn form_pos_to_pes6(code: u8) -> Pes6Position {
    match code {
        0 => Pes6Position::Gk,
        1..=3 | 6..=7 => Pes6Position::Cb,
        4..=5 => Pes6Position::Cwp,
        8 | 9 => Pes6Position::Sb,
        10..=14 => Pes6Position::Dm,
        15 | 16 => Pes6Position::Wb,
        17..=21 => Pes6Position::Cm,
        22 | 23 => Pes6Position::Sm,
        24..=28 => Pes6Position::Am,
        29 | 30 => Pes6Position::Wg,
        31..=35 => Pes6Position::Ss,
        36..=40 => Pes6Position::Cf,
        _ => Pes6Position::Cm,
    }
}

/// A 10-outfield-player formation slot template `(pos_code, x, y)`.
/// Slot 0 is always GK (`pos_code = 0`).
#[derive(Debug, Clone, Copy)]
pub struct FormationSlot {
    pub pos_code: u8,
    pub x: u8,
    pub y: u8,
}

/// Canonical PES 6 formation presets matching real-world FotMob formations.
pub fn preset_for_formation(name: &str) -> Option<[FormationSlot; 10]> {
    let norm = name.trim().replace(' ', "");
    let s = |pos_code: u8, x: u8, y: u8| FormationSlot { pos_code, x, y };
    match norm.as_str() {
        "4-3-3" | "4-1-2-3" => Some([
            s(1, 20, 38),  // LCB
            s(2, 20, 66),  // RCB
            s(8, 25, 14),  // LB
            s(9, 25, 90),  // RB
            s(12, 42, 52), // CDM
            s(18, 56, 32), // LCM
            s(19, 56, 72), // RCM
            s(29, 78, 18), // LWF
            s(30, 78, 86), // RWF
            s(38, 86, 52), // CF
        ]),
        "4-2-3-1" => Some([
            s(1, 20, 38),  // LCB
            s(2, 20, 66),  // RCB
            s(8, 25, 14),  // LB
            s(9, 25, 90),  // RB
            s(11, 44, 38), // LDM
            s(13, 44, 66), // RDM
            s(22, 68, 16), // LM
            s(26, 68, 52), // AM
            s(23, 68, 88), // RM
            s(38, 86, 52), // CF
        ]),
        "4-4-2" | "4-2-2-2" => Some([
            s(1, 20, 38),  // LCB
            s(2, 20, 66),  // RCB
            s(8, 25, 14),  // LB
            s(9, 25, 90),  // RB
            s(18, 50, 38), // LCM
            s(19, 50, 66), // RCM
            s(22, 56, 14), // LM
            s(23, 56, 90), // RM
            s(37, 84, 38), // LCF
            s(39, 84, 66), // RCF
        ]),
        "4-1-4-1" => Some([
            s(1, 20, 38),  // LCB
            s(2, 20, 66),  // RCB
            s(8, 25, 14),  // LB
            s(9, 25, 90),  // RB
            s(12, 40, 52), // DM
            s(18, 58, 38), // LCM
            s(19, 58, 66), // RCM
            s(22, 62, 14), // LM
            s(23, 62, 90), // RM
            s(38, 86, 52), // CF
        ]),
        "3-5-2" | "3-1-4-2" => Some([
            s(1, 20, 28),  // LCB
            s(2, 18, 52),  // CB
            s(3, 20, 76),  // RCB
            s(15, 48, 12), // LWB
            s(16, 48, 92), // RWB
            s(12, 42, 52), // DM
            s(18, 58, 34), // LCM
            s(19, 58, 70), // RCM
            s(37, 84, 38), // LCF
            s(39, 84, 66), // RCF
        ]),
        "3-4-3" | "3-4-2-1" => Some([
            s(1, 20, 28),  // LCB
            s(2, 18, 52),  // CB
            s(3, 20, 76),  // RCB
            s(15, 48, 12), // LWB
            s(16, 48, 92), // RWB
            s(18, 48, 38), // LCM
            s(19, 48, 66), // RCM
            s(29, 76, 20), // LWF
            s(30, 76, 84), // RWF
            s(38, 86, 52), // CF
        ]),
        "5-3-2" => Some([
            s(1, 18, 30),  // LCB
            s(2, 16, 52),  // CB
            s(3, 18, 74),  // RCB
            s(8, 28, 12),  // LB
            s(9, 28, 92),  // RB
            s(12, 46, 52), // DM
            s(18, 56, 32), // LCM
            s(19, 56, 72), // RCM
            s(37, 84, 38), // LCF
            s(39, 84, 66), // RCF
        ]),
        "5-4-1" => Some([
            s(1, 18, 30),  // LCB
            s(2, 16, 52),  // CB
            s(3, 18, 74),  // RCB
            s(8, 28, 12),  // LB
            s(9, 28, 92),  // RB
            s(18, 52, 38), // LCM
            s(19, 52, 66), // RCM
            s(22, 58, 16), // LM
            s(23, 58, 88), // RM
            s(38, 86, 52), // CF
        ]),
        "4-3-1-2" | "4-4-2-diamond" => Some([
            s(1, 20, 38),  // LCB
            s(2, 20, 66),  // RCB
            s(8, 25, 14),  // LB
            s(9, 25, 90),  // RB
            s(12, 42, 52), // DM
            s(18, 54, 30), // LCM
            s(19, 54, 74), // RCM
            s(26, 68, 52), // AM
            s(37, 84, 38), // LCF
            s(39, 84, 66), // RCF
        ]),
        _ => None,
    }
}

/// Apply a real-world formation preset to a club's default formation (`abc = 0`).
pub fn apply_club_formation(data: &mut [u8], club_idx: usize, formation_name: &str) -> bool {
    if club_idx >= CLUB_TOTAL {
        return false;
    }
    let Some(slots) = preset_for_formation(formation_name) else {
        return false;
    };
    let form_sq = club_form_squad(club_idx);
    set_pos(data, form_sq, 0, 0, 0); // GK
    for (idx, slot) in slots.iter().enumerate() {
        let i = idx + 1;
        set_pos(data, form_sq, 0, i, slot.pos_code);
        set_xy(data, form_sq, 0, i, slot.x, slot.y);
    }
    true
}

/// Set a club's captain by `player_id` (only if the player is in the Starting XI `0..11`).
pub fn set_club_captain(data: &mut [u8], club_idx: usize, player_id: u16) -> bool {
    if club_idx >= CLUB_TOTAL || player_id == 0 {
        return false;
    }
    normalize_club_slots(data, club_idx);
    let slot_base = club_slot_base(club_idx);
    let form_sq = club_form_squad(club_idx);

    for i in 0..11 {
        let a = slot_base + i * 2;
        if u16::from_le_bytes([data[a], data[a + 1]]) == player_id {
            set_job(data, form_sq, JOB_CAPTAIN, i as u8);
            return true;
        }
    }
    false
}

/// Pick the best Starting XI for the club's current formation positions and sort the bench
/// by overall rating. Preserves each player's shirt number and updates captain if `captain_id`
/// is provided.
pub fn optimize_club_lineup(
    data: &mut [u8],
    club_idx: usize,
    preferred_captain: Option<u16>,
) -> bool {
    if club_idx >= CLUB_TOTAL {
        return false;
    }
    normalize_club_slots(data, club_idx);
    let slot_base = club_slot_base(club_idx);
    let num_base = club_num_base(club_idx);
    let form_sq = club_form_squad(club_idx);

    // Collect all registered players + their raw shirt byte
    let mut members: Vec<(u16, u8)> = Vec::new();
    for i in 0..CLUB_SQUAD_SIZE {
        let a = slot_base + i * 2;
        let pid = u16::from_le_bytes([data[a], data[a + 1]]);
        if pid != 0 {
            members.push((pid, data[num_base + i]));
        }
    }
    if members.len() < 11 {
        return false;
    }

    // Read the 11 formation positions
    let mut target_positions = [Pes6Position::Cm; 11];
    target_positions[0] = Pes6Position::Gk;
    for i in 1..11 {
        target_positions[i] = form_pos_to_pes6(get_pos(data, form_sq, 0, i));
    }

    // Greedy best-fit assignment (GK first, then each outfield role)
    let mut used = vec![false; members.len()];
    let mut starters: Vec<(u16, u8)> = Vec::with_capacity(11);

    for &pos in &target_positions {
        let mut best_idx = None;
        let mut best_score = i32::MIN;
        for (idx, &(pid, _)) in members.iter().enumerate() {
            if used[idx] {
                continue;
            }
            let natural = has_position(data, pid, pos);
            let is_gk = has_position(data, pid, Pes6Position::Gk);
            let ov = i32::from(compute_overall(data, pid, pos));
            let score = if pos == Pes6Position::Gk {
                if is_gk { ov + 1000 } else { ov - 500 }
            } else if is_gk {
                ov - 1000 // never put a GK outfield if any outfield player exists
            } else if natural {
                ov + 200
            } else {
                ov
            };
            if score > best_score {
                best_score = score;
                best_idx = Some(idx);
            }
        }
        if let Some(idx) = best_idx {
            used[idx] = true;
            starters.push(members[idx]);
        }
    }

    // Remaining players on bench, sorted by their best overall rating descending
    let mut bench: Vec<(u16, u8)> = members
        .iter()
        .enumerate()
        .filter(|(i, _)| !used[*i])
        .map(|(_, &m)| m)
        .collect();
    bench.sort_by_key(|&(pid, _)| {
        let reg = crate::player::Pes6Player::read(data, pid)
            .map(|p| p.overall)
            .unwrap_or(0);
        std::cmp::Reverse(reg)
    });

    // Write back starters (0..11) and bench (11..32)
    for i in 0..CLUB_SQUAD_SIZE {
        let entry = if i < starters.len() {
            Some(starters[i])
        } else {
            bench.get(i - 11).copied()
        };
        let a = slot_base + i * 2;
        if let Some((pid, raw_num)) = entry {
            let b = pid.to_le_bytes();
            data[a] = b[0];
            data[a + 1] = b[1];
            data[num_base + i] = raw_num;
        } else {
            data[a] = 0;
            data[a + 1] = 0;
            data[num_base + i] = 0xFF;
        }
    }

    // Ensure captain is valid (prefer requested captain if in XI, else highest-mentality outfield starter)
    if let Some(cap_id) = preferred_captain {
        if set_club_captain(data, club_idx, cap_id) {
            return true;
        }
    }
    let current_cap = usize::from(get_job(data, form_sq, JOB_CAPTAIN));
    if current_cap >= 11 {
        set_job(data, form_sq, JOB_CAPTAIN, 1);
    }
    true
}
