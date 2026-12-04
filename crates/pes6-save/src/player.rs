//! PES 6 player record (124 bytes) reading, writing, bitfield stats, and new player synthesis.

use serde::{Deserialize, Serialize};

use crate::nationality::{NATION_FREE, nation_name};

pub const PLAYER_RECORD_SIZE: usize = 124;
pub const PLAYER_START_ADDR: usize = 37_116;
pub const PLAYER_EDIT_START_ADDR: usize = 14_288;

pub const PLAYER_TOTAL_STD: u16 = 4999;
pub const PLAYER_FIRST_UNUSED: u16 = 4784;
pub const PLAYER_FIRST_EDIT: u16 = 32_768;
pub const PLAYER_TOTAL_EDIT: u16 = 184;
pub const PLAYER_LAST_EDIT_EXCL: u16 = PLAYER_FIRST_EDIT + PLAYER_TOTAL_EDIT;

pub const PLAYER_MAX_NAME_CHARS: usize = 15;
pub const PLAYER_NAME_BYTES: usize = 32;
pub const PLAYER_SHIRT_NAME_BYTES: usize = 16;

/// PES 6 registered position codes (stored in `regPos` nibble: 0..=12, skipping 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Pes6Position {
    Gk = 0,
    Cwp = 2,
    Cb = 3,
    Sb = 4,
    Dm = 5,
    Wb = 6,
    Cm = 7,
    Sm = 8,
    Am = 9,
    Wg = 10,
    Ss = 11,
    Cf = 12,
}

impl Pes6Position {
    pub const ALL: [Pes6Position; 12] = [
        Self::Gk,
        Self::Cwp,
        Self::Cb,
        Self::Sb,
        Self::Dm,
        Self::Wb,
        Self::Cm,
        Self::Sm,
        Self::Am,
        Self::Wg,
        Self::Ss,
        Self::Cf,
    ];

    pub fn from_reg_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Gk),
            2 => Some(Self::Cwp),
            3 => Some(Self::Cb),
            4 => Some(Self::Sb),
            5 => Some(Self::Dm),
            6 => Some(Self::Wb),
            7 => Some(Self::Cm),
            8 => Some(Self::Sm),
            9 => Some(Self::Am),
            10 => Some(Self::Wg),
            11 => Some(Self::Ss),
            12 => Some(Self::Cf),
            _ => None,
        }
    }

    pub const fn code(self) -> u8 {
        self as u8
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Gk => "GK",
            Self::Cwp => "CWP",
            Self::Cb => "CB",
            Self::Sb => "SB",
            Self::Dm => "DM",
            Self::Wb => "WB",
            Self::Cm => "CM",
            Self::Sm => "SM",
            Self::Am => "AM",
            Self::Wg => "WG",
            Self::Ss => "SS",
            Self::Cf => "CF",
        }
    }

    /// Map a FotMob / Transfermarkt / modern position label to a PES 6 position.
    pub fn from_modern_label(label: &str) -> Option<Self> {
        let up = label.trim().to_ascii_uppercase();
        match up.as_str() {
            "GK" | "GOALKEEPER" | "KEEPER" => Some(Self::Gk),
            "SW" | "CWP" | "LIBERO" => Some(Self::Cwp),
            "CB" | "CBT" | "DC" | "DEFENDER" | "DF" | "DEF" => Some(Self::Cb),
            "LB" | "RB" | "SB" | "FB" | "DL" | "DR" => Some(Self::Sb),
            "LWB" | "RWB" | "WB" => Some(Self::Wb),
            "DM" | "DMF" | "CDM" => Some(Self::Dm),
            "CM" | "CMF" | "MC" | "MIDFIELDER" | "MF" | "MID" => Some(Self::Cm),
            "LM" | "RM" | "LMF" | "RMF" | "SM" => Some(Self::Sm),
            "AM" | "AMF" | "CAM" => Some(Self::Am),
            "LW" | "RW" | "LWF" | "RWF" | "WG" | "WINGER" => Some(Self::Wg),
            "SS" | "CF2" => Some(Self::Ss),
            "CF" | "ST" | "F" | "FW" | "FWD" | "FORWARD" | "STRIKER" => Some(Self::Cf),
            _ => None,
        }
    }

    /// Preferred foot / side hint from a modern position label ("L", "R", or None).
    pub fn fav_side_from_label(label: &str) -> Option<u8> {
        let up = label.trim().to_ascii_uppercase();
        match up.as_str() {
            "LB" | "LWB" | "LM" | "LMF" | "LW" | "LWF" | "DL" => Some(1), // Left (or opposite; PES6: 0=same as foot, 1=opposite, 2=both)
            "RB" | "RWB" | "RM" | "RMF" | "RW" | "RWF" | "DR" => Some(0),
            _ => None,
        }
    }

    pub const fn is_goalkeeper(self) -> bool {
        matches!(self, Self::Gk)
    }
}

/// Bitfield descriptor matching Compulsion's `Stats.java` (`offset` from `addr + 48`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatField {
    pub offset: usize,
    pub shift: u8,
    pub mask: u16,
}

impl StatField {
    pub const fn new(offset: usize, shift: u8, mask: u16) -> Self {
        Self {
            offset,
            shift,
            mask,
        }
    }
}

pub mod fields {
    use super::StatField;

    pub const NAME_EDITED: StatField = StatField::new(3, 0, 0x1);
    pub const SHIRT_EDITED: StatField = StatField::new(3, 1, 0x1);
    pub const CALL_EDITED: StatField = StatField::new(3, 2, 0x1);
    pub const ABILITY_EDITED: StatField = StatField::new(40, 4, 0x1);

    pub const FOOT: StatField = StatField::new(5, 0, 0x01); // 0=R, 1=L
    pub const REG_POS: StatField = StatField::new(6, 4, 0x0F);
    pub const HEIGHT: StatField = StatField::new(41, 0, 0x3F); // +148 cm
    pub const WEIGHT: StatField = StatField::new(41, 8, 0x7F); // kg
    pub const AGE: StatField = StatField::new(65, 9, 0x1F); // +15 years
    pub const NATIONALITY: StatField = StatField::new(65, 0, 0x7F);
    pub const FAV_SIDE: StatField = StatField::new(33, 14, 0x03);
    pub const WFA: StatField = StatField::new(33, 11, 0x07); // +1 (1..8)
    pub const WFF: StatField = StatField::new(33, 3, 0x07); // +1 (1..8)
    pub const CONSISTENCY: StatField = StatField::new(33, 0, 0x07); // +1 (1..8)
    pub const CONDITION: StatField = StatField::new(33, 8, 0x07); // +1 (1..8)
    pub const INJURY: StatField = StatField::new(33, 6, 0x03); // 0=C,1=B,2=A

