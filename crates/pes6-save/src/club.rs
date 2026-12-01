//! PES 6 club table (140 clubs at offset 751,472, 88 bytes each).

use serde::{Deserialize, Serialize};

pub const CLUB_TOTAL: usize = 140;
pub const CLUB_START_ADDR: usize = 751_472;
pub const CLUB_RECORD_SIZE: usize = 88;
pub const CLUB_MAX_NAME_LEN: usize = 48;
pub const CLUB_MAX_TLA_LEN: usize = 3;
pub const CLUB_FIRST_FLAG: u16 = 292;

const EMBLEM_START_ADDR: usize = 911_308;
const EMBLEM_128_SIZE: usize = 5_184;
const EMBLEM_16_SIZE: usize = 2_176;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pes6Club {
    pub index: usize,
    pub name: String,
    pub tla: String,
    #[serde(default)]
    pub color1: [u8; 3],
    #[serde(default)]
    pub color2: [u8; 3],
}

fn decode_club_str(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let slice = &bytes[..end];
    match std::str::from_utf8(slice) {
        Ok(s) => s.trim().to_owned(),
        Err(_) => slice.iter().map(|&b| b as char).collect::<String>().trim().to_owned(),
    }
}

pub fn read_club(data: &[u8], index: usize) -> Option<Pes6Club> {
    if index >= CLUB_TOTAL {
        return None;
    }
    let base = CLUB_START_ADDR + index * CLUB_RECORD_SIZE;
    let name = decode_club_str(&data[base..base + CLUB_MAX_NAME_LEN + 1]);
    let tla = decode_club_str(&data[base + 49..base + 49 + CLUB_MAX_TLA_LEN + 1]);
    let color1 = [data[base + 72], data[base + 73], data[base + 74]];
    let color2 = [data[base + 76], data[base + 77], data[base + 78]];

    Some(Pes6Club {
        index,
        name,
        tla,
        color1,
        color2,
    })
}

pub fn read_all_clubs(data: &[u8]) -> Vec<Pes6Club> {
    (0..CLUB_TOTAL).filter_map(|i| read_club(data, i)).collect()
}

/// Decode a club's custom 64x64 RGBA emblem directly from the PES 6 Option File, if one is assigned.
/// Returns `None` if the club uses a default/external (e.g. Kitserver) emblem.
pub fn read_club_emblem_rgba(data: &[u8], club_idx: usize) -> Option<(usize, usize, Vec<u8>)> {
    if club_idx >= CLUB_TOTAL {
        return None;
    }
    let base = CLUB_START_ADDR + club_idx * CLUB_RECORD_SIZE;
    let emblem_id = u16::from_le_bytes([data[base + 60], data[base + 61]]);
    if emblem_id < CLUB_FIRST_FLAG || emblem_id >= CLUB_FIRST_FLAG + 150 {
        return None;
    }
    let e = (emblem_id - CLUB_FIRST_FLAG) as usize;
    let loc = data[EMBLEM_START_ADDR - 158 + e];
    if loc == 0x99 {
        return None;
    }

    let mut rgba = vec![0u8; 64 * 64 * 4];
    if e < 50 {
        let slot = loc as usize;
        if slot >= 50 {
            return None;
        }
        let start = EMBLEM_START_ADDR + slot * EMBLEM_128_SIZE;
        if start + 1088 + 4096 > data.len() {
            return None;
        }
        let mut pal = [[0u8; 4]; 128];
        let mut max_a = 0u8;
        for c in 0..128 {
            let a = start + 64 + c * 4;
            pal[c] = [data[a], data[a + 1], data[a + 2], data[a + 3]];
            max_a = max_a.max(data[a + 3]);
        }
        let scale_alpha = max_a > 0 && max_a <= 128;
        let pix_base = start + 1088;
        for p in 0..4096 {
            let idx = (data[pix_base + p] as usize).min(127);
            let mut col = pal[idx];
            if scale_alpha {
                col[3] = col[3].saturating_mul(2).saturating_sub(if col[3] >= 128 { 1 } else { 0 });
            }
            let out = p * 4;
            rgba[out..out + 4].copy_from_slice(&col);
        }
        Some((64, 64, rgba))
    } else {
        if loc < 50 {
            return None;
        }
        let slot = (loc - 50) as usize;
        if slot >= 100 {
            return None;
        }
        let start = (EMBLEM_START_ADDR + 49 * EMBLEM_128_SIZE)
            .checked_sub((slot / 2) * EMBLEM_128_SIZE)?
            + (slot % 2) * EMBLEM_16_SIZE;
        if start + 128 + 2048 > data.len() {
            return None;
        }
        let mut pal = [[0u8; 4]; 16];
        let mut max_a = 0u8;
        for c in 0..16 {
            let a = start + 64 + c * 4;
            pal[c] = [data[a], data[a + 1], data[a + 2], data[a + 3]];
            max_a = max_a.max(data[a + 3]);
        }
        let scale_alpha = max_a > 0 && max_a <= 128;
        let pix_base = start + 128;
        for b in 0..2048 {
            let byte = data[pix_base + b];
            let hi = ((byte >> 4) & 0x0F) as usize;
            let lo = (byte & 0x0F) as usize;
            for (k, idx) in [hi, lo].into_iter().enumerate() {
                let mut col = pal[idx];
                if scale_alpha {
                    col[3] = col[3].saturating_mul(2).saturating_sub(if col[3] >= 128 { 1 } else { 0 });
                }
                let out = (b * 2 + k) * 4;
                rgba[out..out + 4].copy_from_slice(&col);
            }
        }
        Some((64, 64, rgba))
    }
}
