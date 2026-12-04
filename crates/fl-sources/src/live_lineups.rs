//! Live end-to-end check of the lineup sources (ignored by default; run by the
//! "Check" workflow on GitHub's Windows runner):
//!
//!     cargo test -p fl-sources live_lineups -- --ignored --nocapture
//!
//! For each club: Flashscore search → results → located lineups, SofaScore search →
//! located lineups (SofaScore often answers with a CAPTCHA: reported, not fatal), then
//! the consensus. Flashscore must give a located XI for every club.

use crate::flashscore_lineups as fs;
use crate::http::HttpClient;
use crate::lineup_consensus;
use crate::sofascore_lineups as sofa;

/// (name as in a PES 6 Option File, a few real starters to recognise the club).
const CLUBS: [(&str, &[&str]); 6] = [
    ("Colo-Colo", &["Arturo Vidal", "Marcos Bolados", "Javier Méndez"]),
    ("U. Católica", &["Fernando Zampedri", "Vicente Bernedo", "Daniel González"]),
    ("S. Wanderers", &[]),
    ("San Marcos de Arica", &[]),
    ("Unión Española", &[]),
    ("Real Madrid", &["Thibaut Courtois", "Federico Valverde", "Jude Bellingham"]),
];

#[tokio::test]
#[ignore = "needs network access"]
async fn live_lineups() {
    let client = HttpClient::live().expect("rustls client");
    let mut missing = Vec::new();
    for (name, known) in CLUBS {
        println!("\n=== {name}");
        let mut candidates = Vec::new();

        // Flashscore: every search query, every name match, first one that fits.
        let mut teams: Vec<fs::FlashscoreTeam> = Vec::new();
        for q in sofa::search_queries(&[name]) {
            match fs::find_teams(&client, &q).await {
                Ok(found) => {
                    for t in found {
                        if !teams.iter().any(|a| a.id == t.id) {
                            teams.push(t);
                        }
                    }
                }
                Err(e) => println!("  Flashscore search '{q}': ERROR {e}"),
            }
        }
        println!(
            "  Flashscore candidates: {:?}",
            teams.iter().map(|t| format!("{} {}", t.name, t.url())).collect::<Vec<_>>()
        );
        let squad: Vec<String> = known.iter().map(|s| s.to_string()).collect();
        let mut got_flashscore = false;
        for team in teams.iter().take(3) {
            match fs::recent_lineups(&client, team, 5, None).await {
                Ok(found) => {
                    let fits = squad.len() < 3
                        || lineup_consensus::squad_overlap(&found.lineups, &squad) >= 2;
                    println!(
                        "  Flashscore {}: {} partidos, {} onces ubicados, {} fallidos, calza con el plantel: {fits}",
                        team.id,
                        found.matches_checked,
                        found.lineups.len(),
                        found.failed_matches
                    );
                    for l in &found.lineups {
                        println!(
                            "    {:?} {} — {}",
                            l.match_date,
                            l.formation.as_deref().unwrap_or("?"),
                            l.players
                                .iter()
                                .map(|p| format!("{} ({:.2},{:.2})", p.name, p.depth, p.side))
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    }
                    if fits && !found.lineups.is_empty() {
                        got_flashscore = true;
                        candidates.extend(found.lineups);
                        break;
                    }
                }
                Err(e) => println!("  Flashscore {}: ERROR {e}", team.id),
            }
        }
        if !got_flashscore {
            missing.push(name);
        }

        // SofaScore (informative).
        let mut sofa_id = None;
        for q in sofa::search_queries(&[name]) {
            match sofa::find_team(&client, &q).await {
                Ok(Some((id, n))) => {
                    println!("  SofaScore: {n} ({id})");
                    sofa_id = Some(id);
                    break;
                }
                Ok(None) => {}
                Err(e) => {
                    println!("  SofaScore search '{q}': ERROR {e}");
                    break;
                }
            }
        }
        if let Some(id) = sofa_id {
            match sofa::recent_tactics(&client, id, 5, None).await {
                Ok(Some(t)) => {
                    println!("  SofaScore: {} onces ubicados ({} fallidos)", t.lineups.len(), t.failed_matches);
                    candidates.extend(t.lineups);
                }
                Ok(None) => println!("  SofaScore: sin alineaciones"),
                Err(e) => println!("  SofaScore: ERROR {e}"),
            }
        }

        match lineup_consensus::reconcile(&candidates) {
            Some(c) => {
                println!("  CONSENSO: {}", c.summary());
                if let Some(r) = &c.reference {
                    println!(
                        "  Once de referencia ({}): {}",
                        r.formation.as_deref().unwrap_or("?"),
                        r.players.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
                    );
                }
            }
            None => println!("  CONSENSO: sin alineaciones"),
        }
    }
    assert!(missing.is_empty(), "sin once de Flashscore: {missing:?}");
}