    // Position flags (1 bit each)
    pub const POS_GK: StatField = StatField::new(7, 7, 1);
    pub const POS_CWP: StatField = StatField::new(7, 15, 1);
    pub const POS_CB: StatField = StatField::new(9, 7, 1);
    pub const POS_SB: StatField = StatField::new(9, 15, 1);
    pub const POS_DM: StatField = StatField::new(11, 7, 1);
    pub const POS_WB: StatField = StatField::new(11, 15, 1);
    pub const POS_CM: StatField = StatField::new(13, 7, 1);
    pub const POS_SM: StatField = StatField::new(13, 15, 1);
    pub const POS_AM: StatField = StatField::new(15, 7, 1);
    pub const POS_WG: StatField = StatField::new(15, 15, 1);
    pub const POS_SS: StatField = StatField::new(17, 7, 1);
    pub const POS_CF: StatField = StatField::new(17, 15, 1);

    // 26 Ability99 stats (7 bits each, 0..=99)
    pub const ATTACK: StatField = StatField::new(7, 0, 0x7F);
    pub const DEFENCE: StatField = StatField::new(8, 0, 0x7F);
    pub const BALANCE: StatField = StatField::new(9, 0, 0x7F);
    pub const STAMINA: StatField = StatField::new(10, 0, 0x7F);
    pub const SPEED: StatField = StatField::new(11, 0, 0x7F);
    pub const ACCEL: StatField = StatField::new(12, 0, 0x7F);
    pub const RESPONSE: StatField = StatField::new(13, 0, 0x7F);
    pub const AGILITY: StatField = StatField::new(14, 0, 0x7F);
    pub const DRIB_ACC: StatField = StatField::new(15, 0, 0x7F);
    pub const DRIB_SPE: StatField = StatField::new(16, 0, 0x7F);
    pub const S_PASS_ACC: StatField = StatField::new(17, 0, 0x7F);
    pub const S_PASS_SPE: StatField = StatField::new(18, 0, 0x7F);
    pub const L_PASS_ACC: StatField = StatField::new(19, 0, 0x7F);
    pub const L_PASS_SPE: StatField = StatField::new(20, 0, 0x7F);
    pub const SHOT_ACC: StatField = StatField::new(21, 0, 0x7F);
    pub const SHOT_POW: StatField = StatField::new(22, 0, 0x7F);
    pub const SHOT_TEC: StatField = StatField::new(23, 0, 0x7F);
    pub const FK_ACC: StatField = StatField::new(24, 0, 0x7F);
    pub const SWERVE: StatField = StatField::new(25, 0, 0x7F);
    pub const HEADING: StatField = StatField::new(26, 0, 0x7F);
    pub const JUMP: StatField = StatField::new(27, 0, 0x7F);
    pub const TEAMWORK: StatField = StatField::new(28, 0, 0x7F);
    pub const TECHNIQUE: StatField = StatField::new(29, 0, 0x7F);
    pub const AGGRESSION: StatField = StatField::new(30, 0, 0x7F);
    pub const MENTALITY: StatField = StatField::new(31, 0, 0x7F);
    pub const GK_SKILLS: StatField = StatField::new(32, 0, 0x7F);
}

/// Returns the byte address of player `id` inside the decrypted Option File buffer.
pub fn player_address(id: u16) -> Option<usize> {
    if id >= 1 && id <= PLAYER_TOTAL_STD {
        Some(PLAYER_START_ADDR + usize::from(id) * PLAYER_RECORD_SIZE)
    } else if id >= PLAYER_FIRST_EDIT && id < PLAYER_LAST_EDIT_EXCL {
        Some(PLAYER_EDIT_START_ADDR + usize::from(id - PLAYER_FIRST_EDIT) * PLAYER_RECORD_SIZE)
    } else {
        None
    }
}

/// Iterator over all valid player IDs in a PES 6 Option File (standard 1..=4999 + edit 32768..32952).
pub fn all_player_ids() -> impl Iterator<Item = u16> {
    (1..=PLAYER_TOTAL_STD).chain(PLAYER_FIRST_EDIT..PLAYER_LAST_EDIT_EXCL)
}

pub fn get_stat(data: &[u8], id: u16, field: StatField) -> u16 {
    let Some(base) = player_address(id) else {
        return 0;
    };
    let a = base + 48 + field.offset;
    let raw = ((data[a] as u16) << 8) | (data[a - 1] as u16);
    (raw >> field.shift) & field.mask
}

pub fn set_stat(data: &mut [u8], id: u16, field: StatField, value: u16) {
    let Some(base) = player_address(id) else {
        return;
    };
    let a = base + 48 + field.offset;
    let old = ((data[a] as u16) << 8) | (data[a - 1] as u16);
    let clear_mask = !(field.mask << field.shift);
    let next = (old & clear_mask) | ((value & field.mask) << field.shift);
    data[a - 1] = (next & 0xFF) as u8;
    data[a] = (next >> 8) as u8;
}

/// Read the UTF-16LE player name (max 15 chars). Returns empty string if unnamed.
pub fn get_player_name(data: &[u8], id: u16) -> String {
    let Some(base) = player_address(id) else {
        return String::new();
    };
    let slice = &data[base..base + PLAYER_NAME_BYTES];
    let mut u16s = Vec::with_capacity(16);
    for chunk in slice.chunks_exact(2) {
        let code = u16::from_le_bytes([chunk[0], chunk[1]]);
        if code == 0 {
            break;
        }
        u16s.push(code);
    }
    String::from_utf16_lossy(&u16s).trim().to_owned()
}

/// Write a player name (truncated to 15 chars, UTF-16LE null-padded) and mark `nameEdited`.
pub fn set_player_name(data: &mut [u8], id: u16, name: &str) {
    let Some(base) = player_address(id) else {
        return;
    };
    let formatted = format_pes6_name(name);
    let mut buf = [0u8; PLAYER_NAME_BYTES];
    let mut pos = 0;
    for ch in formatted.chars().take(PLAYER_MAX_NAME_CHARS) {
        let mut tmp = [0u16; 2];
        let encoded = ch.encode_utf16(&mut tmp);
        if encoded.len() == 1 && pos + 2 <= PLAYER_NAME_BYTES {
            let bytes = encoded[0].to_le_bytes();
            buf[pos] = bytes[0];
            buf[pos + 1] = bytes[1];
            pos += 2;
        }
    }
    data[base..base + PLAYER_NAME_BYTES].copy_from_slice(&buf);
    set_stat(data, id, fields::NAME_EDITED, 1);
}

