//! PES 6 formations, pitch coordinates, tactics/strategies, jobs (captain/set-pieces),
//! and Starting XI + bench optimization.

use crate::club::CLUB_TOTAL;
use crate::player::{Pes6Position, compute_overall, has_position};
use crate::squad::{
    CLUB_SQUAD_SIZE, club_form_squad, club_num_base, club_slot_base, normalize_club_slots,
};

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

pub fn get_xy(data: &[u8], squad: usize, abc: usize, i: usize) -> (u8, u8) {
    if i == 0 || i > 10 {
        return (4, 52);
    }
    let base = FORM_START_ADDR + 118 + FORM_SQUAD_SIZE * squad + abc * FORM_ABC_SIZE + 2 * (i - 1);
    (data[base], data[base + 1])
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

/// Canonical PES 6 formation presets using authentic Konami pitch coordinates:
/// `x` in `11..=43` (rendered as `(x - 2) * 7`), `y` in `16..=88` (rendered as `(y - 6) * 2`, center = 52).
pub fn preset_for_formation(name: &str) -> Option<[FormationSlot; 10]> {
    let norm = name.trim().replace(' ', "");
    let s = |pos_code: u8, x: u8, y: u8| FormationSlot { pos_code, x, y };
    match norm.as_str() {
        "4-3-3" | "4-1-2-3" => Some([
            s(1, 11, 41),  // LCB
            s(7, 11, 63),  // RCB
            s(8, 15, 16),  // LB
            s(9, 15, 88),  // RB
            s(12, 20, 52), // CDM
            s(17, 26, 38), // LCM
            s(21, 26, 66), // RCM
            s(29, 37, 22), // LWF
            s(30, 37, 82), // RWF
            s(38, 41, 52), // CF
        ]),
        "4-2-3-1" => Some([
            s(1, 11, 41),  // LCB
            s(7, 11, 63),  // RCB
            s(8, 15, 16),  // LB
            s(9, 15, 88),  // RB
            s(11, 21, 41), // LDM
            s(13, 21, 63), // RDM
            s(22, 31, 20), // LM
            s(26, 32, 52), // AM
            s(23, 31, 84), // RM
            s(38, 41, 52), // CF
        ]),
        "4-4-2" | "4-2-2-2" => Some([
            s(1, 11, 41),  // LCB
            s(7, 11, 63),  // RCB
            s(8, 15, 16),  // LB
            s(9, 15, 88),  // RB
            s(17, 23, 42), // LCM
            s(21, 23, 62), // RCM
            s(22, 29, 22), // LM
            s(23, 29, 82), // RM
            s(37, 40, 41), // LCF
            s(39, 40, 63), // RCF
        ]),
        "4-1-4-1" => Some([
            s(1, 11, 41),  // LCB
            s(7, 11, 63),  // RCB
            s(8, 15, 16),  // LB
            s(9, 15, 88),  // RB
            s(12, 20, 52), // DM
            s(17, 27, 41), // LCM
            s(21, 27, 63), // RCM
            s(22, 30, 20), // LM
            s(23, 30, 84), // RM
            s(38, 41, 52), // CF
        ]),
        "3-5-2" | "3-1-4-2" => Some([
            s(1, 12, 32),  // LCB
            s(2, 11, 52),  // CB
            s(7, 12, 72),  // RCB
            s(15, 24, 16), // LWB
            s(16, 24, 88), // RWB
            s(12, 21, 52), // DM
            s(17, 28, 38), // LCM
            s(21, 28, 66), // RCM
            s(37, 40, 41), // LCF
            s(39, 40, 63), // RCF
        ]),
        "3-4-3" => Some([
            s(1, 12, 32),  // LCB
            s(2, 11, 52),  // CB
            s(7, 12, 72),  // RCB
            s(15, 24, 16), // LWB
            s(16, 24, 88), // RWB
            s(17, 24, 41), // LCM
            s(21, 24, 63), // RCM
            s(29, 36, 22), // LWF
            s(30, 36, 82), // RWF
            s(38, 41, 52), // CF
        ]),
        "5-3-2" => Some([
            s(1, 11, 33),  // LCB
            s(2, 10, 52),  // CB
            s(7, 11, 71),  // RCB
            s(8, 17, 16),  // LB
            s(9, 17, 88),  // RB
            s(12, 23, 52), // DM
            s(17, 28, 36), // LCM
            s(21, 28, 68), // RCM
            s(37, 40, 41), // LCF
            s(39, 40, 63), // RCF
        ]),
        "5-4-1" => Some([
            s(1, 11, 33),  // LCB
            s(2, 10, 52),  // CB
            s(7, 11, 71),  // RCB
            s(8, 17, 16),  // LB
            s(9, 17, 88),  // RB
            s(17, 25, 41), // LCM
            s(21, 25, 63), // RCM
            s(22, 29, 20), // LM
            s(23, 29, 84), // RM
            s(38, 40, 52), // CF
        ]),
        "4-3-1-2" | "4-4-2-diamond" => Some([
            s(1, 11, 41),  // LCB
            s(7, 11, 63),  // RCB
            s(8, 15, 16),  // LB
            s(9, 15, 88),  // RB
            s(12, 20, 52), // DM
            s(17, 26, 35), // LCM
            s(21, 26, 69), // RCM
            s(26, 33, 52), // AM
            s(37, 40, 41), // LCF
            s(39, 40, 63), // RCF
        ]),
        _ => generic_formation(&norm),
    }
}

/// Build a PES 6 formation from any `D-M-...-F` line string (e.g. `4-4-1-1`, `3-4-2-1`,
/// `4-1-3-2`, `5-2-1-2`, `3-3-3-1`) so formations without a hand-tuned preset are still
/// applied instead of silently leaving the club's previous (often wrong) formation.
fn generic_formation(norm: &str) -> Option<[FormationSlot; 10]> {
    let lines: Vec<usize> = norm
        .split('-')
        .map(|p| p.parse::<usize>().ok())
        .collect::<Option<Vec<_>>>()?;
    if !(3..=5).contains(&lines.len())
        || lines.iter().sum::<usize>() != 10
        || lines.iter().any(|&n| n == 0 || n > 5)
    {
        return None;
    }
    let defenders = lines[0];
    let forwards = *lines.last()?;
    let mids = &lines[1..lines.len() - 1];
    if !(3..=5).contains(&defenders) || forwards > 3 {
        return None;
    }
    let s = |pos_code: u8, x: u8, y: u8| FormationSlot { pos_code, x, y };
    let mut out: Vec<FormationSlot> = Vec::with_capacity(10);

    // Back line
    match defenders {
        3 => out.extend([s(1, 12, 32), s(2, 11, 52), s(7, 12, 72)]),
        4 => out.extend([s(1, 11, 41), s(7, 11, 63), s(8, 15, 16), s(9, 15, 88)]),
        _ => out.extend([
            s(1, 12, 33),
            s(2, 11, 52),
            s(7, 12, 71),
            s(15, 17, 16),
            s(16, 17, 88),
        ]),
    }

    // Midfield bands (deepest first): x depth and role by band.
    let xs: &[u8] = match mids.len() {
        1 => &[26],
        2 => &[21, 31],
        _ => &[20, 26, 32],
    };
    for (band, &k) in mids.iter().enumerate() {
        let x = xs[band];
        let deepest = band == 0 && mids.len() > 1;
        let advanced = band + 1 == mids.len() && mids.len() > 1;
        // (left, inner-left, centre, inner-right, right) codes for this band
        let (l, il, c, ir, r) = if advanced {
            (22u8, 24u8, 26u8, 28u8, 23u8)
        } else if deepest && k <= 3 {
            (10, 11, 12, 13, 14)
        } else {
            (22, 17, 19, 21, 23)
        };
        // Three-at-the-back with a 4/5-man middle line: the flank players are wing-backs.
        let (wl, wr) = if defenders == 3 && band == 0 && k >= 4 {
            (15, 16)
        } else {
            (l, r)
        };
        let ys: &[u8] = match k {
            1 => &[52],
            2 => &[41, 63],
            3 => &[36, 52, 68],
            4 => &[20, 42, 62, 84],
            _ => &[18, 35, 52, 69, 86],
        };
        let codes: Vec<u8> = match k {
            1 => vec![c],
            2 => vec![il, ir],
            3 => vec![il, c, ir],
            4 => vec![wl, il, ir, wr],
            _ => vec![wl, il, c, ir, wr],
        };
        for (code, &y) in codes.into_iter().zip(ys) {
            // Wide players sit a little higher up the pitch.
            let xx = if y <= 22 || y >= 82 { x + 2 } else { x };
            out.push(s(code, xx, y));
        }
    }

    // Front line
    match forwards {
        1 => out.push(s(38, 41, 52)),
        2 => out.extend([s(37, 40, 41), s(39, 40, 63)]),
        _ => out.extend([s(29, 37, 22), s(38, 41, 52), s(30, 37, 82)]),
    }

    <[FormationSlot; 10]>::try_from(out).ok()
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
/// by overall rating. Uses registered position priority, left/right side compatibility,
/// real-starter hints (from FotMob's last lineup), and 2-opt swap refinement so every
/// player lands in their true best slot.
pub fn optimize_club_lineup(
    data: &mut [u8],
    club_idx: usize,
    preferred_captain: Option<u16>,
) -> bool {
    optimize_club_lineup_with_starters(data, club_idx, preferred_captain, &[])
}

pub fn optimize_club_lineup_with_starters(
    data: &mut [u8],
    club_idx: usize,
    preferred_captain: Option<u16>,
    preferred_starters: &[u16],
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

    // Read the 11 formation positions and Y coordinates (for left/right flank fit)
    let mut target_positions = [Pes6Position::Cm; 11];
    let mut target_y = [52u8; 11];
    target_positions[0] = Pes6Position::Gk;
    for i in 1..11 {
        target_positions[i] = form_pos_to_pes6(get_pos(data, form_sq, 0, i));
        let y_addr = FORM_START_ADDR + 119 + FORM_SQUAD_SIZE * form_sq + 2 * (i - 1);
        target_y[i] = data[y_addr];
    }

    let starter_set: std::collections::HashSet<u16> = preferred_starters.iter().copied().collect();

    // Precompute fit score matrix: fit[slot][member_idx]
    let n = members.len();
    let mut fit = vec![vec![0i32; n]; 11];
    for (slot, (&pos, &y)) in target_positions.iter().zip(target_y.iter()).enumerate() {
        for (mi, &(pid, _)) in members.iter().enumerate() {
            let is_gk = has_position(data, pid, Pes6Position::Gk);
            let reg = crate::player::Pes6Position::from_reg_code(crate::player::get_stat(
                data,
                pid,
                crate::player::fields::REG_POS,
            ) as u8)
            .unwrap_or(Pes6Position::Cm);
            let natural = has_position(data, pid, pos);
            let ov = i32::from(compute_overall(data, pid, pos));
            let left_footed = crate::player::get_stat(data, pid, crate::player::fields::FOOT) == 1;
            // Players who actually started the club's recent matches must make the XI:
            // the bonus outweighs any position/overall difference against bench players,
            // while position fit still decides *where* each real starter plays (and a
            // GK is still never placed outfield, nor an outfielder in goal).
            let real_starter_bonus = if starter_set.contains(&pid) { 1000 } else { 0 };

            let pos_bonus = if pos == Pes6Position::Gk {
                if reg == Pes6Position::Gk {
                    1500
                } else if is_gk {
                    1200
                } else {
                    -1000
                }
            } else if is_gk {
                -2000 // never put a GK outfield
            } else if reg == pos {
                320
            } else if natural {
                200
            } else {
                // Penalize cross-line mismatches (e.g., CF playing CB)
                0
            };

            // Side bonus for wide slots (y <= 30 = left flank, y >= 74 = right flank)
            let side_bonus = if y <= 30 {
                if left_footed { 14 } else { 0 }
            } else if y >= 74 {
                if !left_footed { 14 } else { 0 }
            } else {
                0
            };

            fit[slot][mi] = ov + pos_bonus + side_bonus + real_starter_bonus;
        }
    }

    // Initial greedy assignment (most scarce positions first: GK, then slots with fewest natural players)
    let mut slot_order: Vec<usize> = (0..11).collect();
    slot_order.sort_by_key(|&s| {
        if s == 0 {
            0usize
        } else {
            let pos = target_positions[s];
            1 + members
                .iter()
                .filter(|&&(pid, _)| has_position(data, pid, pos))
                .count()
        }
    });

    let mut assigned = [usize::MAX; 11];
    let mut used = vec![false; n];
    for s in slot_order {
        if let Some((best_mi, _)) = (0..n)
            .filter(|&mi| !used[mi])
            .map(|mi| (mi, fit[s][mi]))
            .max_by_key(|&(_, sc)| sc)
        {
            assigned[s] = best_mi;
            used[best_mi] = true;
        }
    }

    // 2-opt swap refinement (both within XI and swapping an XI player with a bench player)
    for _ in 0..8 {
        let mut improved = false;
        // Swap pairs within Starting XI
        for s1 in 1..11 {
            for s2 in (s1 + 1)..11 {
                let m1 = assigned[s1];
                let m2 = assigned[s2];
                if fit[s1][m2] + fit[s2][m1] > fit[s1][m1] + fit[s2][m2] {
                    assigned[s1] = m2;
                    assigned[s2] = m1;
                    improved = true;
                }
            }
        }
        // Swap any starter with a better-fitting bench player
        for s in 1..11 {
            let cur = assigned[s];
            for mi in 0..n {
                if !used[mi] && fit[s][mi] > fit[s][cur] {
                    used[cur] = false;
                    used[mi] = true;
                    assigned[s] = mi;
                    improved = true;
                    break;
                }
            }
        }
        if !improved {
            break;
        }
    }

    let starters: Vec<(u16, u8)> = assigned.iter().map(|&mi| members[mi]).collect();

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

    // Ensure captain is valid (prefer requested captain if in XI, else slot 1)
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

#[cfg(test)]
mod formation_preset_tests {
    use super::*;

    fn check(name: &str) -> [FormationSlot; 10] {
        let slots = preset_for_formation(name).unwrap_or_else(|| panic!("{name} sin preset"));
        for sl in &slots {
            assert!(
                (11..=43).contains(&sl.x),
                "{name}: x fuera de rango {}",
                sl.x
            );
            assert!(
                (16..=88).contains(&sl.y),
                "{name}: y fuera de rango {}",
                sl.y
            );
            assert!(
                sl.pos_code <= 40 && sl.pos_code != 0,
                "{name}: código {}",
                sl.pos_code
            );
        }
        slots
    }

    #[test]
    fn fotmob_formations_without_hand_preset_are_still_applied() {
        for name in [
            "4-4-1-1",
            "4-5-1",
            "4-3-2-1",
            "4-1-3-2",
            "3-4-1-2",
            "3-5-1-1",
            "3-3-3-1",
            "5-2-3",
            "5-2-1-2",
            "3-4-2-1",
            "4-1-2-1-2",
            "3-1-4-1-1",
        ] {
            check(name);
        }
        assert!(preset_for_formation("4-4-3").is_none());
        assert!(preset_for_formation("abc").is_none());
    }

    #[test]
    fn three_four_two_one_uses_wing_backs_and_two_attacking_mids() {
        let slots = check("3-4-2-1");
        let lines: Vec<Pes6Position> = slots.iter().map(|s| form_pos_to_pes6(s.pos_code)).collect();
        assert_eq!(lines.iter().filter(|p| **p == Pes6Position::Cb).count(), 3);
        assert_eq!(lines.iter().filter(|p| **p == Pes6Position::Wb).count(), 2);
        assert_eq!(lines.iter().filter(|p| **p == Pes6Position::Am).count(), 2);
        assert_eq!(lines.iter().filter(|p| **p == Pes6Position::Cf).count(), 1);
    }
}
