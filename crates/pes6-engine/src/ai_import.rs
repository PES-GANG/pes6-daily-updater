//! Importación asistida por IA: la tercera fuente, para las ligas chicas donde FotMob
//! no llega y Transfermarkt bloquea el acceso automático.
//!
//! Flujo:
//! 1. El programa arma un prompt ([`build_prompt`]) con el club o la liga, el plantel
//!    actual del save y el formato exacto de respuesta ([`FORMAT`]).
//! 2. El usuario lo pega en ChatGPT, Gemini o Claude (con búsqueda web) y copia la
//!    respuesta.
//! 3. [`parse_response`] la lee aunque venga con ```json, texto alrededor, números
//!    como texto o posiciones en español; valida cada club y avisa lo que descartó.
//! 4. [`import_into_store`] la guarda en `ai_imports.json`; en la siguiente corrida el
//!    pipeline usa cada club importado como plantel (con formación y once) **solo**
//!    si FotMob y Transfermarkt no lo cubren, siempre visible en la vista previa.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use fl_sources::model::{SquadMember, SquadSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::paths::app_data_dir;

/// Current UTC time (for callers without a direct chrono dependency).
pub fn now_utc() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now()
}

/// Marca del formato de respuesta que pide el prompt.
pub const FORMAT: &str = "pes6-ai-import/1";