/// Read the ASCII shirt name (max 15 chars).
pub fn get_shirt_name(data: &[u8], id: u16) -> String {
    let Some(base) = player_address(id) else {
        return String::new();
    };
    let slice = &data[base + 32..base + 32 + PLAYER_SHIRT_NAME_BYTES];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_owned()
}

/// Write the ASCII uppercase shirt name (max 15 chars) and mark `shirtEdited`.
pub fn set_shirt_name(data: &mut [u8], id: u16, name: &str) {
    let Some(base) = player_address(id) else {
        return;
    };
    let folded = fl_text::fold_text(name).to_ascii_uppercase();
    let cleaned: String = folded
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '.' || *c == '-')
        .take(PLAYER_MAX_NAME_CHARS)
        .collect();
    let mut buf = [0u8; PLAYER_SHIRT_NAME_BYTES];
    let bytes = cleaned.as_bytes();
    let len = bytes.len().min(PLAYER_MAX_NAME_CHARS);
    buf[..len].copy_from_slice(&bytes[..len]);
    data[base + 32..base + 32 + PLAYER_SHIRT_NAME_BYTES].copy_from_slice(&buf);
    set_stat(data, id, fields::SHIRT_EDITED, 1);
}

/// Shorten a full player name cleanly to PES 6's 15-character limit.
/// Example: `"Jude Bellingham"` -> `"J. Bellingham"`, `"Matías Vásquez E."` -> `"Matías Vásquez"`.
pub fn format_pes6_name(full: &str) -> String {
    let trimmed = full.trim();
    if trimmed.chars().count() <= PLAYER_MAX_NAME_CHARS {
        return trimmed.to_owned();
    }
    let mut parts: Vec<&str> = trimmed.split_whitespace().collect();
    // Strip trailing 1-letter maternal initials (e.g. "Matías Vásquez E." -> ["Matías", "Vásquez"])
    while parts.len() >= 3
        && parts
            .last()
            .is_some_and(|p| p.trim_end_matches('.').chars().count() <= 1)
    {
        parts.pop();
    }
    if parts.len() >= 2 {
        let first = parts[0];
        let last = parts[parts.len() - 1];
        let full_pair = format!("{first} {last}");
        if full_pair.chars().count() <= PLAYER_MAX_NAME_CHARS {
            return full_pair;
        }
        let first_initial = first.chars().next().unwrap_or(' ');
        let short = format!("{first_initial}. {last}");
        if short.chars().count() <= PLAYER_MAX_NAME_CHARS {
            return short;
        }
        if last.chars().count() <= PLAYER_MAX_NAME_CHARS {
            return last.to_owned();
        }
        return last.chars().take(PLAYER_MAX_NAME_CHARS).collect();
    }
    trimmed.chars().take(PLAYER_MAX_NAME_CHARS).collect()
}

/// Format a player's shirt name (surname uppercase, max 15 chars).
pub fn format_shirt_name(full: &str) -> String {
    let folded = fl_text::fold_text(full.trim()).to_ascii_uppercase();
    let mut parts: Vec<&str> = folded.split_whitespace().collect();
    while parts.len() >= 3
        && parts
            .last()
            .is_some_and(|p| p.trim_end_matches('.').chars().count() <= 1)
    {
        parts.pop();
    }
    let base = if parts.len() >= 2 {
        parts[parts.len() - 1]
    } else {
        folded.as_str()
    };
    base.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-' || *c == '.')
        .take(PLAYER_MAX_NAME_CHARS)
        .collect()
}

/// Snapshot of a PES 6 player for matching, UI, and rating calculation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pes6Player {
    pub id: u16,
    pub name: String,
    pub shirt_name: String,
    pub age: u8,
    pub height_cm: u16,
    pub weight_kg: u8,
    pub nationality_id: u8,
    pub nationality: String,
    pub left_footed: bool,
    pub reg_pos: Pes6Position,
    pub positions: Vec<Pes6Position>,
    pub overall: u8,
}

impl Pes6Player {
    pub fn read(data: &[u8], id: u16) -> Option<Self> {
        player_address(id)?;
        let name = get_player_name(data, id);
        let shirt_name = get_shirt_name(data, id);
        let age = (get_stat(data, id, fields::AGE) + 15) as u8;
        let height_cm = get_stat(data, id, fields::HEIGHT) + 148;
        let weight_kg = get_stat(data, id, fields::WEIGHT) as u8;
        let nationality_id = get_stat(data, id, fields::NATIONALITY) as u8;
        let left_footed = get_stat(data, id, fields::FOOT) == 1;
        let reg_pos = Pes6Position::from_reg_code(get_stat(data, id, fields::REG_POS) as u8)
            .unwrap_or(Pes6Position::Cm);

        let mut positions = Vec::new();
        for pos in Pes6Position::ALL {
            if has_position(data, id, pos) {
                positions.push(pos);
            }
        }
        if !positions.contains(&reg_pos) {
            positions.push(reg_pos);
        }
        let overall = compute_overall(data, id, reg_pos);

        Some(Self {
            id,
            name,
            shirt_name,
            age,
            height_cm,
            weight_kg,
            nationality_id,
            nationality: nation_name(nationality_id).to_owned(),
            left_footed,
            reg_pos,
            positions,
            overall,
        })
    }

    pub fn is_unused_slot(&self) -> bool {
        let lower = self.name.to_ascii_lowercase();
        self.name.is_empty()
            || lower.starts_with("unused")
            || lower.starts_with("edited")
            || lower.starts_with("unknown")
            || lower.starts_with("player ")
            || lower == "???"
    }
}

pub fn pos_field(pos: Pes6Position) -> StatField {
    match pos {
        Pes6Position::Gk => fields::POS_GK,
        Pes6Position::Cwp => fields::POS_CWP,
        Pes6Position::Cb => fields::POS_CB,
        Pes6Position::Sb => fields::POS_SB,
        Pes6Position::Dm => fields::POS_DM,
        Pes6Position::Wb => fields::POS_WB,
        Pes6Position::Cm => fields::POS_CM,
        Pes6Position::Sm => fields::POS_SM,
        Pes6Position::Am => fields::POS_AM,
        Pes6Position::Wg => fields::POS_WG,
        Pes6Position::Ss => fields::POS_SS,
        Pes6Position::Cf => fields::POS_CF,
    }
}

