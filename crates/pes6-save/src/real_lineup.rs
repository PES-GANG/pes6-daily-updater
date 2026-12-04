//! Build a PES 6 formation from a real match lineup (each starter's pitch location)
//! and write it to a club: formation A/B/C, neutral attack/defence arrows, the
//! Starting XI in their exact places, bench and captain.
//!
//! Formation block layout (Compulsion's `Formations.java`, 364 bytes per team at
//! `677202`, club index = club + 64; three alternatives A/B/C of 82 bytes):
//! - `+6 + i`            slot table (list position → squad entry)
//! - `+111 + job`        set-piece takers / captain (list position)
//! - `+106`              "overlapping CB" strategy target (list position)
//! - `+118 + abc*82 + 2(i-1)`  x (depth 9..43) / y (side 17..87, 52 = centre, high = right)
//! - `+138 + abc*82 + i` role code (0 GK, 1/3/7 CB L/C/R, 8 LB, 9 RB, 10/12/14 DM L/C/R,
//!   15/16 LWB/RWB, 17/19/21 CM L/C/R (18/20 wide), 22/23 LM/RM, 24/26/28 AM L/C/R,
//!   29/30 LW/RW, 36/38/40 CF L/C/R)
//! - `+149 + abc*82 + i` attack arrows (bit flags), `+160 + abc*82 + i` defence (2 = neutral)
//!
//! The role codes and depths follow the game's own 21 formations (as stored in the
//! PES Editor `FormPanel.formData` table).

use crate::club::CLUB_TOTAL;
use crate::formation::{
    FORM_ABC_SIZE, FORM_SQUAD_SIZE, FORM_START_ADDR, JOB_CAPTAIN, form_pos_to_pes6, set_job,
    set_pos, set_xy,
};
use crate::player::{Pes6Position, compute_overall, fields, get_stat, has_position};
use crate::squad::{CLUB_SQUAD_SIZE, club_form_squad, club_num_base, club_slot_base, normalize_club_slots};

/// One starter's location in a real lineup.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PitchSpot {
    /// 0 = own goal line … 1 = opponent's goal line.
    pub depth: f32,
    /// 0 = left touchline … 1 = right touchline (from the team's point of view).
    pub side: f32,
    /// Source's usual line for the player: 0 GK, 1 DEF, 2 MID, 3 FWD.
    pub usual_line: Option<u8>,
}

/// A PES 6 formation place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub pos_code: u8,
    pub x: u8,
    pub y: u8,
}

/// The formation built from a lineup: `places[k]` is list position `k` (0 = GK) and
/// `order[k]` the index of the lineup player who plays there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealFormation {
    pub places: [Place; 11],
    pub order: [usize; 11],
}

impl RealFormation {
    /// `"4-2-3-1"`-style label from the built rows.
    pub fn label(&self) -> String {
        let mut rows: Vec<(u8, usize)> = Vec::new();
        for p in &self.places[1..] {
            match rows.iter_mut().find(|(x, _)| x.abs_diff(p.x) <= 3) {
                Some((_, n)) => *n += 1,
                None => rows.push((p.x, 1)),
            }
        }
        rows.sort_by_key(|(x, _)| *x);
        rows.iter().map(|(_, n)| n.to_string()).collect::<Vec<_>>().join("-")
    }
}

