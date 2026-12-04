//! End-to-end: Palestino's real XI (Audax Italiano–Palestino, 29-nov-2026, FotMob) is
//! written to a club with every player in his exact place.

use pes6_save::OptionFile;
use pes6_save::club::{CLUB_RECORD_SIZE, CLUB_START_ADDR};
use pes6_save::constants::OF_BYTE_LENGTH;
use pes6_save::crypto::encrypt_pc_option_file;
use pes6_save::player::{PlayerBioUpdate, Pes6Position, set_player_name};
use pes6_save::real_lineup::{PitchSpot, build_real_formation};

const NAMES: [(&str, Pes6Position, f32, f32, u8); 11] = [
    ("Pérez", Pes6Position::Gk, 0.10, 0.50, 0),
    ("Garguez", Pes6Position::Sb, 0.292, 0.875, 1),
    ("Espinoza", Pes6Position::Cb, 0.292, 0.625, 1),
    ("Roco", Pes6Position::Cb, 0.292, 0.375, 1),
    ("Zúñiga", Pes6Position::Sb, 0.292, 0.125, 1),
    ("Montes", Pes6Position::Dm, 0.485, 0.70, 2),
    ("Meza", Pes6Position::Dm, 0.485, 0.30, 2),
    ("Alegría", Pes6Position::Wg, 0.678, 0.837, 3),
    ("Abrigo", Pes6Position::Am, 0.678, 0.50, 2),
    ("Munder", Pes6Position::Wg, 0.678, 0.163, 3),
    ("Tapia", Pes6Position::Cf, 0.87, 0.50, 3),
];

fn palestino_of() -> OptionFile {
    let mut raw = vec![0u8; OF_BYTE_LENGTH];
    let base = CLUB_START_ADDR;
    raw[base..base + 9].copy_from_slice(b"Palestino");
    for i in 0..32 {
        pes6_save::formation::set_slot(&mut raw, 64, i, i as u8);
    }
    let num_base = pes6_save::squad::club_num_base(0);
    let slot_base = pes6_save::squad::club_slot_base(0);
    for i in 0..32 {
        raw[num_base + i] = 0xFF;
    }
    // 11 starters (ids 1..=11) + 3 bench (12..=14), stored in a scrambled order.
    let order: [u16; 14] = [12, 7, 3, 14, 1, 10, 5, 13, 9, 2, 11, 6, 8, 4];
    for (slot, &id) in order.iter().enumerate() {
        let b = id.to_le_bytes();
        raw[slot_base + slot * 2] = b[0];
        raw[slot_base + slot * 2 + 1] = b[1];
        raw[num_base + slot] = (id as u8).saturating_sub(1);
    }
    for id in 1..=14u16 {
        let (name, pos) = if id <= 11 {
            (NAMES[id as usize - 1].0.to_owned(), NAMES[id as usize - 1].1)
        } else {
            (format!("Suplente {id}"), Pes6Position::Cm)
        };
        set_player_name(&mut raw, id, &name);
        pes6_save::player::update_player_bio(
            &mut raw,
            id,
            &PlayerBioUpdate {
                age: Some(25),
                height_cm: Some(178),
                weight_kg: Some(74),
                nationality_id: Some(42),
                left_footed: Some(false),
                reg_pos: Some(pos),
                extra_positions: Vec::new(),
            },
        );
    }
    let _ = CLUB_RECORD_SIZE;
    encrypt_pc_option_file(&mut raw);
    OptionFile::from_encrypted_bytes(raw).expect("synthetic OF loads")
}

#[test]
fn palestino_real_xi_lands_in_exact_places() {
    let mut of = palestino_of();
    let spots: Vec<PitchSpot> = NAMES
        .iter()
        .map(|n| PitchSpot { depth: n.2, side: n.3, usual_line: Some(n.4) })
        .collect();
    let rf = build_real_formation(&spots).unwrap();
    assert_eq!(rf.label(), "4-2-3-1");
    // lineup index i ↔ player id i+1
    let mut starters = [None; 11];
    for k in 0..11 {
        starters[k] = Some(rf.order[k] as u16 + 1);
    }
    assert!(of.write_formation_abc(0, &rf.places));
    assert!(of.write_real_lineup(0, &rf.places, &starters, Some(1)));

    let preview = of.club_lineup_preview(0);
    let at = |name: &str| preview.iter().find(|s| s.name == name).unwrap().clone();
    // each player is in the XI, on his real side and line
    assert_eq!(at("Pérez").slot_index, 0);
    assert!(at("Garguez").slot_index < 11 && at("Garguez").pitch_y > 80, "RB on the right");
    assert!(at("Zúñiga").pitch_y < 24, "LB on the left");
    assert!(at("Alegría").pitch_y > 75 && at("Munder").pitch_y < 30, "wingers on their wings");
    assert!(at("Tapia").pitch_x >= 40, "striker up front");
    assert!(at("Montes").pitch_x < at("Abrigo").pitch_x, "pivot behind the 10");
    for s in preview.iter().filter(|s| s.name.starts_with("Suplente")) {
        assert!(s.slot_index >= 11, "{} must be on the bench", s.name);
    }
    assert!(at("Pérez").is_captain);
}