pub fn has_position(data: &[u8], id: u16, pos: Pes6Position) -> bool {
    get_stat(data, id, pos_field(pos)) == 1
}

pub fn set_position_flag(data: &mut [u8], id: u16, pos: Pes6Position, enabled: bool) {
    set_stat(data, id, pos_field(pos), u16::from(enabled));
}

/// Compute a PES 6 position-weighted overall rating (1..=99) for lineup selection.
pub fn compute_overall(data: &[u8], id: u16, pos: Pes6Position) -> u8 {
    let g = |f: StatField| u32::from(get_stat(data, id, f));
    let score = match pos {
        Pes6Position::Gk => {
            (g(fields::GK_SKILLS) * 4
                + g(fields::RESPONSE) * 2
                + g(fields::DEFENCE) * 2
                + g(fields::BALANCE)
                + g(fields::JUMP)
                + g(fields::MENTALITY))
                / 11
        }
        Pes6Position::Cb | Pes6Position::Cwp => {
            (g(fields::DEFENCE) * 3
                + g(fields::BALANCE) * 2
                + g(fields::RESPONSE) * 2
                + g(fields::HEADING)
                + g(fields::JUMP)
                + g(fields::SPEED)
                + g(fields::TEAMWORK))
                / 11
        }
        Pes6Position::Sb | Pes6Position::Wb => {
            (g(fields::DEFENCE) * 2
                + g(fields::SPEED) * 2
                + g(fields::STAMINA) * 2
                + g(fields::RESPONSE)
                + g(fields::BALANCE)
                + g(fields::L_PASS_ACC)
                + g(fields::DRIB_ACC)
                + g(fields::TEAMWORK))
                / 11
        }
        Pes6Position::Dm => {
            (g(fields::DEFENCE) * 2
                + g(fields::BALANCE) * 2
                + g(fields::STAMINA) * 2
                + g(fields::S_PASS_ACC) * 2
                + g(fields::RESPONSE)
                + g(fields::TEAMWORK)
                + g(fields::L_PASS_ACC))
                / 11
        }
        Pes6Position::Cm => {
            (g(fields::S_PASS_ACC) * 2
                + g(fields::L_PASS_ACC) * 2
                + g(fields::TECHNIQUE) * 2
                + g(fields::STAMINA)
                + g(fields::DRIB_ACC)
                + g(fields::ATTACK)
                + g(fields::DEFENCE)
                + g(fields::TEAMWORK))
                / 11
        }
        Pes6Position::Sm => {
            (g(fields::SPEED) * 2
                + g(fields::STAMINA) * 2
                + g(fields::DRIB_ACC) * 2
                + g(fields::L_PASS_ACC) * 2
                + g(fields::ATTACK)
                + g(fields::AGILITY)
                + g(fields::TECHNIQUE))
                / 11
        }
        Pes6Position::Am => {
            (g(fields::ATTACK) * 2
                + g(fields::TECHNIQUE) * 2
                + g(fields::DRIB_ACC) * 2
                + g(fields::S_PASS_ACC) * 2
                + g(fields::AGILITY)
                + g(fields::SHOT_ACC)
                + g(fields::TEAMWORK))
                / 11
        }
        Pes6Position::Wg => {
            (g(fields::SPEED) * 2
                + g(fields::ACCEL) * 2
                + g(fields::DRIB_ACC) * 2
                + g(fields::DRIB_SPE) * 2
                + g(fields::ATTACK)
                + g(fields::AGILITY)
                + g(fields::TECHNIQUE))
                / 11
        }
        Pes6Position::Ss => {
            (g(fields::ATTACK) * 2
                + g(fields::DRIB_ACC) * 2
                + g(fields::TECHNIQUE) * 2
                + g(fields::SHOT_ACC) * 2
                + g(fields::AGILITY)
                + g(fields::SPEED)
                + g(fields::S_PASS_ACC))
                / 11
        }
        Pes6Position::Cf => {
            (g(fields::ATTACK) * 3
                + g(fields::SHOT_ACC) * 2
                + g(fields::SHOT_TEC) * 2
                + g(fields::RESPONSE) * 2
                + g(fields::SHOT_POW)
                + g(fields::BALANCE)
                + g(fields::HEADING))
                / 12
        }
    };
    score.clamp(1, 99) as u8
}

/// Parameters for updating an existing player's biographical/position data.
#[derive(Debug, Clone, Default)]
pub struct PlayerBioUpdate {
    pub age: Option<u8>,
    pub height_cm: Option<u16>,
    pub weight_kg: Option<u8>,
    pub nationality_id: Option<u8>,
    pub left_footed: Option<bool>,
    pub reg_pos: Option<Pes6Position>,
    pub extra_positions: Vec<Pes6Position>,
}

/// Apply non-destructive biographical and position updates to an existing player.
/// Returns `true` if at least one byte changed.
pub fn update_player_bio(data: &mut [u8], id: u16, upd: &PlayerBioUpdate) -> bool {
    if player_address(id).is_none() {
        return false;
    }
    let mut changed = false;

    if let Some(age) = upd.age {
        let clamped = age.clamp(15, 46);
        let encoded = u16::from(clamped - 15);
        if get_stat(data, id, fields::AGE) != encoded {
            set_stat(data, id, fields::AGE, encoded);
            changed = true;
        }
    }
    if let Some(h) = upd.height_cm {
        let clamped = h.clamp(148, 211);
        let encoded = clamped - 148;
        if get_stat(data, id, fields::HEIGHT) != encoded {
            set_stat(data, id, fields::HEIGHT, encoded);
            changed = true;
        }
    }
    if let Some(w) = upd.weight_kg {
        let clamped = w.clamp(40, 127);
        if get_stat(data, id, fields::WEIGHT) != u16::from(clamped) {
            set_stat(data, id, fields::WEIGHT, u16::from(clamped));
            changed = true;
        }
    }
    if let Some(nat) = upd.nationality_id {
        if nat <= NATION_FREE && get_stat(data, id, fields::NATIONALITY) != u16::from(nat) {
            set_stat(data, id, fields::NATIONALITY, u16::from(nat));
            changed = true;
        }
    }
    if let Some(left) = upd.left_footed {
        let v = u16::from(left);
        if get_stat(data, id, fields::FOOT) != v {
            set_stat(data, id, fields::FOOT, v);
            changed = true;
        }
    }
    if let Some(pos) = upd.reg_pos {
        if get_stat(data, id, fields::REG_POS) != u16::from(pos.code()) {
            set_stat(data, id, fields::REG_POS, u16::from(pos.code()));
            changed = true;
        }
        if !has_position(data, id, pos) {
            set_position_flag(data, id, pos, true);
            changed = true;
        }
    }
    for &extra in &upd.extra_positions {
        if !has_position(data, id, extra) {
            set_position_flag(data, id, extra, true);
            changed = true;
        }
    }
    if changed {
        set_stat(data, id, fields::ABILITY_EDITED, 1);
    }
    changed
}

