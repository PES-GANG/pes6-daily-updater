//! Cross-source consensus of a club's recent located lineups.
//!
//! Every source (FotMob, Transfermarkt, SofaScore, …) hands in its last matches as
//! [`RealLineup`]s in one shared shape: formation plus every starter's `depth`/`side`
//! on the pitch. This module
//!
//! 1. pairs the same match across sources (same day ± 1, or ≥ 8 shared starters when
//!    a source gives no date), never two lineups of one source in the same match;
//! 2. pairs the same player across sources (folded names, token-set similarity, initials that must fit,
//!    one-to-one, best pair first: "B. Brereton" = "Ben Brereton Díaz");
//! 3. votes, weighting each source by its reliability ([`source_weight`]):
//!    * formation: weighted majority, ties to the most reliable source;
//!    * Starting XI: weighted majority of the sources that have the match;
//!    * location: weighted mean (measured pitch drawings count double), except
//!      when two sources put a player far apart (> [`DISPUTE_DISTANCE`]): then the
//!      most reliable measured location wins and the player is reported as disputed;
//! 4. picks the club's usual formation over the matches and returns the reference
//!    XI (last match played with it) and the latest XI, like a single source did.
//!
//! Sources that derive locations from formation + lineup order (SofaScore) may list
//! each line right-to-left or left-to-right; when the same match has a measured
//! lineup, the derived one is mirrored if that fits the measured sides better.

use crate::model::{LineupSpot, RealLineup};

/// Two locations farther apart than this (pitch units, 0–1 per axis) are a
/// disagreement, not noise: e.g. right back vs left winger.
pub const DISPUTE_DISTANCE: f32 = 0.35;

/// Minimum shared starters to treat two undated lineups as the same match.
const SAME_MATCH_OVERLAP: usize = 8;

/// Minimum name similarity (0–100) to treat two names as the same player.
const SAME_PLAYER_SCORE: f64 = 75.0;

/// Reliability of a source (higher wins ties and weighs more in votes).
pub fn source_weight(source: &str) -> f32 {
    match source.to_ascii_lowercase().as_str() {
        "fotmob" => 1.0,
        "transfermarkt" => 0.9,
        "api-football" => 0.85,
        "sofascore" => 0.8,
        "flashscore" => 0.7,
        _ => 0.6,
    }
}

/// Consensus of one match.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchConsensus {
    pub lineup: RealLineup,
    /// Sources that had this match, most reliable first.
    pub sources: Vec<String>,
    /// Starters whose location (or presence in the XI) the sources disagree on.
    pub disputed: Vec<String>,
}

/// Consensus of one club over its recent matches (newest first).
#[derive(Debug, Clone, PartialEq)]
pub struct ClubConsensus {
    /// Usual formation over the matches (ties → most recent).
    pub formation: Option<String>,
    /// Last match played with the usual formation.
    pub reference: Option<RealLineup>,
    /// Most recent match.
    pub latest: Option<RealLineup>,
    pub matches: Vec<MatchConsensus>,
}

impl ClubConsensus {
    /// The consensus behind [`Self::reference`].
    pub fn reference_match(&self) -> Option<&MatchConsensus> {
        let reference = self.reference.as_ref()?;
        self.matches.iter().find(|m| &m.lineup == reference)
    }