fn side_y(side: f32) -> u8 {
    (52.0 + (side.clamp(0.0, 1.0) - 0.5) * 88.0).round().clamp(17.0, 87.0) as u8
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Band {
    Defence,
    Dm,
    Cm,
    Am,
    Front,
}

/// Build the PES 6 formation for 11 starters (any order; the goalkeeper is the
/// deepest player or the one whose usual line is 0).
pub fn build_real_formation(spots: &[PitchSpot]) -> Option<RealFormation> {
    build_real_formation_labeled(spots, None)
}

/// Like [`build_real_formation`], but when the source publishes the formation ("4-2-3-1")
/// the outfield players are split into rows with exactly those sizes (by depth). Pitch
/// drawings put players of one line at slightly different heights (Transfermarkt: the
/// "10" a bit deeper than the wingers), which otherwise created extra rows (4-2-1-2-1).
pub fn build_real_formation_labeled(
    spots: &[PitchSpot],
    label: Option<&str>,
) -> Option<RealFormation> {
    if spots.len() != 11 {
        return None;
    }
    let gk = spots
        .iter()
        .enumerate()
        .find(|(_, s)| s.usual_line == Some(0))
        .map(|(i, _)| i)
        .unwrap_or_else(|| {
            spots
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.depth.total_cmp(&b.1.depth))
                .map(|(i, _)| i)
                .unwrap_or(0)
        });

    // Rows of outfield players by depth: the published formation's line sizes when there
    // is one, otherwise a new row when the depth gap is > 0.05.
    let mut outfield: Vec<usize> = (0..11).filter(|&i| i != gk).collect();
    outfield.sort_by(|&a, &b| spots[a].depth.total_cmp(&spots[b].depth));
    let label_sizes: Option<Vec<usize>> = label.and_then(|l| {
        let digits: String = l.trim().chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
        let sizes: Vec<usize> = digits
            .split('-')
            .map(|p| p.parse::<usize>().ok())
            .collect::<Option<Vec<_>>>()?;
        ((2..=5).contains(&sizes.len())
            && sizes.iter().all(|&n| (1..=6).contains(&n))
            && sizes.iter().sum::<usize>() == 10)
            .then_some(sizes)
    });
    let mut rows: Vec<Vec<usize>> = Vec::new();
    if let Some(sizes) = label_sizes {
        let mut it = outfield.into_iter();
        for n in sizes {
            rows.push(it.by_ref().take(n).collect());
        }
    } else {
        let mut last_depth = f32::NEG_INFINITY;
        for i in outfield {
            if spots[i].depth - last_depth > 0.05 || rows.is_empty() {
                rows.push(Vec::new());
            }
            last_depth = spots[i].depth;
            rows.last_mut()?.push(i);
        }
    }
    if rows.len() < 2 {
        return None;
    }
    let n_rows = rows.len();
    let back_three = rows[0].len() == 3;

    let band_of = |r: usize, len: usize| -> Band {
        if r == 0 {
            Band::Defence
        } else if r + 1 == n_rows {
            Band::Front
        } else if len >= 4 {
            Band::Cm
        } else if n_rows == 3 {
            Band::Cm
        } else if r == 1 {
            Band::Dm
        } else if r + 2 == n_rows {
            Band::Am
        } else {
            Band::Cm
        }
    };

    let mut built: Vec<(usize, Place)> = Vec::with_capacity(11);
    built.push((gk, Place { pos_code: 0, x: 4, y: 52 }));

    for (r, row) in rows.iter().enumerate() {
        let mut row = row.clone();
        row.sort_by(|&a, &b| spots[a].side.total_cmp(&spots[b].side)); // left → right
        let band = band_of(r, row.len());
        let back_line_of_three = band == Band::Defence && row.len() <= 3;
        let wide = |i: usize| !back_line_of_three && (spots[i].side - 0.5).abs() >= 0.28;
        let centrals: Vec<usize> = row.iter().copied().filter(|&i| !wide(i)).collect();
        for &i in &row {
            let y = side_y(spots[i].side);
            let left = spots[i].side < 0.5;
            let place = if wide(i) {
                match band {
                    Band::Defence => Place { pos_code: if left { 8 } else { 9 }, x: if row.len() >= 5 { 12 } else { 11 }, y },
                    Band::Dm | Band::Cm if back_three => Place { pos_code: if left { 15 } else { 16 }, x: if band == Band::Dm { 20 } else { 24 }, y },
                    Band::Dm => Place { pos_code: if left { 22 } else { 23 }, x: 22, y },
                    Band::Cm => Place { pos_code: if left { 22 } else { 23 }, x: 26, y },
                    Band::Am => {
                        if spots[i].usual_line == Some(3) {
                            Place { pos_code: if left { 29 } else { 30 }, x: 36, y }
                        } else {
                            Place { pos_code: if left { 22 } else { 23 }, x: 32, y }
                        }
                    }
                    Band::Front => Place { pos_code: if left { 29 } else { 30 }, x: 41, y },
                }
            } else {
                let k = centrals.iter().position(|&c| c == i).unwrap_or(0);
                let n = centrals.len().max(1);
                // index → L / C / R among the central players of the row
                let lcr = |l: u8, c: u8, r: u8| -> u8 {
                    if n == 1 {
                        c
                    } else if n == 2 {
                        if k == 0 { l } else { r }
                    } else if k == 0 {
                        l
                    } else if k + 1 == n {
                        r
                    } else {
                        c
                    }
                };
                match band {
                    Band::Defence => Place { pos_code: lcr(1, 3, 7), x: 9, y },
                    Band::Dm => Place { pos_code: lcr(10, 12, 14), x: 18, y },
                    Band::Cm => {
                        let code = if n >= 4 {
                            [18, 17, 21, 20][k.min(3)]
                        } else {
                            lcr(17, 19, 21)
                        };
                        Place { pos_code: code, x: 26, y }
                    }
                    Band::Am => Place { pos_code: lcr(24, 26, 28), x: 34, y },
                    Band::Front => Place { pos_code: lcr(36, 38, 40), x: 43, y },
                }
            };
            built.push((i, place));
        }
    }
    if built.len() != 11 {
        return None;
    }
    // List order: GK, then back to front, right to left inside a row (like the game's presets).
    let gk_entry = built.remove(0);
    built.sort_by(|a, b| a.1.x.cmp(&b.1.x).then(b.1.y.cmp(&a.1.y)));
    built.insert(0, gk_entry);

    let mut places = [Place { pos_code: 0, x: 4, y: 52 }; 11];
    let mut order = [0usize; 11];
    for (k, (i, p)) in built.into_iter().enumerate() {
        places[k] = p;
        order[k] = i;
    }
    Some(RealFormation { places, order })
}