/// Specification for creating a brand-new player in a free/unused PES 6 Option File slot.
#[derive(Debug, Clone)]
pub struct NewPlayerSpec {
    pub full_name: String,
    pub age: u8,
    pub height_cm: u16,
    pub weight_kg: u8,
    pub nationality_id: u8,
    pub left_footed: bool,
    pub reg_pos: Pes6Position,
    pub extra_positions: Vec<Pes6Position>,
    /// Target overall tier (typically 62..=88 derived from club average / market value / rating).
    pub target_overall: u8,
}

/// Populate a free/unused slot with a playable, realistic PES 6 player profile.
pub fn initialize_new_player(data: &mut [u8], id: u16, spec: &NewPlayerSpec) -> bool {
    let Some(base) = player_address(id) else {
        return false;
    };
    // Keep existing appearance bytes if any, or initialize neutral valid defaults if zeroed
    if data[base..base + PLAYER_RECORD_SIZE].iter().all(|&b| b == 0) {
        data[base + 48 + 41] = 30; // ~178cm
    }

    set_player_name(data, id, &spec.full_name);
    set_shirt_name(data, id, &format_shirt_name(&spec.full_name));

    // Clear all position flags first
    for pos in Pes6Position::ALL {
        set_position_flag(data, id, pos, false);
    }

    let bio = PlayerBioUpdate {
        age: Some(spec.age.clamp(16, 44)),
        height_cm: Some(spec.height_cm.clamp(155, 208)),
        weight_kg: Some(spec.weight_kg.clamp(55, 108)),
        nationality_id: Some(spec.nationality_id.min(NATION_FREE)),
        left_footed: Some(spec.left_footed),
        reg_pos: Some(spec.reg_pos),
        extra_positions: spec.extra_positions.clone(),
    };
    update_player_bio(data, id, &bio);

    // Consistency, condition, weak foot, injury tolerance
    set_stat(data, id, fields::CONSISTENCY, 4); // 5/8
    set_stat(data, id, fields::CONDITION, 4); // 5/8
    set_stat(data, id, fields::WFA, 4); // 5/8
    set_stat(data, id, fields::WFF, 4); // 5/8
    set_stat(data, id, fields::INJURY, 2); // A

    write_calibrated_template(data, id, spec.reg_pos, spec.target_overall);
    set_stat(data, id, fields::ABILITY_EDITED, 1);
    true
}

/// Position-appropriate PES 6 abilities for a player of `target_overall` (the profile new
/// players are created with, and the reference shape for [`rebalance_player_abilities`]).
pub fn ability_template(reg_pos: Pes6Position, target_overall: u8) -> [(StatField, u16); 26] {
    // Synthesize realistic position-appropriate PES 6 abilities scaled around `target_overall`
    let base_ov = i32::from(target_overall.clamp(55, 92));
    let clamp = |delta: i32| (base_ov + delta).clamp(40, 96) as u16;

    let (
        att, def, bal, sta, spd, acc, rsp, agi, da, ds, spa, sps, lpa, lps, sha, shp, sht, fk,
        swv, hed, jmp, tec, agg, men, gks, tmw,
    ) = match reg_pos {
        Pes6Position::Gk => (
            35,
            clamp(4),
            clamp(2),
            62,
            64,
            66,
            clamp(6),
            clamp(1),
            50,
            52,
            60,
            62,
            68,
            72,
            42,
            clamp(2),
            44,
            44,
            46,
            55,
            clamp(4),
            56,
            62,
            clamp(2),
            clamp(6),
            clamp(1),
        ),
        Pes6Position::Cb | Pes6Position::Cwp => (
            58,
            clamp(6),
            clamp(5),
            clamp(1),
            clamp(-1),
            clamp(-2),
            clamp(3),
            clamp(-3),
            65,
            64,
            clamp(-1),
            clamp(-1),
            clamp(-2),
            clamp(-1),
            58,
            clamp(1),
            58,
            55,
            55,
            clamp(5),
            clamp(4),
            67,
            clamp(2),
            clamp(3),
            50,
            clamp(3),
        ),
        Pes6Position::Sb | Pes6Position::Wb => (
            clamp(-2),
            clamp(1),
            clamp(-2),
            clamp(5),
            clamp(5),
            clamp(4),
            clamp(1),
            clamp(2),
            clamp(1),
            clamp(2),
            clamp(1),
            clamp(0),
            clamp(3),
            clamp(2),
            64,
            clamp(-1),
            64,
            64,
            clamp(0),
            66,
            clamp(-1),
            clamp(1),
            clamp(2),
            clamp(1),
            50,
            clamp(2),
        ),
        Pes6Position::Dm => (
            clamp(-4),
            clamp(4),
            clamp(3),
            clamp(5),
            clamp(-2),
            clamp(-2),
            clamp(2),
            clamp(-2),
            clamp(0),
            clamp(-1),
            clamp(3),
            clamp(2),
            clamp(3),
            clamp(2),
            66,
            clamp(2),
            65,
            64,
            64,
            clamp(0),
            clamp(0),
            clamp(1),
            clamp(1),
            clamp(4),
            50,
            clamp(4),
        ),
        Pes6Position::Cm => (
            clamp(0),
            clamp(-2),
            clamp(0),
            clamp(4),
            clamp(-1),
            clamp(-1),
            clamp(1),
            clamp(1),
            clamp(3),
            clamp(1),
            clamp(5),
            clamp(3),
            clamp(4),
            clamp(2),
            clamp(-2),
            clamp(1),
            clamp(-2),
            clamp(0),
            clamp(1),
            66,
            68,
            clamp(4),
            clamp(0),
            clamp(2),
            50,
            clamp(4),
        ),
        Pes6Position::Sm | Pes6Position::Wg => (
            clamp(2),
            55,
            clamp(-4),
            clamp(3),
            clamp(6),
            clamp(6),
            clamp(1),
            clamp(5),
            clamp(5),
            clamp(5),
            clamp(1),
            clamp(0),
            clamp(2),
            clamp(1),
            clamp(0),
            clamp(0),
            clamp(0),
            clamp(-1),
            clamp(2),
            63,
            68,
            clamp(4),
            clamp(2),
            clamp(-1),
            50,
            clamp(0),
        ),
        Pes6Position::Am | Pes6Position::Ss => (
            clamp(4),
            52,
            clamp(-3),
            clamp(1),
            clamp(2),
            clamp(3),
            clamp(2),
            clamp(4),
            clamp(5),
            clamp(3),
            clamp(4),
            clamp(2),
            clamp(3),
            clamp(1),
            clamp(3),
            clamp(1),
            clamp(3),
            clamp(2),
            clamp(3),
            64,
            67,
            clamp(5),
            clamp(2),
            clamp(0),
            50,
            clamp(2),
        ),
        Pes6Position::Cf => (
            clamp(6),
            44,
            clamp(2),
            clamp(0),
            clamp(3),
            clamp(3),
            clamp(5),
            clamp(2),
            clamp(2),
            clamp(1),
            clamp(-2),
            clamp(-2),
            62,
            64,
            clamp(6),
            clamp(4),
            clamp(5),
            66,
            66,
            clamp(4),
            clamp(3),
            clamp(2),
            clamp(4),
            clamp(1),
            50,
            clamp(0),
        ),
    };

    [
        (fields::ATTACK, att),
        (fields::DEFENCE, def),
        (fields::BALANCE, bal),
        (fields::STAMINA, sta),
        (fields::SPEED, spd),
        (fields::ACCEL, acc),
        (fields::RESPONSE, rsp),
        (fields::AGILITY, agi),
        (fields::DRIB_ACC, da),
        (fields::DRIB_SPE, ds),
        (fields::S_PASS_ACC, spa),
        (fields::S_PASS_SPE, sps),
        (fields::L_PASS_ACC, lpa),
        (fields::L_PASS_SPE, lps),
        (fields::SHOT_ACC, sha),
        (fields::SHOT_POW, shp),
        (fields::SHOT_TEC, sht),
        (fields::FK_ACC, fk),
        (fields::SWERVE, swv),
        (fields::HEADING, hed),
        (fields::JUMP, jmp),
        (fields::TECHNIQUE, tec),
        (fields::AGGRESSION, agg),
        (fields::MENTALITY, men),
        (fields::GK_SKILLS, gks),
        (fields::TEAMWORK, tmw),
    ]
}