    /// Every source that contributed at least one match, most reliable first.
    pub fn sources(&self) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for m in &self.matches {
            for s in &m.sources {
                if !all.contains(s) {
                    all.push(s.clone());
                }
            }
        }
        all.sort_by(|a, b| source_weight(b).total_cmp(&source_weight(a)));
        all
    }

    /// One line for the run report, e.g.
    /// `4-2-3-1 · FotMob+SofaScore coinciden en 3/5 partidos · 1 jugador en duda (Pérez)`.
    pub fn summary(&self) -> String {
        let formation = self.formation.as_deref().unwrap_or("sin formación");
        let total = self.matches.len();
        let shared = self.matches.iter().filter(|m| m.sources.len() >= 2).count();
        let sources = self.sources().join("+");
        let mut line = if shared > 0 {
            format!("{formation} · {sources} coinciden en {shared}/{total} partido(s)")
        } else {
            format!("{formation} · solo {sources} ({total} partido(s), sin confirmar)")
        };
        if let Some(reference) = self.reference_match() {
            match reference.disputed.len() {
                0 => {}
                1 => line.push_str(&format!(" · 1 jugador en duda ({})", reference.disputed[0])),
                n => line.push_str(&format!(
                    " · {n} jugadores en duda ({})",
                    reference.disputed.join(", ")
                )),
            }
        }
        line
    }
}