/// Códigos de posición que acepta el formato (los mismos del modelo de Transfermarkt).
pub const POSITION_CODES: [&str; 13] = [
    "GK", "CB", "LB", "RB", "CDM", "CM", "CAM", "LM", "RM", "LW", "RW", "ST", "SS",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiPlayer {
    pub name: String,
    /// Uno de [`POSITION_CODES`].
    pub position: String,
    #[serde(default)]
    pub shirt: Option<u32>,
    #[serde(default)]
    pub age: Option<u32>,
    #[serde(default)]
    pub nationality: Option<String>,
    #[serde(default)]
    pub height_cm: Option<u16>,
    /// "Right" | "Left" | "Both".
    #[serde(default)]
    pub foot: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiClub {
    /// Índice del club en el Option File (lo trae el prompt; la IA lo devuelve).
    #[serde(default)]
    pub pes_index: Option<usize>,
    pub club: String,
    #[serde(default)]
    pub season: Option<String>,
    /// `true` solo si la IA encontró el plantel completo: entonces los jugadores del
    /// save que no aparecen salen del club.
    #[serde(default)]
    pub squad_complete: bool,
    #[serde(default)]
    pub formation: Option<String>,
    /// 11 nombres de `players`: arquero, defensas, medios y delanteros, cada línea de
    /// derecha a izquierda.
    #[serde(default)]
    pub starting_xi: Vec<String>,
    #[serde(default)]
    pub captain: Option<String>,
    pub players: Vec<AiPlayer>,
    #[serde(default)]
    pub sources: Vec<String>,
}

/// Un club del save para el prompt: índice, nombre, liga y plantel actual (nombre,
/// posición).
#[derive(Debug, Clone, PartialEq)]
pub struct PromptClub {
    pub index: usize,
    pub name: String,
    pub league: String,
    pub players: Vec<(String, String)>,
}

/// Prompt listo para pegar en ChatGPT / Gemini / Claude. Uno o varios clubes (una
/// liga): con muchos clubes la IA tiende a cortar la respuesta, por eso el texto le
/// pide seguir si se corta, y el programa acepta pegar varias respuestas.
pub fn build_prompt(clubs: &[PromptClub], today: chrono::NaiveDate) -> String {
    let mut s = String::new();
    let many = clubs.len() > 1;
    s.push_str(&format!(
        "Necesito los datos ACTUALES (hoy es {today}) de {} para un editor de PES 6. \
Busca en la web (Transfermarkt, Flashscore, Soccerway, FotMob, sitio oficial del club, prensa) \
y responde SOLO con un bloque de código JSON con el formato indicado abajo.\n\n",
        if many { format!("{} clubes", clubs.len()) } else { "este club".to_owned() }
    ));
    s.push_str("REGLAS:\n");
    s.push_str("1. Solo datos verificados. Si no sabes un dato, usa null. NUNCA inventes jugadores.\n");
    s.push_str("2. \"players\": el plantel actual del primer equipo (no juveniles que no juegan). Cada jugador con \"source\" = URL donde lo verificaste.\n");
    s.push_str("3. \"position\": uno de GK, CB, LB, RB, CDM, CM, CAM, LM, RM, LW, RW, ST, SS.\n");
    s.push_str("4. \"squad_complete\": true SOLO si encontraste el plantel completo de la temporada actual.\n");
    s.push_str("5. \"formation\": la formación más usada en los últimos partidos, como \"4-3-3\" o \"4-2-3-1\" (null si no la encuentras).\n");
    s.push_str("6. \"starting_xi\": el once más habitual de los últimos partidos, 11 nombres EXACTOS de \"players\", en orden: arquero, defensas, medios y delanteros; dentro de cada línea de derecha a izquierda (lateral derecho antes que lateral izquierdo). Lista vacía si no lo encuentras.\n");
    s.push_str("7. Copia \"pes_index\" y \"club\" tal cual te los doy.\n");
    s.push_str("8. \"foot\": \"Right\", \"Left\" o \"Both\"; \"height_cm\" en centímetros; \"nationality\" en inglés (ej. \"Chile\", \"Argentina\").\n");
    if many {
        s.push_str("9. Incluye TODOS los clubes en un solo JSON. Si la respuesta se corta, termina el club en curso, cierra el JSON y espera a que te diga \"sigue\" para continuar con los clubes que faltan en otro JSON.\n");
    }
    s.push_str("\nFORMATO DE RESPUESTA:\n```json\n");
    s.push_str(&format!(
        "{{\n  \"format\": \"{FORMAT}\",\n  \"clubs\": [\n    {{\n      \"pes_index\": 20,\n      \"club\": \"Santiago Wanderers\",\n      \"season\": \"2026\",\n      \"squad_complete\": true,\n      \"formation\": \"4-3-3\",\n      \"starting_xi\": [\"Nombre Arquero\", \"Lateral Derecho\", \"...11 nombres\"],\n      \"captain\": \"Nombre Capitán\",\n      \"players\": [\n        {{\"name\": \"Nombre Apellido\", \"position\": \"CB\", \"shirt\": 4, \"age\": 27, \"nationality\": \"Chile\", \"height_cm\": 184, \"foot\": \"Right\", \"source\": \"https://...\"}}\n      ],\n      \"sources\": [\"https://...\"]\n    }}\n  ]\n}}\n"
    ));
    s.push_str("```\n\nCLUBES (plantel que tengo hoy en el juego, para que identifiques al club y sepas quién se fue o llegó):\n");
    for c in clubs {
        s.push_str(&format!(
            "\n- pes_index {} · \"{}\" · liga: {}\n",
            c.index,
            c.name,
            if c.league.trim().is_empty() { "?" } else { c.league.trim() }
        ));
        if c.players.is_empty() {
            s.push_str("  (sin jugadores en el juego)\n");
        } else {
            let list: Vec<String> = c
                .players
                .iter()
                .map(|(n, p)| if p.is_empty() { n.clone() } else { format!("{n} ({p})") })
                .collect();
            s.push_str(&format!("  {}\n", list.join(", ")));
        }
    }
    s
}

/// [`build_prompt`] with today's local date.
pub fn build_prompt_today(clubs: &[PromptClub]) -> String {
    build_prompt(clubs, chrono::Local::now().date_naive())
}

fn fold(s: &str) -> String {
    fl_text::fold_text(s)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Código de posición desde lo que devuelva la IA ("CB", "Defensa central",
/// "Centre-Back", "volante", ...).
pub fn normalize_position(raw: &str) -> Option<&'static str> {
    let k = fold(raw);
    let up = raw.trim().to_ascii_uppercase();
    if let Some(code) = POSITION_CODES.iter().find(|c| **c == up) {
        return Some(code);
    }
    let table: [(&[&str], &str); 13] = [
        (&["gk", "por", "portero", "arquero", "goalkeeper", "keeper", "golero"], "GK"),
        (&["lb", "li", "lateral izquierdo", "left back", "left-back", "carrilero izquierdo", "lwb"], "LB"),
        (&["rb", "ld", "lateral derecho", "right back", "right-back", "carrilero derecho", "rwb"], "RB"),
        (&["cb", "dfc", "defensa central", "central", "centre back", "center back", "centre-back", "zaguero", "defensa", "defender", "def", "df"], "CB"),
        (&["dm", "cdm", "mcd", "mediocentro defensivo", "volante de contencion", "pivote", "defensive midfield", "contencion"], "CDM"),
        (&["am", "cam", "mco", "mediapunta", "enganche", "attacking midfield", "volante ofensivo", "10"], "CAM"),
        (&["lm", "mi", "volante izquierdo", "interior izquierdo", "left midfield"], "LM"),
        (&["rm", "md", "volante derecho", "interior derecho", "right midfield"], "RM"),
        (&["cm", "mc", "mediocampista", "mediocentro", "volante", "central midfield", "midfielder", "mid", "mf"], "CM"),
        (&["lw", "ei", "extremo izquierdo", "left winger", "left wing"], "LW"),
        (&["rw", "ed", "extremo derecho", "right winger", "right wing"], "RW"),
        (&["ss", "segundo delantero", "second striker"], "SS"),
        (&["st", "cf", "dc", "delantero", "delantero centro", "centrodelantero", "centre forward", "center forward", "striker", "forward", "attacker", "fwd", "fw", "9"], "ST"),
    ];
    table
        .iter()
        .find(|(words, _)| words.contains(&k.as_str()))
        .map(|(_, code)| *code)
}

fn position_group(code: &str) -> &'static str {
    match code {
        "GK" => "GK",
        "CB" | "LB" | "RB" => "DEF",
        "CDM" | "CM" | "CAM" | "LM" | "RM" => "MID",
        _ => "FWD",
    }
}

fn normalize_foot(raw: &str) -> Option<String> {
    match fold(raw).as_str() {
        "right" | "r" | "derecho" | "diestro" | "d" => Some("Right".to_owned()),
        "left" | "l" | "izquierdo" | "zurdo" | "i" => Some("Left".to_owned()),
        "both" | "ambos" | "ambidiestro" | "b" => Some("Both".to_owned()),
        _ => None,
    }
}

fn as_u64(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64)),
        Value::String(s) => s
            .trim()
            .trim_end_matches("cm")
            .trim()
            .replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|f| *f >= 0.0)
            .map(|f| f as u64),
        _ => None,
    }
}