/// Write the position template so the player's computed OVR really is `target_overall`.
/// The raw template overshoots by 3-5 points (a "66" came out 70-71), which made every
/// created player stronger than his club's level. Returns the stats written.
fn write_calibrated_template(
    data: &mut [u8],
    id: u16,
    reg_pos: Pes6Position,
    target_overall: u8,
) -> [(StatField, u16); 26] {
    let target = i32::from(target_overall);
    let mut t = target;
    let mut best = ability_template(reg_pos, target_overall);
    let mut best_err = i32::MAX;
    for _ in 0..4 {
        let tpl = ability_template(reg_pos, t.clamp(40, 99) as u8);
        for (f, v) in tpl {
            set_stat(data, id, f, v);
        }
        let got = i32::from(compute_overall(data, id, reg_pos));
        let err = got - target;
        if err.abs() < best_err {
            best_err = err.abs();
            best = tpl;
        }
        if err == 0 {
            break;
        }
        t -= err;
    }
    for (f, v) in best {
        set_stat(data, id, f, v);
    }
    best
}

/// Rebuild a player's 26 abilities for `target_overall` from the position template, keeping
/// his own strengths and weaknesses (how far each stat sits from the template at his current
/// level) but only up to ±4. Wipes stats inflated or deflated by earlier runs and puts every
/// rebalanced player of a league on the same scale.
pub fn rebalance_player_abilities(data: &mut [u8], id: u16, target_overall: u8) -> bool {
    if player_address(id).is_none() {
        return false;
    }
    let reg_pos = Pes6Position::from_reg_code(get_stat(data, id, fields::REG_POS) as u8)
        .unwrap_or(Pes6Position::Cm);
    let before: Vec<i32> = ability_template(reg_pos, target_overall)
        .iter()
        .map(|(f, _)| get_stat(data, id, *f) as i32)
        .collect();
    let at_target = write_calibrated_template(data, id, reg_pos, target_overall);
    // How far each stat sat from the template, minus the player's overall offset (median),
    // so only his relative strengths and weaknesses are kept.
    let devs: Vec<i32> = at_target
        .iter()
        .zip(&before)
        .map(|((_, t), b)| b - i32::from(*t))
        .collect();
    let mut sorted = devs.clone();
    sorted.sort_unstable();
    let shift = sorted[sorted.len() / 2];
    for ((f, tgt), dev) in at_target.iter().zip(devs) {
        let own = (dev - shift).clamp(-REBALANCE_KEEP, REBALANCE_KEEP);
        set_stat(data, id, *f, (i32::from(*tgt) + own).clamp(1, 99) as u16);
    }
    // The kept strengths can move the OVR a little: shift everything to land on the target.
    for _ in 0..3 {
        let err = i32::from(compute_overall(data, id, reg_pos)) - i32::from(target_overall);
        if err == 0 {
            break;
        }
        for (f, _) in &at_target {
            let cur = get_stat(data, id, *f) as i32;
            set_stat(data, id, *f, (cur - err).clamp(1, 99) as u16);
        }
    }
    set_stat(data, id, fields::ABILITY_EDITED, 1);
    true
}

/// How much of a player's individual deviation from the template a rebalance keeps.
const REBALANCE_KEEP: i32 = 4;

