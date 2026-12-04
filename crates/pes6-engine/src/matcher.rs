//! Club and player matching between PES 6 Option File records and FotMob live data.

use std::collections::HashMap;

use fl_sources::model::SquadMember;
use fl_sources::team_index::TeamEntry;
use pes6_save::{Pes6Club, Pes6Player, Pes6Position, parse_nation_id};

/// Normalize well-known PES 6 / patch club abbreviations to full canonical names.
fn expand_club_alias(raw: &str) -> String {
    let key = fl_text::fold_text(&raw.replace('-', " "));
    let expanded = match key.as_str() {
        "man utd" | "man united" | "manchester utd" | "man red" => "manchester united",
        "man city" | "man blue" => "manchester city",
        "west midlands village" => "aston villa",
        "london fc" => "chelsea",
        "merseyside red" => "liverpool",
        "merseyside blue" => "everton",
        "west london white" => "fulham",
        "north east london" | "spurs" | "tottenham" => "tottenham hotspur",
        "east london" | "west ham" => "west ham united",
        "tyneside" | "newcastle" => "newcastle united",
        "teesside" => "middlesbrough",
        "south east london reds" => "charlton athletic",
        "lancashire" => "blackburn rovers",
        "lancashire athletic" => "wigan athletic",
        "middlebrook" => "bolton wanderers",
        "pompy" => "portsmouth",
        "berkshire blues" => "reading",
        "south yorkshire" => "sheffield united",
        "hertfordshire" => "watford",
        "wolves" => "wolverhampton wanderers",
        "nottm forest" | "nott forest" => "nottingham forest",
        "brighton" => "brighton and hove albion",
        "sheff utd" | "sheffield utd" => "sheffield united",
        "leeds" => "leeds united",
        "leicester" => "leicester city",
        "psg" | "paris sg" => "paris saint germain",
        "om" | "marseille" => "olympique de marseille",
        "ol" | "lyon" => "olympique lyonnais",
        "inter" | "inter milan" | "inter milano" | "inter de milan" => "inter",
        "ac milan" | "milan" => "milan",
        "juve" | "juventus" => "juventus",
        "napoli" => "napoli",
        "roma" | "as roma" => "roma",
        "lazio" | "ss lazio" => "lazio",
        "club brujas" | "club brujas kv" => "club brugge",
        "sporting lisboa" | "sporting" | "sporting cp" | "sporting lisbon" => "sporting cp",
        "everton de vina del mar" => "everton cd",
        "estudiantes lp" => "estudiantes",
        "estudiantes rio cuarto" => "estudiantes de rio cuarto",
        "gimnasia y esgrima lp" => "gimnasia lp",
        "tigre tbd" => "tigre",
        "villareal" => "villarreal",
        "rc deportivo" => "deportivo la coruna",
        "real racing club" => "racing santander",
        "univesidad catolica" => "universidad catolica",
        "liga de quito" | "ldu quito" => "ldu de quito",
        "club olimpia" => "olimpia",
        "america" => "club america",
        "barcelona sporting club" => "barcelona sc",
        "provincial curico unido" => "curico unido",
        "san luis de quillota" => "san luis",
        "rangers de talca" => "rangers",
        "trasandino de los andes" => "trasandino",
        "atletico" | "atletico madrid" | "atl madrid" => "atletico madrid",
        "athletic" | "athletic bilbao" | "ath bilbao" => "athletic club",
        "real sociedad" | "r sociedad" => "real sociedad",
        "real betis" | "betis" => "real betis",
        "bayern" | "bayern munich" | "bayern munchen" => "bayern munchen",
        "dortmund" | "bvb" | "borussia dortmund" => "borussia dortmund",
        "leverkusen" | "bayer leverkusen" => "bayer leverkusen",
        "rb leipzig" | "leipzig" => "rb leipzig",
        "gladbach" | "m gladbach" => "borussia monchengladbach",
        "frankfurt" | "eintracht" => "eintracht frankfurt",
        "porto" | "fc porto" => "fc porto",
        "benfica" | "sl benfica" => "benfica",
        "ajax" | "afc ajax" => "ajax",
        "psv" | "psv eindhoven" => "psv eindhoven",
        "feyenoord" => "feyenoord",
        "boca" | "boca jrs" | "boca juniors" => "boca juniors",
        "river" | "river plate" => "river plate",
        "flamengo" | "cr flamengo" => "flamengo",
        "palmeiras" | "se palmeiras" => "palmeiras",
        "sao paulo" | "sao paulo fc" => "sao paulo",
        "corinthians" => "corinthians",
        "inter miami" => "inter miami cf",
        "al nassr" => "al nassr fc",
        "al hilal" => "al hilal",
        "atletico mineiro" => "atletico mg",
        "junior barranquilla" => "junior",
        "independiente santa fe" => "santa fe",
        "central cordoba" => "central cordoba de santiago",
        "santiago morning" => "santiago morning",
        other => other,
    };
    fl_text::clean_club_name(expanded)
}