fn name_key(name: &str) -> String {
    fl_text::fold_text(name)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Name similarity 0–100 (0 when they are clearly different people).
fn player_score(a: &str, b: &str) -> f64 {
    let (ka, kb) = (name_key(a), name_key(b));
    if ka.is_empty() || kb.is_empty() {
        return 0.0;
    }
    if ka == kb {
        return 100.0;
    }
    // Initials must fit: "Diaz L." is Lucas Díaz, never Gonzalo Díaz.
    let initials_fit = |short: &str, long: &str| {
        short
            .split(' ')
            .filter(|t| t.chars().count() == 1)
            .all(|i| long.split(' ').any(|t| t.chars().count() > 1 && t.starts_with(i)))
    };
    if !initials_fit(&ka, &kb) || !initials_fit(&kb, &ka) {
        return 0.0;
    }
    let shares_token = ka
        .split(' ')
        .any(|t| t.chars().count() >= 3 && kb.split(' ').any(|u| u == t));
    if shares_token {
        fl_text::fuzz::token_set_ratio(&ka, &kb)
    } else {
        // Spelling variants with no identical token ("Yañez" / "Yanes"): strict.
        let r = fl_text::fuzz::ratio(&ka, &kb);
        if r >= 88.0 { r } else { 0.0 }
    }
}

/// One-to-one player pairs `(index in a, index in b)`, best similarity first.
fn pair_players(a: &[LineupSpot], b: &[LineupSpot]) -> Vec<(usize, usize)> {
    let mut scored: Vec<(f64, usize, usize)> = Vec::new();
    for (i, pa) in a.iter().enumerate() {
        for (j, pb) in b.iter().enumerate() {
            let s = player_score(&pa.name, &pb.name);
            if s >= SAME_PLAYER_SCORE {
                scored.push((s, i, j));
            }
        }
    }
    scored.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
    let (mut used_a, mut used_b) = (vec![false; a.len()], vec![false; b.len()]);
    let mut pairs = Vec::new();
    for (_, i, j) in scored {
        if !used_a[i] && !used_b[j] {
            used_a[i] = true;
            used_b[j] = true;
            pairs.push((i, j));
        }
    }
    pairs
}

/// Minimum starters of a found team that must be in the club's squad to accept the
/// team (homonyms: Recoleta of Chile vs Recoleta of Paraguay).
pub const SQUAD_CHECK_MIN: usize = 5;

/// Best number of starters, over `lineups`, that are in `squad` (player names).
pub fn squad_overlap(lineups: &[RealLineup], squad: &[String]) -> usize {
    lineups
        .iter()
        .map(|l| {
            l.players
                .iter()
                .filter(|p| squad.iter().any(|n| player_score(&p.name, n) >= SAME_PLAYER_SCORE))
                .count()
        })
        .max()
        .unwrap_or(0)
}

/// Whether a team found by name is really the club: at least [`SQUAD_CHECK_MIN`]
/// starters of one of its lineups are in the squad. An unknown squad accepts; a team
/// with no lineups never does (nothing confirms it: a homonym with no data would win).
pub fn lineups_fit_squad(lineups: &[RealLineup], squad: &[String]) -> bool {
    !lineups.is_empty() && (squad.is_empty() || squad_overlap(lineups, squad) >= SQUAD_CHECK_MIN)
}

fn same_match(a: &RealLineup, b: &RealLineup) -> bool {
    match (a.match_date, b.match_date) {
        (Some(da), Some(db)) => (da - db).num_days().abs() <= 1,
        _ => pair_players(&a.players, &b.players).len() >= SAME_MATCH_OVERLAP,
    }
}

fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// Mirror a derived lineup's sides when that fits a measured lineup of the same
/// match better (the source lists its lines in the other direction).
fn orient_to(derived: &mut RealLineup, measured: &RealLineup) {
    let pairs = pair_players(&derived.players, &measured.players);
    if pairs.len() < 4 {
        return;
    }
    let (mut straight, mut mirrored) = (0.0f32, 0.0f32);
    for &(i, j) in &pairs {
        let d = derived.players[i].side;
        let m = measured.players[j].side;
        straight += (d - m).abs();
        mirrored += ((1.0 - d) - m).abs();
    }
    if mirrored + 0.25 < straight {
        for p in &mut derived.players {
            p.side = 1.0 - p.side;
        }
    }
}

/// A player seen by several sources in one match.
struct Seen {
    /// `(source index in the group, player index in that lineup)`.
    entries: Vec<(usize, usize)>,
}

/// Consensus of one match from the lineups of different sources.
fn reconcile_match(mut group: Vec<RealLineup>) -> MatchConsensus {
    group.sort_by(|a, b| {
        b.measured
            .cmp(&a.measured)
            .then(source_weight(&b.source).total_cmp(&source_weight(&a.source)))
    });
    // Orient derived lineups against the best measured one.
    if let Some(anchor) = group.iter().position(|l| l.measured) {
        let anchor_lineup = group[anchor].clone();
        for l in group.iter_mut().filter(|l| !l.measured) {
            orient_to(l, &anchor_lineup);
        }
    }
    // Most reliable source first (measured beats derived at equal weight).
    group.sort_by(|a, b| {
        source_weight(&b.source)
            .total_cmp(&source_weight(&a.source))
            .then(b.measured.cmp(&a.measured))
    });
    let sources: Vec<String> = group.iter().map(|l| l.source.clone()).collect();
    if group.len() == 1 {
        let lineup = group.pop().expect("one lineup");
        return MatchConsensus {
            lineup,
            sources,
            disputed: Vec::new(),
        };
    }

    // Cluster players: start from the top source, attach the others one-to-one.
    let mut seen: Vec<Seen> = group[0]
        .players
        .iter()
        .enumerate()
        .map(|(p, _)| Seen {
            entries: vec![(0, p)],
        })
        .collect();
    for s in 1..group.len() {
        let representatives: Vec<LineupSpot> = seen
            .iter()
            .map(|c| {
                let (gs, gp) = c.entries[0];
                group[gs].players[gp].clone()
            })
            .collect();
        let pairs = pair_players(&representatives, &group[s].players);
        let mut matched = vec![false; group[s].players.len()];
        for (c, p) in pairs {
            seen[c].entries.push((s, p));
            matched[p] = true;
        }
        for (p, was_matched) in matched.into_iter().enumerate() {
            if !was_matched {
                seen.push(Seen {
                    entries: vec![(s, p)],
                });
            }
        }
    }

    // Starting XI: weighted votes; ties → the most reliable source that has him.
    let votes = |c: &Seen| -> f32 { c.entries.iter().map(|&(s, _)| source_weight(&group[s].source)).sum() };
    let best_source = |c: &Seen| -> usize { c.entries.iter().map(|&(s, _)| s).min().unwrap_or(usize::MAX) };
    let mut order: Vec<usize> = (0..seen.len()).collect();
    order.sort_by(|&x, &y| {
        votes(&seen[y])
            .total_cmp(&votes(&seen[x]))
            .then(best_source(&seen[x]).cmp(&best_source(&seen[y])))
    });
    let total_weight: f32 = group.iter().map(|l| source_weight(&l.source)).sum();
    let mut disputed: Vec<String> = Vec::new();
    let mut players: Vec<LineupSpot> = Vec::new();
    for &c in order.iter().take(11) {
        let cluster = &seen[c];
        let (top_s, top_p) = *cluster.entries.iter().min_by_key(|e| e.0).expect("non-empty");
        let mut spot = group[top_s].players[top_p].clone();
        // Location: weighted mean, unless two sources are far apart.
        let located: Vec<((f32, f32), f32, bool)> = cluster
            .entries
            .iter()
            .map(|&(s, p)| {
                let l = &group[s];
                let pl = &l.players[p];
                let w = source_weight(&l.source) * if l.measured { 2.0 } else { 1.0 };
                ((pl.depth, pl.side), w, l.measured)
            })
            .collect();
        let far_apart = located
            .iter()
            .any(|a| located.iter().any(|b| distance(a.0, b.0) > DISPUTE_DISTANCE));
        if far_apart {
            let pick = located
                .iter()
                .filter(|l| l.2)
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .or_else(|| located.iter().max_by(|a, b| a.1.total_cmp(&b.1)))
                .expect("non-empty");
            spot.depth = pick.0.0;
            spot.side = pick.0.1;
            disputed.push(spot.name.clone());
        } else {
            let w: f32 = located.iter().map(|l| l.1).sum();
            spot.depth = located.iter().map(|l| l.0.0 * l.1).sum::<f32>() / w;
            spot.side = located.iter().map(|l| l.0.1 * l.1).sum::<f32>() / w;
        }
        // In the XI by fewer than half of the sources' weight: not confirmed.
        if votes(cluster) * 2.0 < total_weight && !disputed.contains(&spot.name) {
            disputed.push(spot.name.clone());
        }
        spot.usual_line = cluster
            .entries
            .iter()
            .find_map(|&(s, p)| group[s].players[p].usual_line);
        spot.captain = cluster.entries.iter().any(|&(s, p)| group[s].players[p].captain);
        spot.source_id = cluster
            .entries
            .iter()
            .find_map(|&(s, p)| group[s].players[p].source_id);
        players.push(spot);
    }

    // Sanity: 11 players and, when known, exactly one goalkeeper. Otherwise trust
    // the most reliable source as it is.
    let keepers = players.iter().filter(|p| p.usual_line == Some(0)).count();
    let known_lines = players.iter().filter(|p| p.usual_line.is_some()).count();
    if players.len() != 11 || (known_lines >= 10 && keepers != 1) {
        let mut lineup = group[0].clone();
        lineup.source = sources.join("+");
        return MatchConsensus {
            lineup,
            sources,
            disputed: Vec::new(),
        };
    }

    // Formation: weighted vote, ties → most reliable source (first in `group`).
    let mut forms: Vec<(String, f32, usize)> = Vec::new();
    for (i, l) in group.iter().enumerate() {
        let Some(f) = l.formation.clone() else { continue };
        match forms.iter_mut().find(|e| e.0 == f) {
            Some(e) => e.1 += source_weight(&l.source),
            None => forms.push((f, source_weight(&l.source), i)),
        }
    }
    let formation = forms
        .into_iter()
        .max_by(|a, b| a.1.total_cmp(&b.1).then(b.2.cmp(&a.2)))
        .map(|e| e.0);

    // Keep the measured source's own order (GK first, then by depth) for stability.
    players.sort_by(|a, b| a.depth.total_cmp(&b.depth).then(a.side.total_cmp(&b.side)));
    let lineup = RealLineup {
        match_url: group[0].match_url.clone(),
        formation,
        players,
        source: sources.join("+"),
        match_date: group.iter().find_map(|l| l.match_date),
        measured: group.iter().any(|l| l.measured),
    };
    MatchConsensus {
        lineup,
        sources,
        disputed,
    }
}

/// Consensus over every candidate lineup of one club. Each source's candidates must
/// be ordered newest first. Lineups without 11 players are ignored.
pub fn reconcile(candidates: &[RealLineup]) -> Option<ClubConsensus> {
    // (rank in its own source, lineup), most reliable source first.
    let mut ranked: Vec<(usize, &RealLineup)> = Vec::new();
    let mut per_source: Vec<(&str, usize)> = Vec::new();
    for l in candidates.iter().filter(|l| l.players.len() == 11) {
        let rank = match per_source.iter_mut().find(|(s, _)| *s == l.source) {
            Some((_, n)) => {
                *n += 1;
                *n - 1
            }
            None => {
                per_source.push((&l.source, 1));
                0
            }
        };
        ranked.push((rank, l));
    }
    if ranked.is_empty() {
        return None;
    }
    ranked.sort_by(|a, b| {
        source_weight(&b.1.source)
            .total_cmp(&source_weight(&a.1.source))
            .then(a.0.cmp(&b.0))
    });

    // Group the same match across sources.
    let mut groups: Vec<(usize, Vec<RealLineup>)> = Vec::new();
    for (rank, l) in ranked {
        let slot = groups.iter_mut().find(|(_, g)| {
            g.iter().all(|m| m.source != l.source) && g.iter().any(|m| same_match(m, l))
        });
        match slot {
            Some((r, g)) => {
                *r = (*r).min(rank);
                g.push(l.clone());
            }
            None => groups.push((rank, vec![l.clone()])),
        }
    }

    let mut matches: Vec<(usize, MatchConsensus)> = groups
        .into_iter()
        .map(|(rank, g)| (rank, reconcile_match(g)))
        .collect();
    // Newest first: by date when every match has one, otherwise by source rank.
    if matches.iter().all(|(_, m)| m.lineup.match_date.is_some()) {
        matches.sort_by_key(|m| std::cmp::Reverse(m.1.lineup.match_date));
    } else {
        matches.sort_by_key(|(rank, _)| *rank);
    }
    let matches: Vec<MatchConsensus> = matches.into_iter().map(|(_, m)| m).collect();

    // Usual formation: most matches, ties → most recent.
    let mut counts: Vec<(String, usize, usize)> = Vec::new();
    for (i, m) in matches.iter().enumerate() {
        let Some(f) = m.lineup.formation.clone() else { continue };
        match counts.iter_mut().find(|e| e.0 == f) {
            Some(e) => e.1 += 1,
            None => counts.push((f, 1, i)),
        }
    }
    let formation = counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then(b.2.cmp(&a.2)))
        .map(|e| e.0);
    let reference = matches
        .iter()
        .find(|m| formation.is_some() && m.lineup.formation == formation)
        .or_else(|| matches.first())
        .map(|m| m.lineup.clone());
    let latest = matches.first().map(|m| m.lineup.clone());
    Some(ClubConsensus {
        formation,
        reference,
        latest,
        matches,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn spot(name: &str, depth: f32, side: f32, line: u8) -> LineupSpot {
        LineupSpot {
            name: name.to_owned(),
            source_id: None,
            depth,
            side,
            usual_line: Some(line),
            captain: false,
        }
    }

    /// A 4-3-3 with `names[0]` in goal; defenders and forwards listed right → left.
    fn lineup(source: &str, date: Option<(i32, u32, u32)>, names: [&str; 11], measured: bool) -> RealLineup {
        let lines: [(f32, &[f32]); 4] = [
            (0.05, &[0.5]),
            (0.25, &[0.9, 0.63, 0.37, 0.1]),
            (0.55, &[0.75, 0.5, 0.25]),
            (0.85, &[0.85, 0.5, 0.15]),
        ];
        let mut players = Vec::new();
        let mut i = 0;
        for (line_no, (depth, sides)) in lines.iter().enumerate() {
            for side in *sides {
                players.push(spot(names[i], *depth, *side, line_no as u8));
                i += 1;
            }
        }
        RealLineup {
            match_url: format!("https://{}/m", source.to_lowercase()),
            formation: Some("4-3-3".to_owned()),
            players,
            source: source.to_owned(),
            match_date: date.map(|(y, m, d)| NaiveDate::from_ymd_opt(y, m, d).unwrap()),
            measured,
        }
    }

    const XI: [&str; 11] = [
        "Brayan Cortés", "Óscar Opazo", "Emiliano Amor", "Erick Wiemberg", "Mauricio Isla",
        "Esteban Pavez", "Vicente Pizarro", "Cristián Zavala", "Marcos Bolados",
        "Javier Correa", "Salomón Rodríguez",
    ];

    #[test]
    fn names_are_paired_across_spellings() {
        assert!(player_score("B. Brereton", "Ben Brereton Díaz") >= SAME_PLAYER_SCORE);
        assert_eq!(player_score("Á. Brereton", "Ben Brereton Díaz"), 0.0);
        assert!(player_score("Óscar Opazo", "Oscar Opazo") >= 99.0);
        assert!(player_score("Nicolás Fernández", "Leonardo Fernández") < SAME_PLAYER_SCORE);
        assert_eq!(player_score("Pavez", "Isla"), 0.0);
        // Flashscore-style "Surname I." names of two players with the same surname.
        assert!(player_score("Diaz L.", "Lucas Díaz") >= SAME_PLAYER_SCORE);
        assert_eq!(player_score("Diaz G.", "Lucas Díaz"), 0.0);
        assert!(player_score("Vidal A.", "Arturo Vidal") >= SAME_PLAYER_SCORE);
    }

    #[test]
    fn agreeing_sources_merge_into_one_confirmed_match() {
        let fotmob = lineup("FotMob", Some((2026, 11, 29)), XI, true);
        let mut sofa = lineup("SofaScore", Some((2026, 11, 30)), XI, false);
        sofa.players[1].name = "O. Opazo".to_owned();
        let c = reconcile(&[sofa, fotmob]).unwrap();
        assert_eq!(c.matches.len(), 1);
        let m = &c.matches[0];
        assert_eq!(m.sources, vec!["FotMob", "SofaScore"]);
        assert!(m.disputed.is_empty());
        assert_eq!(m.lineup.players.len(), 11);
        assert_eq!(m.lineup.source, "FotMob+SofaScore");
        // The most reliable source's spelling is kept.
        assert!(m.lineup.players.iter().any(|p| p.name == "Óscar Opazo"));
        assert_eq!(c.formation.as_deref(), Some("4-3-3"));
        assert!(c.summary().contains("FotMob+SofaScore coinciden en 1/1"));
    }

    #[test]
    fn mirrored_derived_lineup_is_flipped_before_voting() {
        let fotmob = lineup("FotMob", Some((2026, 11, 29)), XI, true);
        let mut sofa = lineup("SofaScore", Some((2026, 11, 29)), XI, false);
        for p in &mut sofa.players {
            p.side = 1.0 - p.side;
        }
        let c = reconcile(&[fotmob, sofa]).unwrap();
        let m = &c.matches[0];
        assert!(m.disputed.is_empty(), "{:?}", m.disputed);
        let opazo = m.lineup.players.iter().find(|p| p.name == "Óscar Opazo").unwrap();
        assert!((opazo.side - 0.9).abs() < 0.01);
    }

    #[test]
    fn far_apart_location_is_disputed_and_measured_wins() {
        let fotmob = lineup("FotMob", Some((2026, 11, 29)), XI, true);
        let mut sofa = lineup("SofaScore", Some((2026, 11, 29)), XI, false);
        // SofaScore puts Isla (left back) up front on the right.
        let isla = sofa.players.iter_mut().find(|p| p.name == "Mauricio Isla").unwrap();
        isla.depth = 0.85;
        isla.side = 0.85;
        let c = reconcile(&[fotmob, sofa]).unwrap();
        let m = &c.matches[0];
        assert_eq!(m.disputed, vec!["Mauricio Isla"]);
        let isla = m.lineup.players.iter().find(|p| p.name == "Mauricio Isla").unwrap();
        assert!((isla.depth - 0.25).abs() < 0.01 && (isla.side - 0.1).abs() < 0.01);
        assert!(c.summary().contains("1 jugador en duda (Mauricio Isla)"));
    }

    #[test]
    fn xi_follows_the_majority_of_sources() {
        let mut fotmob = lineup("FotMob", Some((2026, 11, 29)), XI, true);
        fotmob.players[9].name = "Leandro Benegas".to_owned();
        let tm = lineup("Transfermarkt", None, XI, true);
        let sofa = lineup("SofaScore", Some((2026, 11, 29)), XI, false);
        let c = reconcile(&[fotmob, tm, sofa]).unwrap();
        assert_eq!(c.matches.len(), 1, "undated TM paired by shared starters");
        let names: Vec<&str> = c.matches[0].lineup.players.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"Javier Correa"));
        assert!(!names.contains(&"Leandro Benegas"));
    }

    #[test]
    fn single_source_is_kept_and_reported_unconfirmed() {
        let a = lineup("SofaScore", Some((2026, 11, 29)), XI, false);
        let mut b = lineup("SofaScore", Some((2026, 11, 22)), XI, false);
        b.formation = Some("4-4-2".to_owned());
        let c = reconcile(&[a, b]).unwrap();
        assert_eq!(c.matches.len(), 2, "never merges two matches of one source");
        assert!(c.summary().contains("solo SofaScore"));
        assert_eq!(c.latest.unwrap().match_date, NaiveDate::from_ymd_opt(2026, 11, 29));
    }

    #[test]
    fn reference_is_last_match_with_usual_formation() {
        let mut newest = lineup("FotMob", Some((2026, 11, 29)), XI, true);
        newest.formation = Some("3-5-2".to_owned());
        let mid = lineup("FotMob", Some((2026, 11, 22)), XI, true);
        let old = lineup("FotMob", Some((2026, 11, 15)), XI, true);
        let c = reconcile(&[newest, mid, old]).unwrap();
        assert_eq!(c.formation.as_deref(), Some("4-3-3"));
        assert_eq!(c.reference.unwrap().match_date, NaiveDate::from_ymd_opt(2026, 11, 22));
        assert_eq!(c.latest.unwrap().formation.as_deref(), Some("3-5-2"));
    }

    #[test]
    fn homonym_teams_fail_the_squad_check() {
        let ours = lineup("Flashscore", Some((2026, 11, 29)), XI, false);
        let squad: Vec<String> = XI.iter().map(|n| n.to_string()).collect();
        assert!(lineups_fit_squad(std::slice::from_ref(&ours), &squad));
        let other: [&str; 11] = ["A Uno", "B Dos", "C Tres", "D Cuatro", "E Cinco", "F Seis",
            "G Siete", "H Ocho", "I Nueve", "J Diez", "K Once"];
        let theirs = lineup("Flashscore", Some((2026, 11, 29)), other, false);
        assert!(!lineups_fit_squad(&[theirs], &squad));
        assert!(lineups_fit_squad(&[ours], &[]), "unknown squad accepts");
        assert!(!lineups_fit_squad(&[], &squad), "no lineups never confirm a team");
    }

    #[test]
    fn incomplete_lineups_are_ignored() {
        let mut short = lineup("FotMob", Some((2026, 11, 29)), XI, true);
        short.players.truncate(10);
        assert!(reconcile(&[short]).is_none());
    }
}