/// Relative stat adjustments (derived from live FotMob rating, goals, assists, and market value).
#[derive(Debug, Clone, Default)]
pub struct StatsAdjustment {
    /// Core position-relevant ability delta (clamped to -5..=+5).
    pub core_delta: i8,
    /// Shooting/attacking bonus from goals (0..=+3).
    pub shooting_bonus: i8,
    /// Passing/technique bonus from assists (0..=+3).
    pub passing_bonus: i8,
    /// Aggression bonus from cards (0..=+2).
    pub aggression_bonus: i8,
    /// Pace/stamina delta from age/development (-2..=+2).
    pub pace_delta: i8,
    /// Mentality/teamwork bonus (-2..=+2).
    pub mentality_bonus: i8,
    /// Dedicated stamina bonus from minutes / full-90 consistency (-2..=+3).
    pub stamina_bonus: i8,
    /// Agility/acceleration/dribble speed bonus from super-sub profile or compact height (-2..=+3).
    pub agility_bonus: i8,
    /// Defensive/GK solidity bonus from low team goals conceded (-1..=+2).
    pub defence_bonus: i8,
    /// Physical/aerial bonus (`Balance`, `Heading`, `Jump`) from height profile (-2..=+3).
    pub physical_bonus: i8,
    /// If true, sets weak foot accuracy/frequency to 7/8 (`"Both"` footed).
    pub both_footed: bool,
}

impl StatsAdjustment {
    pub fn is_noop(&self) -> bool {
        self.core_delta == 0
            && self.shooting_bonus == 0
            && self.passing_bonus == 0
            && self.aggression_bonus == 0
            && self.pace_delta == 0
            && self.mentality_bonus == 0
            && self.stamina_bonus == 0
            && self.agility_bonus == 0
            && self.defence_bonus == 0
            && self.physical_bonus == 0
            && !self.both_footed
    }
}

/// Gently adjust an existing player's PES 6 abilities based on live performance signals,
/// preserving their unique profile and keeping every stat safely within `45..=96`.
pub fn adjust_player_stats(data: &mut [u8], id: u16, adj: &StatsAdjustment) -> bool {
    if player_address(id).is_none() || adj.is_noop() {
        return false;
    }
    let reg_pos = Pes6Position::from_reg_code(get_stat(data, id, fields::REG_POS) as u8)
        .unwrap_or(Pes6Position::Cm);

    // The player's own level before this pass. The profile bonuses below (goals, assists,
    // mentality, stamina, age, height...) are recomputed on every run, so as plain deltas they
    // piled up run after run (teamwork/mentality/stamina +10 in a few days, 4-dic-2026). They
    // now only move a stat within a band around this level, so repeating a run changes nothing.
    let anchor = i32::from(compute_overall(data, id, reg_pos));
    let ceil = anchor + BONUS_BAND_UP;
    let floor = anchor - BONUS_BAND_DOWN;

    let mut changed = false;
    // `capped`: profile bonus, kept inside [floor, ceil] (never pushes a stat that is already
    // beyond the band further out). Not capped: the core recalibration toward the target OVR.
    let mut bump = |field: StatField, delta: i8, capped: bool| {
        if delta == 0 {
            return;
        }
        let cur = get_stat(data, id, field) as i32;
        let mut next = cur + i32::from(delta);
        if capped {
            next = if delta > 0 {
                next.min(ceil.max(cur))
            } else {
                next.max(floor.min(cur))
            };
        }
        let next = next.clamp(45, 96) as u16;
        if next != cur as u16 {
            set_stat(data, id, field, next);
            changed = true;
        }
    };

    let core = adj.core_delta.clamp(-20, 20);
    if core != 0 {
        let core_fields: &[StatField] = match reg_pos {
            Pes6Position::Gk => &[
                fields::GK_SKILLS,
                fields::RESPONSE,
                fields::DEFENCE,
                fields::JUMP,
                fields::MENTALITY,
            ],
            Pes6Position::Cb | Pes6Position::Cwp => &[
                fields::DEFENCE,
                fields::BALANCE,
                fields::RESPONSE,
                fields::HEADING,
                fields::JUMP,
                fields::TEAMWORK,
            ],
            Pes6Position::Sb | Pes6Position::Wb => &[
                fields::DEFENCE,
                fields::STAMINA,
                fields::SPEED,
                fields::L_PASS_ACC,
                fields::DRIB_ACC,
                fields::RESPONSE,
            ],
            Pes6Position::Dm => &[
                fields::DEFENCE,
                fields::BALANCE,
                fields::STAMINA,
                fields::S_PASS_ACC,
                fields::L_PASS_ACC,
                fields::TEAMWORK,
            ],
            Pes6Position::Cm => &[
                fields::S_PASS_ACC,
                fields::L_PASS_ACC,
                fields::TECHNIQUE,
                fields::DRIB_ACC,
                fields::STAMINA,
                fields::TEAMWORK,
            ],
            Pes6Position::Sm | Pes6Position::Wg => &[
                fields::SPEED,
                fields::ACCEL,
                fields::DRIB_ACC,
                fields::DRIB_SPE,
                fields::AGILITY,
                fields::TECHNIQUE,
            ],
            Pes6Position::Am | Pes6Position::Ss => &[
                fields::ATTACK,
                fields::TECHNIQUE,
                fields::DRIB_ACC,
                fields::S_PASS_ACC,
                fields::SHOT_ACC,
                fields::AGILITY,
            ],
            Pes6Position::Cf => &[
                fields::ATTACK,
                fields::SHOT_ACC,
                fields::SHOT_TEC,
                fields::RESPONSE,
                fields::SHOT_POW,
                fields::HEADING,
            ],
        };
        for &f in core_fields {
            bump(f, core, false);
        }
        // When a club changed division / was recalibrated (|core| >= 6), scale secondary stats too
        // so the full PES 6 OVR reaches the new division level in a single pass.
        if core.abs() >= 6 {
            let sec = ((i32::from(core) * 2) / 3).clamp(-16, 16) as i8;
            let all_fields: &[StatField] = if reg_pos.is_goalkeeper() {
                &[
                    fields::BALANCE,
                    fields::STAMINA,
                    fields::AGILITY,
                    fields::L_PASS_ACC,
                    fields::L_PASS_SPE,
                    fields::SHOT_POW,
                    fields::TEAMWORK,
                ]
            } else {
                &[
                    fields::ATTACK,
                    fields::DEFENCE,
                    fields::BALANCE,
                    fields::STAMINA,
                    fields::SPEED,
                    fields::ACCEL,
                    fields::RESPONSE,
                    fields::AGILITY,
                    fields::DRIB_ACC,
                    fields::DRIB_SPE,
                    fields::S_PASS_ACC,
                    fields::S_PASS_SPE,
                    fields::L_PASS_ACC,
                    fields::L_PASS_SPE,
                    fields::SHOT_ACC,
                    fields::SHOT_POW,
                    fields::SHOT_TEC,
                    fields::HEADING,
                    fields::JUMP,
                    fields::TECHNIQUE,
                    fields::MENTALITY,
                    fields::TEAMWORK,
                ]
            };
            for &f in all_fields {
                if !core_fields.contains(&f) {
                    bump(f, sec, false);
                }
            }
        }
    }

    if adj.shooting_bonus != 0 && !reg_pos.is_goalkeeper() {
        let s = adj.shooting_bonus.clamp(-2, 3);
        bump(fields::ATTACK, s, true);
        bump(fields::SHOT_ACC, s, true);
        bump(fields::SHOT_TEC, s, true);
    }
    if adj.passing_bonus != 0 && !reg_pos.is_goalkeeper() {
        let p = adj.passing_bonus.clamp(-2, 3);
        bump(fields::S_PASS_ACC, p, true);
        bump(fields::L_PASS_ACC, p, true);
        bump(fields::TECHNIQUE, p, true);
    }
    if adj.aggression_bonus != 0 {
        bump(fields::AGGRESSION, adj.aggression_bonus.clamp(0, 2), true);
    }
    if adj.pace_delta != 0 && !reg_pos.is_goalkeeper() {
        let pd = adj.pace_delta.clamp(-2, 2);
        bump(fields::SPEED, pd, true);
        bump(fields::ACCEL, pd, true);
        bump(fields::STAMINA, pd, true);
    }
    if adj.mentality_bonus != 0 {
        let m = adj.mentality_bonus.clamp(-2, 3);
        bump(fields::MENTALITY, m, true);
        bump(fields::TEAMWORK, m, true);
    }
    if adj.stamina_bonus != 0 {
        bump(fields::STAMINA, adj.stamina_bonus.clamp(-2, 3), true);
    }
    if adj.agility_bonus != 0 && !reg_pos.is_goalkeeper() {
        let a = adj.agility_bonus.clamp(-2, 3);
        bump(fields::AGILITY, a, true);
        bump(fields::ACCEL, a.clamp(-1, 2), true);
        bump(fields::DRIB_SPE, a.clamp(-1, 2), true);
    }
    if adj.defence_bonus != 0 {
        let d = adj.defence_bonus.clamp(-1, 2);
        if reg_pos.is_goalkeeper() {
            bump(fields::GK_SKILLS, d, true);
            bump(fields::RESPONSE, d, true);
        } else {
            bump(fields::DEFENCE, d, true);
            bump(fields::RESPONSE, d, true);
        }
    }
    if adj.physical_bonus != 0 {
        let ph = adj.physical_bonus.clamp(-2, 3);
        bump(fields::BALANCE, ph, true);
        bump(fields::HEADING, ph, true);
        bump(fields::JUMP, ph.clamp(-1, 2), true);
    }
    if adj.both_footed {
        set_stat(data, id, fields::WFA, 6); // 7/8
        set_stat(data, id, fields::WFF, 6); // 7/8
        changed = true;
    }

    if changed {
        set_stat(data, id, fields::ABILITY_EDITED, 1);
    }
    changed
}