/// Deeper club core normalizer that strips South American & European prefixes/suffixes
/// ("Deportes", "Club Atletico", "EC", "CD", "de Arica", "De Santiago", etc.)
/// so minor naming differences between PES 6 patches and FotMob match cleanly.
pub(crate) fn normalize_club_core(raw: &str) -> String {
    let base = fl_text::fold_text(&raw.replace('-', " "));
    let prefixes = [
        "club social y deportivo ",
        "club atletico ",
        "club deportivo ",
        "esporte clube ",
        "deportes ",
        "deportivo ",
        "provincial ",
        "club ",
        "ec ",
        "se ",
        "cr ",
        "cd ",
        "ca ",
        "cs ",
        "sc ",
        "fc ",
        "cf ",
        "ud ",
        "rcd ",
        "rc ",
        "sd ",
        "fk ",
        "sk ",
        "sl ",
        "ac ",
        "as ",
        "ss ",
        "afc ",
    ];
    let suffixes = [
        " de vina del mar",
        " de los andes",
        " de santiago",
        " de quillota",
        " de arica",
        " de talca",
        " barranquilla",
        " fc",
        " cf",
        " sc",
        " cd",
        " ec",
        " kv",
        " sk",
        " fk",
        " sp",
        " lp",
    ];
    let mut s = base;
    loop {
        let before = s.clone();
        for p in prefixes {
            if let Some(rest) = s.strip_prefix(p) {
                if rest.trim().len() >= 4 {
                    s = rest.trim().to_owned();
                }
            }
        }
        for suf in suffixes {
            if let Some(rest) = s.strip_suffix(suf) {
                if rest.trim().len() >= 4 {
                    s = rest.trim().to_owned();
                }
            }
        }
        if s == before {
            break;
        }
    }
    fl_text::clean_club_name(&s)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClubMatchKind {
    /// Direct exact cleaned-name match (no alias, no prefix/suffix stripping, no fuzzy).
    Exact,
    /// Matched via explicit alias or `normalize_club_core` prefix/suffix stripping.
    Normalized,
    /// Matched via fuzzy string similarity.
    Fuzzy,
}

#[derive(Debug, Clone)]
pub struct MatchedClub {
    pub pes6_club: Pes6Club,
    pub fotmob_id: i64,
    pub fotmob_name: String,
    pub score: f64,
    pub match_kind: ClubMatchKind,
}

impl MatchedClub {
    pub fn needs_review(&self) -> bool {
        !matches!(self.match_kind, ClubMatchKind::Exact)
    }
}

/// Match PES 6 clubs (up to 140) against the FotMob club catalog.
pub fn match_clubs(clubs: &[Pes6Club], catalog: &[TeamEntry]) -> Vec<MatchedClub> {
    // Pre-clean senior FotMob catalog entries with both standard clean name and deep core name
    let cleaned_catalog: Vec<(&TeamEntry, String, String)> = catalog
        .iter()
        .filter(|e| !fl_text::has_non_senior_marker(&e.name))
        .map(|e| {
            let clean = fl_text::clean_club_name(&e.name);
            let core = normalize_club_core(&e.name);
            (e, clean, core)
        })
        .collect();

    // Fast exact lookup maps
    let mut exact_map: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut core_map: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, (_, clean, core)) in cleaned_catalog.iter().enumerate() {
        if !clean.is_empty() {
            exact_map.entry(clean.as_str()).or_default().push(idx);
        }
        if !core.is_empty() {
            core_map.entry(core.as_str()).or_default().push(idx);
        }
    }

    let mut matched = Vec::new();
    let mut used_fotmob_ids = std::collections::HashSet::new();

    for club in clubs {
        let raw_name = club.name.trim();
        if raw_name.is_empty()
            || raw_name.eq_ignore_ascii_case("empty")
            || raw_name.starts_with("Team ")
            || raw_name.starts_with("Edited ")
            || raw_name.starts_with("WE United")
            || raw_name.starts_with("PES United")
        {
            continue;
        }
        let direct_clean = fl_text::clean_club_name(&raw_name.replace('-', " "));
        let target_clean = expand_club_alias(raw_name);
        let used_alias = target_clean != direct_clean;
        let target_core = normalize_club_core(raw_name);
        if target_clean.len() < 3 && target_core.len() < 3 {
            continue;
        }

        // 1. Exact cleaned name match (prefer lowest FotMob ID = oldest/primary top-flight club)
        if let Some(indices) = exact_map.get(target_clean.as_str()) {
            if let Some(&best_i) = indices
                .iter()
                .filter(|&&i| !used_fotmob_ids.contains(&cleaned_catalog[i].0.fotmob_id))
                .min_by_key(|&&i| cleaned_catalog[i].0.fotmob_id)
            {
                let entry = cleaned_catalog[best_i].0;
                used_fotmob_ids.insert(entry.fotmob_id);
                matched.push(MatchedClub {
                    pes6_club: club.clone(),
                    fotmob_id: entry.fotmob_id,
                    fotmob_name: entry.name.clone(),
                    score: 100.0,
                    match_kind: if used_alias {
                        ClubMatchKind::Normalized
                    } else {
                        ClubMatchKind::Exact
                    },
                });
                continue;
            }
        }

        // 2. Exact deep core name match (e.g., "Deportes La Serena" == "La Serena",
        //    "Peñarol" == "Club Atletico Penarol", "EC Bahia" == "Bahia")
        if let Some(indices) = core_map
            .get(target_core.as_str())
            .or_else(|| core_map.get(target_clean.as_str()))
        {
            if let Some(&best_i) = indices
                .iter()
                .filter(|&&i| !used_fotmob_ids.contains(&cleaned_catalog[i].0.fotmob_id))
                .min_by_key(|&&i| cleaned_catalog[i].0.fotmob_id)
            {
                let entry = cleaned_catalog[best_i].0;
                used_fotmob_ids.insert(entry.fotmob_id);
                matched.push(MatchedClub {
                    pes6_club: club.clone(),
                    fotmob_id: entry.fotmob_id,
                    fotmob_name: entry.name.clone(),
                    score: 98.0,
                    match_kind: ClubMatchKind::Normalized,
                });
                continue;
            }
        }

        // 3. Fuzzy match on both cleaned and core names (balanced threshold >= 84.0)
        let mut best: Option<(usize, f64)> = None;
        for (idx, (entry, clean, core)) in cleaned_catalog.iter().enumerate() {
            if clean.is_empty() || used_fotmob_ids.contains(&entry.fotmob_id) {
                continue;
            }
            if core.len().abs_diff(target_core.len()) > 18 {
                continue;
            }
            let r1 = fl_text::fuzz::ratio(&target_clean, clean);
            let t1 = fl_text::fuzz::token_set_ratio(&target_clean, clean);
            let r2 = fl_text::fuzz::ratio(&target_core, core);
            let t2 = fl_text::fuzz::token_set_ratio(&target_core, core);
            let score = (r1 * 0.45 + t1 * 0.55).max(r2 * 0.45 + t2 * 0.55);
            if score >= 84.0 {
                let is_better = match best {
                    None => true,
                    Some((prev_idx, prev_score)) => {
                        score > prev_score + 0.5
                            || ((score - prev_score).abs() <= 0.5
                                && entry.fotmob_id < cleaned_catalog[prev_idx].0.fotmob_id)
                    }
                };
                if is_better {
                    best = Some((idx, score));
                }
            }
        }

        if let Some((best_i, score)) = best {
            let entry = cleaned_catalog[best_i].0;
            used_fotmob_ids.insert(entry.fotmob_id);
            matched.push(MatchedClub {
                pes6_club: club.clone(),
                fotmob_id: entry.fotmob_id,
                fotmob_name: entry.name.clone(),
                score,
                match_kind: ClubMatchKind::Fuzzy,
            });
        }
    }

    matched
}