/// Write the formation to alternatives A, B and C with neutral arrows, and point the
/// "overlapping CB" strategy at a centre back.
pub fn write_formation_abc(data: &mut [u8], club_idx: usize, places: &[Place; 11]) -> bool {
    if club_idx >= CLUB_TOTAL {
        return false;
    }
    let sq = club_form_squad(club_idx);
    let base = FORM_START_ADDR + FORM_SQUAD_SIZE * sq;
    for abc in 0..3 {
        for (i, p) in places.iter().enumerate() {
            set_pos(data, sq, abc, i, p.pos_code);
            if i > 0 {
                set_xy(data, sq, abc, i, p.x, p.y);
            }
            data[base + 149 + abc * FORM_ABC_SIZE + i] = 0; // no attack arrows
            data[base + 160 + abc * FORM_ABC_SIZE + i] = 2; // neutral defence
        }
    }
    if let Some(cb) = places
        .iter()
        .position(|p| matches!(p.pos_code, 1..=7))
    {
        data[base + 106] = cb as u8;
    }
    true
}

/// Which side a player prefers: Some(true) = left, Some(false) = right, None = both.
fn player_left(data: &[u8], pid: u16) -> Option<bool> {
    let left_foot = get_stat(data, pid, fields::FOOT) == 1;
    match get_stat(data, pid, fields::FAV_SIDE) {
        0 => Some(left_foot),
        1 => Some(!left_foot),
        _ => None,
    }
}

/// How well `pid` fits a place (registered/natural position, overall, side).
pub fn place_fit(data: &[u8], pid: u16, place: &Place) -> i32 {
    let pos = form_pos_to_pes6(place.pos_code);
    let is_gk = has_position(data, pid, Pes6Position::Gk);
    let reg = Pes6Position::from_reg_code(get_stat(data, pid, fields::REG_POS) as u8);
    let ov = i32::from(compute_overall(data, pid, pos));
    let pos_bonus = if pos == Pes6Position::Gk {
        if is_gk { 1500 } else { -1000 }
    } else if is_gk {
        -2000
    } else if reg == Some(pos) {
        320
    } else if has_position(data, pid, pos) {
        200
    } else {
        0
    };
    let wide_left = place.y <= 40;
    let wide_right = place.y >= 64;
    let side_bonus = match (player_left(data, pid), wide_left, wide_right) {
        (Some(true), true, _) | (Some(false), _, true) => 60,
        (Some(true), _, true) | (Some(false), true, _) => -60,
        _ => 0,
    };
    ov + pos_bonus + side_bonus
}