/// How far above / below the player's own OVR the profile bonuses may take a stat.
const BONUS_BAND_UP: i32 = 6;
const BONUS_BAND_DOWN: i32 = 8;

#[cfg(test)]
mod bonus_band_tests {
    use super::*;

    /// Running the same profile bonus many times must not keep raising the stat.
    #[test]
    fn repeated_bonuses_do_not_pile_up() {
        let mut data = vec![0u8; crate::OF_BYTE_LENGTH];
        let id: u16 = 1500;
        set_stat(&mut data, id, fields::REG_POS, 0); // keep whatever position code 0 maps to
        for f in [
            fields::ATTACK, fields::DEFENCE, fields::BALANCE, fields::STAMINA, fields::SPEED,
            fields::ACCEL, fields::RESPONSE, fields::AGILITY, fields::DRIB_ACC, fields::DRIB_SPE,
            fields::S_PASS_ACC, fields::S_PASS_SPE, fields::L_PASS_ACC, fields::L_PASS_SPE,
            fields::SHOT_ACC, fields::SHOT_POW, fields::SHOT_TEC, fields::FK_ACC, fields::SWERVE,
            fields::HEADING, fields::JUMP, fields::TEAMWORK, fields::TECHNIQUE,
            fields::AGGRESSION, fields::MENTALITY, fields::GK_SKILLS,
        ] {
            set_stat(&mut data, id, f, 66);
        }
        let adj = StatsAdjustment {
            mentality_bonus: 2,
            stamina_bonus: 2,
            ..StatsAdjustment::default()
        };
        for _ in 0..20 {
            adjust_player_stats(&mut data, id, &adj);
        }
        let men = get_stat(&data, id, fields::MENTALITY);
        let sta = get_stat(&data, id, fields::STAMINA);
        assert!(men <= 66 + 8, "mentality {men}");
        assert!(sta <= 66 + 8, "stamina {sta}");
    }
}

#[cfg(test)]
mod rebalance_tests {
    use super::*;

    #[test]
    fn rebalance_lands_on_target_and_trims_inflated_stats() {
        let mut data = vec![0u8; crate::OF_BYTE_LENGTH];
        let id: u16 = 1500;
        set_stat(&mut data, id, fields::REG_POS, 0);
        let reg = Pes6Position::from_reg_code(0).unwrap_or(Pes6Position::Cm);
        for (f, v) in ability_template(reg, 68) {
            set_stat(&mut data, id, f, v);
        }
        set_stat(&mut data, id, fields::MENTALITY, 90);
        set_stat(&mut data, id, fields::TEAMWORK, 90);
        rebalance_player_abilities(&mut data, id, 66);
        let ov = i32::from(compute_overall(&data, id, reg));
        assert!((ov - 66).abs() <= 2, "overall {ov}");
        let t66 = ability_template(reg, 66);
        for (f, v) in t66 {
            let cur = get_stat(&data, id, f) as i32;
            assert!((cur - i32::from(v)).abs() <= REBALANCE_KEEP, "{cur} vs {v}");
        }
        // Repeating it barely moves anything (no drift run after run).
        let before: Vec<u16> = t66.iter().map(|(f, _)| get_stat(&data, id, *f)).collect();
        for _ in 0..5 {
            rebalance_player_abilities(&mut data, id, 66);
        }
        for ((f, _), b) in t66.iter().zip(before) {
            let a = get_stat(&data, id, *f) as i32;
            assert!((a - i32::from(b)).abs() <= 2, "{a} vs {b}");
        }
    }
}