/// Folded name for matching: accents/case folded and abbreviation dots dropped, so the
/// Option File's short names ("M. Olivera", "W. Aguerre", "Seba Britos") line up with the
/// sources' full names (`"m olivera"`, `"w aguerre"`).
pub fn match_key(name: &str) -> String {
    fl_text::fold_text(name)
        .replace(['.', ','], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Pre-indexed player table for O(1) exact/surname lookup + prefix-bucketed fuzzy fallback.
pub struct PlayerIndex {
    pub players: Vec<IndexedPlayer>,
    by_exact: HashMap<String, Vec<usize>>,
    by_surname: HashMap<String, Vec<usize>>,
    by_prefix: HashMap<String, Vec<usize>>,
}

pub struct IndexedPlayer {
    pub player: Pes6Player,
    pub folded_name: String,
    pub folded_shirt: String,
    pub surname: String,
    pub initial: Option<char>,
    pub club_idx: Option<usize>,
}

impl PlayerIndex {
    pub fn build(players: Vec<Pes6Player>, player_clubs: &HashMap<u16, usize>) -> Self {
        let indexed: Vec<IndexedPlayer> = players
            .into_iter()
            .filter(|p| !p.is_unused_slot())
            .map(|p| {
                let folded_name = match_key(&p.name);
                let folded_shirt = match_key(&p.shirt_name);
                let tokens: Vec<&str> = folded_name.split_whitespace().collect();
                let surname = tokens.last().copied().unwrap_or("").to_owned();
                let initial = tokens.first().and_then(|t| t.chars().next());
                let club_idx = player_clubs.get(&p.id).copied();
                IndexedPlayer {
                    player: p,
                    folded_name,
                    folded_shirt,
                    surname,
                    initial,
                    club_idx,
                }
            })
            .collect();

        let mut by_exact: HashMap<String, Vec<usize>> = HashMap::with_capacity(indexed.len());
        let mut by_surname: HashMap<String, Vec<usize>> = HashMap::with_capacity(indexed.len());
        let mut by_prefix: HashMap<String, Vec<usize>> = HashMap::with_capacity(indexed.len());
        for (idx, item) in indexed.iter().enumerate() {
            by_exact.entry(item.folded_name.clone()).or_default().push(idx);
            if !item.surname.is_empty() {
                by_surname.entry(item.surname.clone()).or_default().push(idx);
                let pfx: String = item.surname.chars().take(3).collect();
                if pfx.len() >= 2 {
                    by_prefix.entry(pfx).or_default().push(idx);
                }
            }
        }
        Self {
            players: indexed,
            by_exact,
            by_surname,
            by_prefix,
        }
    }

    fn score_candidate(
        item: &IndexedPlayer,
        target_folded: &str,
        tokens: &[&str],
        target_first: &str,
        target_surname: &str,
        target_initial: Option<char>,
        target_is_initial: bool,
        target_nat: Option<u8>,
        target_pos: Option<Pes6Position>,
        member: &SquadMember,
        target_club_idx: usize,
    ) -> Option<f64> {
        let item_tokens: Vec<&str> = item.folded_name.split_whitespace().collect();
        let item_first = item_tokens.first().copied().unwrap_or("");
        let item_is_initial = item_tokens.len() >= 2 && item_first.len() == 1;

        let name_score = if item.folded_name == target_folded {
            100.0
        } else if !target_surname.is_empty() && item.surname == target_surname {
            if tokens.len() >= 2 && item_tokens.len() >= 2 {
                let (short, long) = if item_first.len() <= target_first.len() {
                    (item_first, target_first)
                } else {
                    (target_first, item_first)
                };
                if item_first == target_first {
                    99.0
                } else if (item_is_initial || target_is_initial) && item.initial == target_initial {
                    94.0
                } else if short.len() >= 3 && long.starts_with(short) {
                    // nickname / short form: "Maxi" Olivera = "Maximiliano", "Seba" Britos =
                    // "Sebastián", "Leo" Fernández = "Leonardo"
                    96.0
                } else {
                    return None;
                }
            } else if item_tokens.len() == 1 && item.folded_name == target_surname && tokens.len() >= 2
            {
                82.0
            } else {
                return None;
            }
        } else if item_tokens.len() == 1 && tokens.len() >= 2 {
            return None;
        } else {
            let r = fl_text::fuzz::token_sort_ratio(target_folded, &item.folded_name);
            if r < 86.0 {
                return None;
            }
            r
        };

        let mut score = name_score;
        if item.club_idx == Some(target_club_idx) {
            score += 18.0;
        }
        if let Some(nat) = target_nat {
            if item.player.nationality_id == nat {
                score += 10.0;
            } else if name_score < 95.0 {
                score -= 6.0;
            }
        }
        if member.age >= 15 && member.age <= 46 {
            let age_diff = item.player.age.abs_diff(member.age as u8);
            if age_diff <= 1 {
                score += 8.0;
            } else if age_diff <= 3 {
                score += 3.0;
            } else if age_diff >= 7 && name_score < 98.0 {
                score -= 12.0;
            }
        }
        if let Some(pos) = target_pos {
            if pos.is_goalkeeper() != item.player.reg_pos.is_goalkeeper() {
                score -= 35.0;
            } else if item.player.positions.contains(&pos) {
                score += 6.0;
            }
        }

        (score >= 94.0).then_some(score)
    }

    /// Match a FotMob `SquadMember` to the best PES 6 player ID (if confident).
    /// Fast path checks O(1) exact name and surname buckets before falling back to fuzzy scan.
    pub fn match_member(
        &self,
        member: &SquadMember,
        target_club_idx: usize,
        already_claimed: &std::collections::HashSet<u16>,
    ) -> Option<u16> {
        let target_folded = match_key(&member.player_name);
        if target_folded.len() < 2 {
            return None;
        }
        let tokens: Vec<&str> = target_folded.split_whitespace().collect();
        let target_first = tokens.first().copied().unwrap_or("");
        let target_surname = tokens.last().copied().unwrap_or("");
        let target_initial = target_first.chars().next();
        let target_is_initial = tokens.len() >= 2 && target_first.len() == 1;
        let target_nat = parse_nation_id(&member.nationality);
        let target_pos = Pes6Position::from_modern_label(&member.position);

        let mut best: Option<(u16, f64)> = None;

        // 1. O(1) fast path: exact folded name + surname bucket
        let mut fast_checked = false;
        for bucket in [
            self.by_exact.get(&target_folded),
            self.by_surname.get(target_surname),
        ]
        .into_iter()
        .flatten()
        {
            fast_checked = true;
            for &idx in bucket {
                let item = &self.players[idx];
                if already_claimed.contains(&item.player.id) {
                    continue;
                }
                if let Some(score) = Self::score_candidate(
                    item,
                    &target_folded,
                    &tokens,
                    target_first,
                    target_surname,
                    target_initial,
                    target_is_initial,
                    target_nat,
                    target_pos,
                    member,
                    target_club_idx,
                ) {
                    if best.is_none_or(|(_, prev)| score > prev) {
                        best = Some((item.player.id, score));
                    }
                }
            }
        }
        if best.is_some() {
            return best.map(|(id, _)| id);
        }

        // 2. Prefix-bucketed fuzzy fallback (~20-50 candidates instead of scanning all 5,000 players)
        let _ = fast_checked;
        let target_len = target_folded.len();
        let surname_pfx: String = target_surname.chars().take(3).collect();
        if let Some(candidates) = self.by_prefix.get(&surname_pfx) {
            for &idx in candidates {
                let item = &self.players[idx];
                if already_claimed.contains(&item.player.id) {
                    continue;
                }
                if item.folded_name.len().abs_diff(target_len) > 8 {
                    continue;
                }
                if let Some(score) = Self::score_candidate(
                    item,
                    &target_folded,
                    &tokens,
                    target_first,
                    target_surname,
                    target_initial,
                    target_is_initial,
                    target_nat,
                    target_pos,
                    member,
                    target_club_idx,
                ) {
                    if best.is_none_or(|(_, prev)| score > prev) {
                        best = Some((item.player.id, score));
                    }
                }
            }
        }

        best.map(|(id, _)| id)
    }
}

#[cfg(test)]
mod short_name_tests {
    use super::*;
    use fl_sources::model::SquadMember;
    use pes6_save::Pes6Player;

    fn player(id: u16, name: &str, age: u8) -> Pes6Player {
        Pes6Player {
            id,
            name: name.to_owned(),
            shirt_name: String::new(),
            age,
            height_cm: 180,
            weight_kg: 75,
            nationality_id: 0,
            nationality: String::new(),
            left_footed: false,
            reg_pos: pes6_save::Pes6Position::Cm,
            positions: Vec::new(),
            overall: 70,
        }
    }

    fn member(name: &str, age: u32) -> SquadMember {
        SquadMember {
            player_name: name.to_owned(),
            age,
            ..SquadMember::default()
        }
    }

    #[test]
    fn short_names_and_nicknames_match_full_names() {
        // Peñarol in the user's Option File (4-dic-2026)
        let players = vec![
            player(10, "M. Olivera", 33),
            player(11, "W. Aguerre", 32),
            player(12, "Seba Britos", 37),
            player(13, "Leo Fernández", 27),
            player(14, "N. Fernández", 26),
            player(15, "L. Umpiérrez", 23),
        ];
        let clubs: HashMap<u16, usize> = players.iter().map(|p| (p.id, 5)).collect();
        let idx = PlayerIndex::build(players, &clubs);
        let none = std::collections::HashSet::new();
        let m = |n: &str, a: u32| idx.match_member(&member(n, a), 5, &none);
        assert_eq!(m("Maximiliano Olivera", 33), Some(10));
        assert_eq!(m("Washington Aguerre", 32), Some(11));
        assert_eq!(m("Sebastián Britos", 37), Some(12));
        assert_eq!(m("Leonardo Fernández", 27), Some(13));
        assert_eq!(m("Nicolás Fernández", 26), Some(14));
        assert_eq!(m("Leandro Umpiérrez", 23), Some(15));
        assert_eq!(m("Lucas Hernández", 30), None);
    }
}