fn as_str(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.trim().is_empty() && !s.trim().eq_ignore_ascii_case("null") => {
            Some(s.trim().to_owned())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// El primer objeto o lista JSON del texto, aunque venga dentro de ```json o con
/// explicaciones alrededor.
fn extract_json(text: &str) -> Option<Value> {
    let start = text.find(['{', '['])?;
    let end = text.rfind(['}', ']'])?;
    if end <= start {
        return None;
    }
    let slice = &text[start..=end];
    if let Ok(v) = serde_json::from_str::<Value>(slice) {
        return Some(v);
    }
    // Comas sobrantes antes de } o ] (frecuentes en respuestas de IA).
    let cleaned = regex::Regex::new(r",\s*([}\]])")
        .expect("static regex")
        .replace_all(slice, "$1")
        .into_owned();
    serde_json::from_str::<Value>(&cleaned).ok()
}

/// Lee una respuesta de IA. Devuelve los clubes válidos y avisos de lo que se
/// corrigió o descartó. Error si no hay ningún club usable.
pub fn parse_response(text: &str) -> Result<(Vec<AiClub>, Vec<String>), String> {
    let root = extract_json(text).ok_or_else(|| {
        "No encontré un JSON en el texto pegado. Copia la respuesta completa de la IA (el bloque que empieza con { ).".to_owned()
    })?;
    let club_values: Vec<Value> = match &root {
        Value::Object(o) if o.get("clubs").is_some_and(Value::is_array) => {
            o["clubs"].as_array().cloned().unwrap_or_default()
        }
        Value::Object(o) if o.get("players").is_some() => vec![root.clone()],
        Value::Array(a) => a.clone(),
        _ => Vec::new(),
    };
    if club_values.is_empty() {
        return Err("El JSON no trae \"clubs\" con jugadores.".to_owned());
    }
    let mut warnings = Vec::new();
    let mut clubs = Vec::new();
    for cv in &club_values {
        let club_name = as_str(cv.get("club").or_else(|| cv.get("name"))).unwrap_or_default();
        let label = if club_name.is_empty() { "club sin nombre".to_owned() } else { club_name.clone() };
        let mut players: Vec<AiPlayer> = Vec::new();
        let mut seen = HashSet::new();
        let mut bad_pos = 0usize;
        for pv in cv.get("players").and_then(Value::as_array).into_iter().flatten() {
            let Some(name) = as_str(pv.get("name")) else { continue };
            if !seen.insert(fold(&name)) {
                continue;
            }
            let raw_pos = as_str(pv.get("position")).unwrap_or_default();
            let position = match normalize_position(&raw_pos) {
                Some(p) => p.to_owned(),
                None => {
                    bad_pos += 1;
                    "CM".to_owned()
                }
            };
            players.push(AiPlayer {
                name,
                position,
                shirt: as_u64(pv.get("shirt").or_else(|| pv.get("number"))).filter(|n| (1..=99).contains(n)).map(|n| n as u32),
                age: as_u64(pv.get("age")).filter(|a| (14..=50).contains(a)).map(|a| a as u32),
                nationality: as_str(pv.get("nationality")),
                height_cm: as_u64(pv.get("height_cm").or_else(|| pv.get("height"))).filter(|h| (150..=215).contains(h)).map(|h| h as u16),
                foot: as_str(pv.get("foot")).and_then(|f| normalize_foot(&f)),
                source: as_str(pv.get("source")),
            });
        }
        if bad_pos > 0 {
            warnings.push(format!("{label}: {bad_pos} jugador(es) con posición desconocida → CM"));
        }
        if players.len() < 11 {
            warnings.push(format!("{label}: descartado, solo {} jugador(es) (mínimo 11)", players.len()));
            continue;
        }
        let find = |n: &str| players.iter().find(|p| fold(&p.name) == fold(n)).map(|p| p.name.clone());
        let xi_raw: Vec<String> = cv
            .get("starting_xi")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| as_str(Some(v)))
            .collect();
        let xi: Vec<String> = xi_raw.iter().filter_map(|n| find(n)).collect();
        let starting_xi = if xi.len() == 11 && xi.iter().collect::<HashSet<_>>().len() == 11 {
            xi
        } else {
            if !xi_raw.is_empty() {
                warnings.push(format!(
                    "{label}: once descartado ({} de 11 nombres calzan con el plantel)",
                    xi.len()
                ));
            }
            Vec::new()
        };
        let formation = match as_str(cv.get("formation")) {
            Some(f) => match fl_sources::sofascore_lineups::normalize_formation(&f) {
                Some(n) => Some(n),
                None => {
                    warnings.push(format!("{label}: formación \"{f}\" no válida, se ignora"));
                    None
                }
            },
            None => None,
        };
        let captain = as_str(cv.get("captain")).and_then(|c| find(&c));
        let sources: Vec<String> = cv
            .get("sources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| as_str(Some(v)))
            .collect();
        let without_source = players.iter().filter(|p| p.source.is_none()).count();
        if sources.is_empty() && without_source == players.len() {
            warnings.push(format!("{label}: la IA no indicó fuentes — revisa la vista previa con cuidado"));
        }
        clubs.push(AiClub {
            pes_index: as_u64(cv.get("pes_index")).map(|n| n as usize),
            club: club_name,
            season: as_str(cv.get("season")),
            squad_complete: cv.get("squad_complete").and_then(Value::as_bool).unwrap_or(false),
            formation,
            starting_xi,
            captain,
            players,
            sources,
        });
    }
    if clubs.is_empty() {
        return Err(format!("Ningún club usable. {}", warnings.join(" · ")));
    }
    Ok((clubs, warnings))
}

/// Clubes importados guardados (`índice del club en el save → datos`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AiStore {
    pub clubs: HashMap<usize, StoredClub>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredClub {
    pub pes_name: String,
    pub imported_at: String,
    pub data: AiClub,
}

fn store_path() -> PathBuf {
    app_data_dir().join("ai_imports.json")
}

pub fn load_ai_imports() -> AiStore {
    std::fs::read_to_string(store_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_ai_imports(store: &AiStore) {
    let p = store_path();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(store) {
        let _ = std::fs::write(p, json);
    }
}

/// Asocia cada club importado a un club del save (`(índice, nombre)`): primero por
/// `pes_index` (si el nombre también calza), si no por nombre. Devuelve las líneas de
/// resumen para mostrar al usuario.
pub fn import_into_store(
    store: &mut AiStore,
    imported: Vec<AiClub>,
    save_clubs: &[(usize, String)],
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<String> {
    let mut lines = Vec::new();
    for club in imported {
        let by_index = club.pes_index.and_then(|i| save_clubs.iter().find(|(idx, _)| *idx == i));
        let name_fits = |n: &str| fold(n) == fold(&club.club);
        let target = by_index
            .filter(|(_, n)| name_fits(n) || club.club.is_empty())
            .or_else(|| save_clubs.iter().find(|(_, n)| name_fits(n)))
            .or(by_index);
        match target {
            Some((idx, pes_name)) => {
                lines.push(format!(
                    "✓ [{idx:03}] {pes_name}: {} jugadores{}{}",
                    club.players.len(),
                    club.formation.as_deref().map(|f| format!(", {f}")).unwrap_or_default(),
                    if club.starting_xi.len() == 11 { ", once" } else { "" }
                ));
                store.clubs.insert(
                    *idx,
                    StoredClub {
                        pes_name: pes_name.clone(),
                        imported_at: now.to_rfc3339(),
                        data: club,
                    },
                );
            }
            None => lines.push(format!("✗ \"{}\": no encontré ese club en el save", club.club)),
        }
    }
    lines
}

/// Plantel importado como snapshot de fuente "IA" (id sintético propio).
pub fn to_snapshot(index: usize, pes_name: &str, club: &AiClub) -> SquadSnapshot {
    let members: Vec<SquadMember> = club
        .players
        .iter()
        .map(|p| SquadMember {
            player_name: p.name.clone(),
            player_id_fotmob: None,
            position: position_group(&p.position).to_owned(),
            extra_positions: vec![p.position.clone()],
            nationality: p.nationality.clone().unwrap_or_default(),
            age: p.age.unwrap_or(0),
            height_cm: p.height_cm,
            shirt_number: p.shirt,
            rating_x100: None,
            goals: 0,
            assists: 0,
            ycards: 0,
            rcards: 0,
            transfer_value: 0,
            foot: p.foot.clone(),
            estimated_ovr: None,
            stamina_bonus: 0,
            mentality_bonus: 0,
            agility_bonus: 0,
            defence_bonus: 0,
            physical_bonus: 0,
        })
        .collect();
    let source = club.sources.first().cloned().unwrap_or_else(|| "sin fuente".to_owned());
    SquadSnapshot {
        club_name: pes_name.to_owned(),
        team_id_fotmob: synthetic_id(index),
        members,
        source_url: format!("ia:{source}"),
        complete: club.squad_complete,
        primary_league_id: None,
        formation: club.formation.clone(),
        formation_source_url: if club.formation.is_some() { format!("ia:{source}") } else { String::new() },
        last_starters: club.starting_xi.clone(),
        club_tier_ovr: None,
        tactics_recent: club.formation.is_some() || club.starting_xi.len() == 11,
        reference_lineup: None,
        latest_lineup: None,
        lineup_candidates: Vec::new(),
    }
}

/// Id sintético de los clubes importados por IA (no choca con FotMob ni Transfermarkt).
pub fn synthetic_id(index: usize) -> i64 {
    -((index as i64) + 800_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eleven() -> String {
        let names = [
            "Juan Pérez", "Pedro Soto", "Luis Rojas", "Diego Díaz", "Mario Vera", "Iván Mella",
            "Raúl Toro", "Hugo Lara", "Tomás Gil", "Nico Paz", "Leo Ruiz", "Ariel Sanz",
        ];
        let pos = ["Portero", "RB", "Defensa central", "CB", "LB", "volante", "CM", "CAM", "Extremo derecho", "ST", "LW", "xx"];
        names
            .iter()
            .zip(pos)
            .enumerate()
            .map(|(i, (n, p))| {
                format!(
                    r#"{{"name": "{n}", "position": "{p}", "shirt": "{}", "age": 25, "height_cm": "180 cm", "foot": "derecho", "source": "https://x"}}"#,
                    i + 1
                )
            })
            .collect::<Vec<_>>()
            .join(",\n")
    }

    #[test]
    fn reads_a_chat_answer_with_fences_text_and_trailing_commas() {
        let text = format!(
            "¡Claro! Aquí tienes los datos:\n```json\n{{\"format\": \"{FORMAT}\", \"clubs\": [{{\"pes_index\": \"20\", \"club\": \"Santiago Wanderers\", \"squad_complete\": true, \"formation\": \"433\", \"captain\": \"juan perez\", \"starting_xi\": [\"Juan Pérez\",\"Pedro Soto\",\"Luis Rojas\",\"Diego Díaz\",\"Mario Vera\",\"Iván Mella\",\"Raúl Toro\",\"Hugo Lara\",\"Tomás Gil\",\"Nico Paz\",\"Leo Ruiz\",], \"players\": [{}], \"sources\": [\"https://www.transfermarkt.com\"],}}]}}\n```\nEspero que te sirva."
            , eleven()
        );
        let (clubs, warnings) = parse_response(&text).unwrap();
        assert_eq!(clubs.len(), 1);
        let c = &clubs[0];
        assert_eq!(c.pes_index, Some(20));
        assert_eq!(c.formation.as_deref(), Some("4-3-3"));
        assert_eq!(c.starting_xi.len(), 11);
        assert_eq!(c.captain.as_deref(), Some("Juan Pérez"));
        assert!(c.squad_complete);
        assert_eq!(c.players[0].position, "GK");
        assert_eq!(c.players[2].position, "CB");
        assert_eq!(c.players[5].position, "CM");
        assert_eq!(c.players[8].position, "RW");
        assert_eq!(c.players[0].shirt, Some(1));
        assert_eq!(c.players[0].height_cm, Some(180));
        assert_eq!(c.players[0].foot.as_deref(), Some("Right"));
        assert!(warnings.iter().any(|w| w.contains("posición desconocida")), "{warnings:?}");
    }

    #[test]
    fn bad_xi_and_formation_are_dropped_and_short_squads_rejected() {
        let text = format!(
            r#"{{"clubs": [{{"club": "A", "formation": "4-4-4", "starting_xi": ["Juan Pérez", "Nadie"], "players": [{}]}},
                          {{"club": "B", "players": [{{"name": "Solo", "position": "GK"}}]}}]}}"#,
            eleven()
        );
        let (clubs, warnings) = parse_response(&text).unwrap();
        assert_eq!(clubs.len(), 1);
        assert!(clubs[0].starting_xi.is_empty());
        assert!(clubs[0].formation.is_none());
        assert!(!clubs[0].squad_complete, "complete only when the AI says so");
        assert!(warnings.iter().any(|w| w.contains("once descartado")));
        assert!(warnings.iter().any(|w| w.contains("4-4-4")));
        assert!(warnings.iter().any(|w| w.starts_with("B: descartado")));
        assert!(parse_response("no hay json aquí").is_err());
    }

    #[test]
    fn imported_clubs_are_matched_by_index_then_name() {
        let (clubs, _) = parse_response(&format!(
            r#"[{{"pes_index": 20, "club": "Santiago Wanderers", "players": [{p}]}},
                {{"pes_index": 99, "club": "Unión San Felipe", "players": [{p}]}},
                {{"club": "Club Fantasma", "players": [{p}]}}]"#,
            p = eleven()
        ))
        .unwrap();
        let save = vec![(20, "Santiago Wanderers".to_owned()), (21, "Unión San Felipe".to_owned())];
        let mut store = AiStore::default();
        let lines = import_into_store(&mut store, clubs, &save, chrono::Utc::now());
        assert_eq!(store.clubs.len(), 2);
        assert!(store.clubs.contains_key(&21), "wrong index, right name → by name");
        assert!(lines.iter().any(|l| l.contains("Club Fantasma") && l.starts_with('✗')));
        let snap = to_snapshot(21, "Unión San Felipe", &store.clubs[&21].data);
        assert_eq!(snap.team_id_fotmob, synthetic_id(21));
        assert_eq!(snap.members.len(), 12);
        assert_eq!(snap.members[0].position, "GK");
        assert_eq!(snap.members[2].extra_positions, vec!["CB"]);
        assert!(snap.source_url.starts_with("ia:"));
    }

    #[test]
    fn prompt_lists_rules_format_and_current_squads() {
        let p = build_prompt(
            &[PromptClub {
                index: 20,
                name: "Santiago Wanderers".into(),
                league: "Liga de Ascenso".into(),
                players: vec![("Leandro Navarro".into(), "SB".into())],
            }],
            chrono::NaiveDate::from_ymd_opt(2026, 12, 4).unwrap(),
        );
        assert!(p.contains("2026-12-04"));
        assert!(p.contains(FORMAT));
        assert!(p.contains("pes_index 20"));
        assert!(p.contains("Leandro Navarro (SB)"));
        assert!(p.contains("NUNCA inventes"));
        assert!(!p.contains("sigue"), "single-club prompt has no continuation rule");
    }
}
