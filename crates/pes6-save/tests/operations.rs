use pes6_save::club::{CLUB_RECORD_SIZE, CLUB_START_ADDR};
use pes6_save::constants::OF_BYTE_LENGTH;
use pes6_save::crypto::encrypt_pc_option_file;
use pes6_save::player::{NewPlayerSpec, Pes6Position, PlayerBioUpdate, set_player_name};
use pes6_save::OptionFile;

fn make_synthetic_of() -> OptionFile {
    let mut raw = vec![0u8; OF_BYTE_LENGTH];
    // Write two club names: Club 0 = "Real Madrid", Club 1 = "FC Barcelona"
    let write_club = |buf: &mut [u8], idx: usize, name: &str| {
        let base = CLUB_START_ADDR + idx * CLUB_RECORD_SIZE;
        buf[base..base + name.len()].copy_from_slice(name.as_bytes());
    };
    write_club(&mut raw, 0, "Real Madrid");
    write_club(&mut raw, 1, "FC Barcelona");

    // Initialize identity formation slot mappings (0..32) for club 0 and 1
    for c in 0..2 {
        let form_sq = 64 + c;
        for i in 0..32 {
            pes6_save::formation::set_slot(&mut raw, form_sq, i, i as u8);
        }
        // Clear shirt numbers to 0xFF
        let num_base = pes6_save::squad::club_num_base(c);
        for i in 0..32 {
            raw[num_base + i] = 0xFF;
        }
    }

    // Create 12 named players in standard slots 1..=12
    for id in 1..=12u16 {
        set_player_name(&mut raw, id, &format!("Player {id}"));
        let pos = if id == 1 {
            Pes6Position::Gk
        } else if id <= 5 {
            Pes6Position::Cb
        } else if id <= 9 {
            Pes6Position::Cm
        } else {
            Pes6Position::Cf
        };
        pes6_save::player::update_player_bio(
            &mut raw,
            id,
            &PlayerBioUpdate {
                age: Some(24),
                height_cm: Some(180),
                weight_kg: Some(75),
                nationality_id: Some(26), // Spain
                left_footed: Some(false),
                reg_pos: Some(pos),
                extra_positions: Vec::new(),
            },
        );
    }

    encrypt_pc_option_file(&mut raw);
    OptionFile::from_encrypted_bytes(raw).expect("synthetic OF loads")
}

#[test]
fn end_to_end_transfers_creation_formation_and_save_roundtrip() {
    let mut of = make_synthetic_of();
    assert_eq!(of.clubs()[0].name, "Real Madrid");
    assert_eq!(of.clubs()[1].name, "FC Barcelona");

    // Register 11 players in Real Madrid
    for id in 1..=11u16 {
        assert!(of.transfer_player(id, 0, Some(id as u8)));
    }
    assert_eq!(of.club_squad(0).len(), 11);

    // Transfer player 11 to Barcelona with shirt #10
    assert!(of.transfer_player(11, 1, Some(10)));
    assert_eq!(of.club_squad(0).len(), 10);
    assert_eq!(of.club_squad(1).len(), 1);
    assert_eq!(of.club_squad(1)[0].shirt_number, Some(10));

    // Create a brand-new player in a free slot and register into Real Madrid
    let new_id = of
        .create_player(&NewPlayerSpec {
            full_name: "Lamine Yamal".to_owned(),
            age: 18,
            height_cm: 180,
            weight_kg: 72,
            nationality_id: 26, // Spain
            left_footed: true,
            reg_pos: Pes6Position::Wg,
            extra_positions: vec![Pes6Position::Sm],
            target_overall: 84,
        })
        .expect("free slot available");

    let created = of.player(new_id).expect("created player readable");
    assert_eq!(created.name, "Lamine Yamal");
    assert_eq!(created.age, 18);
    assert_eq!(created.nationality, "Spain");
    assert!(created.left_footed);
    assert_eq!(created.reg_pos, Pes6Position::Wg);
    assert!(created.overall >= 75);

    assert!(of.transfer_player(new_id, 0, Some(19)));
    assert_eq!(of.club_squad(0).len(), 11);

    // Apply 4-3-3 and optimize Starting XI + set captain
    assert!(of.apply_formation(0, "4-3-3"));
    assert!(of.optimize_lineup(0, Some(new_id)));

    // Save to temp file, reload, and verify checksums + state persisted
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("KONAMI-WIN32PES6OPT");
    of.save(&path).expect("save succeeds");

    let reloaded = OptionFile::load(&path).expect("reloaded OF passes checksums");
    reloaded.validate().expect("reloaded OF passes validation");
    let p_reloaded = reloaded.player(new_id).unwrap();
    assert_eq!(p_reloaded.name, "Lamine Yamal");
    assert_eq!(reloaded.find_player_club(new_id), Some(0));
}
