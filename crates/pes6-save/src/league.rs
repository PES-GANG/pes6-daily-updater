//! PES 6 league names (29 entries at offset 11,859, 84 bytes each) and club-to-league grouping.

use serde::{Deserialize, Serialize};

use crate::club::{Pes6Club, read_club};
use crate::squad::read_club_squad;

pub const LEAGUE_TOTAL: usize = 29;
pub const LEAGUE_START_ADDR: usize = 11_859;
pub const LEAGUE_FIELD_LEN: usize = 84;
pub const LEAGUE_MAX_NAME_LEN: usize = 61;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pes6LeagueClub {
    pub club: Pes6Club,
    pub player_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pes6LeagueGroup {
    pub name: String,
    pub clubs: Vec<Pes6LeagueClub>,
}

/// Read the raw name of league slot `idx` (`0..29`) from the decrypted Option File.
pub fn read_league_name(data: &[u8], idx: usize) -> String {
    if idx >= LEAGUE_TOTAL {
        return String::new();
    }
    let base = LEAGUE_START_ADDR + idx * LEAGUE_FIELD_LEN;
    let slice = &data[base..base + LEAGUE_MAX_NAME_LEN + 1];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    let raw = &slice[..end];
    match std::str::from_utf8(raw) {
        Ok(s) => s.trim().to_owned(),
        Err(_) => raw.iter().map(|&b| b as char).collect::<String>().trim().to_owned(),
    }
}

fn league_title(data: &[u8], slot: Option<usize>, fallback: &str) -> String {
    if let Some(s) = slot {
        let name = read_league_name(data, s);
        if !name.is_empty() && !name.starts_with('<') {
            return name;
        }
    }
    fallback.to_owned()
}

/// Group all non-empty clubs in the Option File into PES 6's 7 league blocks.
pub fn read_club_leagues(data: &[u8]) -> Vec<Pes6LeagueGroup> {
    let ranges: [(std::ops::Range<usize>, Option<usize>, &str); 7] = [
        (0..20, Some(1), "League 1 (England)"),
        (20..40, Some(2), "League 2 (France / Spain)"),
        (40..60, Some(4), "League 3 (Italy)"),
        (60..80, Some(5), "League 4 (Netherlands / Europe)"),
        (80..100, Some(6), "League 5 (Spain / Brazil)"),
        (100..120, None, "Otras Ligas A"),
        (120..140, None, "Otras Ligas B"),
    ];

    let mut groups = Vec::new();
    for (range, name_slot, fallback) in ranges {
        let title = league_title(data, name_slot, fallback);
        let mut clubs = Vec::new();
        for idx in range {
            if let Some(club) = read_club(data, idx) {
                let player_count = read_club_squad(data, idx).len();
                let is_placeholder = club.name.is_empty()
                    || (player_count == 0 && club.name.starts_with("Edited "));
                if !is_placeholder {
                    clubs.push(Pes6LeagueClub { club, player_count });
                }
            }
        }
        if !clubs.is_empty() {
            groups.push(Pes6LeagueGroup { name: title, clubs });
        }
    }
    groups
}