/// Put the real starters in their places (`starters[k]` for list position `k`; `None`
/// = not in the squad → best remaining fit), sort the bench and set the captain.
pub fn write_real_lineup(
    data: &mut [u8],
    club_idx: usize,
    places: &[Place; 11],
    starters: &[Option<u16>; 11],
    captain: Option<u16>,
) -> bool {
    if club_idx >= CLUB_TOTAL {
        return false;
    }
    normalize_club_slots(data, club_idx);
    let slot_base = club_slot_base(club_idx);
    let num_base = club_num_base(club_idx);
    let sq = club_form_squad(club_idx);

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
    let mut used = vec![false; members.len()];
    let mut xi: [Option<usize>; 11] = [None; 11];
    for (k, s) in starters.iter().enumerate() {
        if let Some(pid) = s {
            if let Some(mi) = members.iter().position(|(p, _)| p == pid) {
                if !used[mi] {
                    used[mi] = true;
                    xi[k] = Some(mi);
                }
            }
        }
    }
    // Missing starters: best remaining fit (goalkeeper place first).
    for k in 0..11 {
        if xi[k].is_some() {
            continue;
        }
        let best = (0..members.len())
            .filter(|&mi| !used[mi])
            .max_by_key(|&mi| place_fit(data, members[mi].0, &places[k]));
        if let Some(mi) = best {
            used[mi] = true;
            xi[k] = Some(mi);
        }
    }
    let mut bench: Vec<(u16, u8)> = members
        .iter()
        .enumerate()
        .filter(|(i, _)| !used[*i])
        .map(|(_, m)| *m)
        .collect();
    bench.sort_by_key(|&(pid, _)| {
        std::cmp::Reverse(crate::player::Pes6Player::read(data, pid).map(|p| p.overall).unwrap_or(0))
    });
    for i in 0..CLUB_SQUAD_SIZE {
        let entry = if i < 11 {
            xi[i].map(|mi| members[mi])
        } else {
            bench.get(i - 11).copied()
        };
        let a = slot_base + i * 2;
        match entry {
            Some((pid, num)) => {
                let b = pid.to_le_bytes();
                data[a] = b[0];
                data[a + 1] = b[1];
                data[num_base + i] = num;
            }
            None => {
                data[a] = 0;
                data[a + 1] = 0;
                data[num_base + i] = 0xFF;
            }
        }
    }
    let cap_slot = captain
        .and_then(|c| (0..11).find(|&k| xi[k].map(|mi| members[mi].0) == Some(c)))
        .unwrap_or(1);
    set_job(data, sq, JOB_CAPTAIN, cap_slot as u8);
    // Set-piece takers must also point at the XI.
    for job in 0..JOB_CAPTAIN {
        let cur = usize::from(crate::formation::get_job(data, sq, job));
        if cur >= 11 {
            set_job(data, sq, job, 1);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Palestino at Audax Italiano, 29-nov-2026 (FotMob `horizontalLayout` x/y, usual line).
    fn palestino_4231() -> Vec<PitchSpot> {
        let p = |d: f32, s: f32, u: u8| PitchSpot { depth: d, side: s, usual_line: Some(u) };
        vec![
            p(0.10, 0.50, 0),  // 0 Pérez GK
            p(0.292, 0.875, 1), // 1 Garguez RB
            p(0.292, 0.625, 1), // 2 Espinoza RCB
            p(0.292, 0.375, 1), // 3 Roco LCB
            p(0.292, 0.125, 1), // 4 Zúñiga LB
            p(0.485, 0.70, 2),  // 5 Montes RDM
            p(0.485, 0.30, 2),  // 6 Meza LDM
            p(0.678, 0.837, 3), // 7 Alegría RW
            p(0.678, 0.50, 2),  // 8 Abrigo CAM
            p(0.678, 0.163, 3), // 9 Munder LW
            p(0.87, 0.50, 3),   // 10 Tapia CF
        ]
    }

    fn role_of(f: &RealFormation, player: usize) -> u8 {
        let k = f.order.iter().position(|&i| i == player).unwrap();
        f.places[k].pos_code
    }

    #[test]
    fn palestino_4231_keeps_every_player_on_his_side() {
        let f = build_real_formation(&palestino_4231()).unwrap();
        assert_eq!(f.label(), "4-2-3-1");
        assert_eq!(role_of(&f, 0), 0); // GK
        assert_eq!(role_of(&f, 1), 9); // RB
        assert_eq!(role_of(&f, 2), 7); // RCB
        assert_eq!(role_of(&f, 3), 1); // LCB
        assert_eq!(role_of(&f, 4), 8); // LB
        assert_eq!(role_of(&f, 5), 14); // right DM
        assert_eq!(role_of(&f, 6), 10); // left DM
        assert_eq!(role_of(&f, 7), 30); // RW
        assert_eq!(role_of(&f, 8), 26); // CAM
        assert_eq!(role_of(&f, 9), 29); // LW
        assert_eq!(role_of(&f, 10), 38); // CF
        // right side has high y, left side low y
        let k_rb = f.order.iter().position(|&i| i == 1).unwrap();
        let k_lb = f.order.iter().position(|&i| i == 4).unwrap();
        assert!(f.places[k_rb].y > 80 && f.places[k_lb].y < 24);
        for p in &f.places[1..] {
            assert!((9..=43).contains(&p.x) && (17..=87).contains(&p.y));
        }
    }

    #[test]
    fn palestino_3421_uses_wing_backs_and_two_attacking_mids() {
        // Palestino vs Colo-Colo, 25-oct-2026 (FotMob 3-4-2-1)
        let p = |d: f32, s: f32, u: u8| PitchSpot { depth: d, side: s, usual_line: Some(u) };
        let spots = vec![
            p(0.10, 0.50, 0),
            p(0.29, 0.79, 1), p(0.29, 0.50, 1), p(0.29, 0.21, 1),
            p(0.48, 0.88, 1), p(0.48, 0.63, 2), p(0.48, 0.38, 2), p(0.48, 0.13, 2),
            p(0.68, 0.70, 2), p(0.68, 0.30, 2),
            p(0.87, 0.50, 3),
        ];
        let f = build_real_formation(&spots).unwrap();
        assert_eq!(f.label(), "3-4-2-1");
        assert_eq!(role_of(&f, 1), 7);
        assert_eq!(role_of(&f, 2), 3);
        assert_eq!(role_of(&f, 3), 1);
        assert_eq!(role_of(&f, 4), 16); // RWB
        assert_eq!(role_of(&f, 7), 15); // LWB
        assert_eq!(role_of(&f, 5), 21);
        assert_eq!(role_of(&f, 6), 17);
        assert_eq!(role_of(&f, 8), 28); // right AM
        assert_eq!(role_of(&f, 9), 24); // left AM
        assert_eq!(role_of(&f, 10), 38);
    }

    #[test]
    fn transfermarkt_pitch_with_label_keeps_the_line_of_three() {
        // Peñarol, Transfermarkt report 5144322 (4-2-3-1): the "10" (Jaime, 0.77) is drawn
        // a bit deeper than the wingers (0.82): without the label it became 4-2-1-2-1.
        let p = |d: f32, s: f32, u: Option<u8>| PitchSpot { depth: d, side: s, usual_line: u };
        let spots = vec![
            p(0.20, 0.50, Some(0)),
            p(0.37, 0.38, Some(1)), p(0.37, 0.62, Some(1)), p(0.39, 0.17, Some(1)), p(0.39, 0.83, Some(1)),
            p(0.57, 0.38, Some(2)), p(0.57, 0.62, Some(2)),
            p(0.82, 0.75, Some(2)), p(0.82, 0.25, Some(2)), p(0.77, 0.50, Some(3)),
            p(0.97, 0.50, Some(3)),
        ];
        assert_eq!(build_real_formation(&spots).unwrap().label(), "4-2-1-2-1");
        let f = build_real_formation_labeled(&spots, Some("4-2-3-1")).unwrap();
        assert_eq!(f.label(), "4-2-3-1");
        assert_eq!(role_of(&f, 3), 8); // LB
        assert_eq!(role_of(&f, 4), 9); // RB
        assert_eq!(role_of(&f, 9), 26); // the 10 in the middle
    }

    #[test]
    fn flat_442_and_433() {
        let p = |d: f32, s: f32, u: u8| PitchSpot { depth: d, side: s, usual_line: Some(u) };
        let f = build_real_formation(&[
            p(0.1, 0.5, 0),
            p(0.29, 0.875, 1), p(0.29, 0.625, 1), p(0.29, 0.375, 1), p(0.29, 0.125, 1),
            p(0.58, 0.875, 2), p(0.58, 0.625, 2), p(0.58, 0.375, 2), p(0.58, 0.125, 2),
            p(0.87, 0.7, 3), p(0.87, 0.3, 3),
        ])
        .unwrap();
        assert_eq!(f.label(), "4-4-2");
        let codes: Vec<u8> = f.places.iter().map(|p| p.pos_code).collect();
        for c in [9, 8, 23, 22, 40, 36] {
            assert!(codes.contains(&c), "{codes:?} missing {c}");
        }
        let f = build_real_formation(&[
            p(0.1, 0.5, 0),
            p(0.29, 0.875, 1), p(0.29, 0.625, 1), p(0.29, 0.375, 1), p(0.29, 0.125, 1),
            p(0.58, 0.75, 2), p(0.58, 0.5, 2), p(0.58, 0.25, 2),
            p(0.87, 0.84, 3), p(0.87, 0.5, 3), p(0.87, 0.16, 3),
        ])
        .unwrap();
        assert_eq!(f.label(), "4-3-3");
        let codes: Vec<u8> = f.places.iter().map(|p| p.pos_code).collect();
        for c in [17, 19, 21, 29, 30, 38] {
            assert!(codes.contains(&c), "{codes:?} missing {c}");
        }
    }
}
