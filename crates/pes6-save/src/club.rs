//! PES 6 club table (140 clubs at offset 751,472, 88 bytes each).

use serde::{Deserialize, Serialize};

pub const CLUB_TOTAL: usize = 140;
pub const CLUB_START_ADDR: usize = 751_472;
pub const CLUB_RECORD_SIZE: usize = 88;
pub const CLUB_MAX_NAME_LEN: usize = 48;
pub const CLUB_MAX_TLA_LEN: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pes6Club {
    pub index: usize,
    pub name: String,
    pub tla: String,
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

    Some(Pes6Club { index, name, tla })
}

pub fn read_all_clubs(data: &[u8]) -> Vec<Pes6Club> {
    (0..CLUB_TOTAL).filter_map(|i| read_club(data, i)).collect()
}
