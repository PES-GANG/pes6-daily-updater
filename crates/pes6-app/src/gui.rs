//! Desktop GUI for PES 6 Daily Edit (`eframe` / `egui`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui;
use pes6_engine::{
    AppSettings, FotmobMatchPreview, ProgressEvent, RunReport, UpdateOptions, backups_dir,
    discover_option_files, load_manual_fotmob_ids, load_settings, parse_fotmob_id_input,
    preview_fotmob_matches, save_manual_fotmob_ids, save_settings,
};
use pes6_save::{OptionFile, Pes6LeagueClub, Pes6LeagueGroup};

enum Screen {
    Setup,
    Running {
        progress: Arc<Mutex<ProgressEvent>>,
        result: Arc<Mutex<Option<Result<RunReport, String>>>>,
        single_preview_club: Option<usize>,
    },
    ClubPreview {
        club_idx: usize,
        report: RunReport,
    },
    Result(RunReport),
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClubViewMode {
    EditorOrder,
    ByLeague,
}

struct FileSummary {
    clubs: usize,
    named_players: usize,
    free_slots: usize,
    leagues: Vec<Pes6LeagueGroup>,
    all_clubs_editor: Vec<Pes6LeagueClub>,
    fotmob_matches: HashMap<usize, FotmobMatchPreview>,
}

pub struct Pes6App {
    screen: Screen,
    options: UpdateOptions,
    full_update: bool,
    all_clubs: bool,
    club_view: ClubViewMode,
    only_unmatched_filter: bool,
    selected_club_ids: HashSet<usize>,
    /// Per-club user input: accepts a numeric FotMob ID (`9825`) or FotMob URL.
    custom_inputs: HashMap<usize, String>,
    /// Club indices explicitly unlinked from FotMob by clicking `✕`.
    unlinked_clubs: HashSet<usize>,
    /// Persisted manual FotMob IDs keyed by lowercase club name (`0` = explicitly unlinked).
    saved_manual_ids: HashMap<String, i64>,
    settings: AppSettings,
    club_search: String,
    save_input: String,
    file_summary: Option<Result<FileSummary, String>>,
    runtime: Arc<tokio::runtime::Runtime>,
}

impl Pes6App {
    pub fn new(initial_save: Option<PathBuf>) -> Self {
        let detected = initial_save.or_else(|| discover_option_files().into_iter().next());
        let save_input = detected
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();

        let mut options = UpdateOptions::default();
        if let Some(p) = detected {
            options.save_path = p;
        }

        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime"),
        );

        let saved_manual_ids = load_manual_fotmob_ids();
        let settings = load_settings();
        let mut app = Self {
            screen: Screen::Setup,
            options,
            full_update: true,
            all_clubs: false,
            club_view: ClubViewMode::ByLeague,
            only_unmatched_filter: false,
            selected_club_ids: HashSet::new(),
            custom_inputs: HashMap::new(),
            unlinked_clubs: HashSet::new(),
            saved_manual_ids,
            settings,
            club_search: String::new(),
            save_input,
            file_summary: None,
            runtime,
        };
        app.refresh_summary();
        app
    }

    fn refresh_summary(&mut self) {
        let trimmed = self.save_input.trim();
        if trimmed.is_empty() {
            self.file_summary = None;
            self.selected_club_ids.clear();
            return;
        }
        let path = PathBuf::from(trimmed);
        self.options.save_path = path.clone();
        match OptionFile::load(&path) {
            Ok(of) => {
                let raw_clubs = of.clubs();
                let fotmob_matches = preview_fotmob_matches(&raw_clubs);
                let all_clubs_editor: Vec<Pes6LeagueClub> = raw_clubs
                    .iter()
                    .map(|c| Pes6LeagueClub {
                        player_count: of.club_squad(c.index).len(),
                        club: c.clone(),
                    })
                    .collect();
                let leagues = of.club_leagues();
                let clubs = leagues.iter().map(|l| l.clubs.len()).sum();
                let players = of.players();
                let named_players = players.iter().filter(|p| !p.is_unused_slot()).count();
                let free_slots = of.available_creation_slots();
                // Pre-populate any saved manual FotMob IDs (or explicit unlinks <= 0) for clubs in this Option File
                self.custom_inputs.clear();
                self.unlinked_clubs.clear();
                for c in &raw_clubs {
                    let key = c.name.trim().to_lowercase();
                    if let Some(&fm_id) = self.saved_manual_ids.get(&key) {
                        if fm_id > 0 {
                            self.custom_inputs.insert(c.index, fm_id.to_string());
                        } else {
                            self.unlinked_clubs.insert(c.index);
                        }
                    }
                }
                // Start with no clubs checked so the user picks specific teams deliberately
                self.selected_club_ids.clear();
                self.file_summary = Some(Ok(FileSummary {
                    clubs,
                    named_players,
                    free_slots,
                    leagues,
                    all_clubs_editor,
                    fotmob_matches,
                }));
            }
            Err(e) => {
                self.selected_club_ids.clear();
                self.file_summary = Some(Err(e.to_string()));
            }
        }
    }

    fn start_run(&mut self, preview: bool) {
        self.start_run_for(preview, None);
    }

    fn start_club_preview(&mut self, club_idx: usize) {
        self.start_run_for(true, Some(club_idx));
    }

    fn start_run_for(&mut self, preview: bool, single_club: Option<usize>) {
        self.options.save_path = PathBuf::from(self.save_input.trim());
        self.options.preview = preview;
        if self.full_update {
            self.options.set_full(true);
        }
        self.options.selected_clubs = if let Some(cid) = single_club {
            Some(vec![cid])
        } else if self.all_clubs {
            None
        } else {
            let mut ids: Vec<usize> = self.selected_club_ids.iter().copied().collect();
            ids.sort_unstable();
            Some(ids)
        };
        let mut manual_fotmob_ids = HashMap::new();
        for &club_idx in &self.unlinked_clubs {
            manual_fotmob_ids.insert(club_idx, 0);
        }
        for (&club_idx, raw) in &self.custom_inputs {
            if let Some(fm_id) = parse_fotmob_id_input(raw) {
                manual_fotmob_ids.insert(club_idx, fm_id);
            }
        }
        self.options.manual_fotmob_ids = manual_fotmob_ids;
        self.options.api_football_key = self.settings.api_football_key.trim().to_owned();
        self.options.enable_espn = self.settings.enable_espn;

        let progress = Arc::new(Mutex::new(ProgressEvent {
            stage: if single_club.is_some() && preview {
                "Cargando vista previa".to_owned()
            } else {
                "Iniciando".to_owned()
            },
            detail: if single_club.is_some() && preview {
                "Descargando datos en vivo y armando plantilla PES 6...".to_owned()
            } else {
                "Preparando actualización...".to_owned()
            },
            current: 0,
            total: 1,
        }));
        let result: Arc<Mutex<Option<Result<RunReport, String>>>> = Arc::new(Mutex::new(None));

        let opts = self.options.clone();
        let prog_cb = progress.clone();
        let res_slot = result.clone();

        let rt = self.runtime.clone();
        std::thread::spawn(move || {
            let cb = Arc::new(move |ev: ProgressEvent| {
                if let Ok(mut guard) = prog_cb.lock() {
                    *guard = ev;
                }
            });
            let outcome = rt
                .block_on(pes6_engine::run_update(&opts, Some(cb)))
                .map_err(|e| format!("{e:#}"));
            if let Ok(mut guard) = res_slot.lock() {
                *guard = Some(outcome);
            }
        });

        self.screen = Screen::Running {
            progress,
            result,
            single_preview_club: if preview { single_club } else { None },
        };
    }

    fn effective_fotmob_id(
        &self,
        club_idx: usize,
        fm_map: &HashMap<usize, FotmobMatchPreview>,
    ) -> Option<i64> {
        if let Some(manual_id) = self
            .custom_inputs
            .get(&club_idx)
            .and_then(|s| parse_fotmob_id_input(s))
        {
            Some(manual_id)
        } else if !self.unlinked_clubs.contains(&club_idx) {
            fm_map.get(&club_idx).map(|m| m.fotmob_id)
        } else {
            None
        }
    }

    fn render_club_fotmob_controls(
        &mut self,
        ui: &mut egui::Ui,
        id: usize,
        club_name: &str,
        player_count: usize,
        fm_map: &HashMap<usize, FotmobMatchPreview>,
        input_width: f32,
        hint_text: &str,
    ) -> Option<usize> {
        let mut preview_requested = None;
        let key = club_name.trim().to_lowercase();
        let manual_id = self
            .custom_inputs
            .get(&id)
            .and_then(|s| parse_fotmob_id_input(s));

        if let Some(m_id) = manual_id {
            let url = format!("https://www.fotmob.com/teams/{m_id}/overview");
            let link = ui
                .link(
                    egui::RichText::new(format!("★ Manual #{m_id}"))
                        .small()
                        .color(egui::Color32::from_rgb(100, 195, 255)),
                )
                .on_hover_text(format!("Click para verificar en FotMob:\n{url}"));
            if link.clicked() {
                let _ = opener::open(&url);
            }
            if ui
                .small_button(
                    egui::RichText::new("X")
                        .small()
                        .strong()
                        .color(egui::Color32::from_rgb(235, 110, 110)),
                )
                .on_hover_text("Eliminar ID manual")
                .clicked()
            {
                self.custom_inputs.remove(&id);
                self.saved_manual_ids.remove(&key);
                save_manual_fotmob_ids(&self.saved_manual_ids);
            }
        } else if !self.unlinked_clubs.contains(&id)
            && let Some(m) = fm_map.get(&id)
        {
            let url = format!("https://www.fotmob.com/teams/{}/overview", m.fotmob_id);
            let (badge_text, badge_color, hover) = if m.needs_review {
                (
                    format!("⚠ FotMob #{}", m.fotmob_id),
                    egui::Color32::from_rgb(245, 195, 70),
                    format!(
                        "⚠ Revisar manualmente ({})\nFotMob: {}\nClick para abrir:\n{url}",
                        m.reason, m.fotmob_name
                    ),
                )
            } else {
                (
                    format!("✓ FotMob #{}", m.fotmob_id),
                    egui::Color32::from_rgb(100, 210, 120),
                    format!("FotMob: {}\nCoincidencia exacta\nClick para abrir:\n{url}", m.fotmob_name),
                )
            };
            let link = ui
                .link(egui::RichText::new(badge_text).small().color(badge_color))
                .on_hover_text(hover);
            if link.clicked() {
                let _ = opener::open(&url);
            }
            if ui
                .small_button(
                    egui::RichText::new("X")
                        .small()
                        .strong()
                        .color(egui::Color32::from_rgb(235, 110, 110)),
                )
                .on_hover_text("Desvincular conexión de FotMob (si el club está mal asignado)")
                .clicked()
            {
                self.unlinked_clubs.insert(id);
                self.saved_manual_ids.insert(key.clone(), 0);
                save_manual_fotmob_ids(&self.saved_manual_ids);
            }
        } else if player_count > 0 {
            ui.label(
                egui::RichText::new("⚠ Sin FotMob")
                    .small()
                    .color(egui::Color32::from_rgb(185, 145, 75)),
            );
        }

        if player_count > 0 {
            let entry = self.custom_inputs.entry(id).or_default();
            let resp = ui.add(
                egui::TextEdit::singleline(entry)
                    .desired_width(input_width)
                    .hint_text(hint_text),
            );
            if resp.changed() {
                if let Some(fm_id) = parse_fotmob_id_input(entry) {
                    self.unlinked_clubs.remove(&id);
                    self.saved_manual_ids.insert(key, fm_id);
                    save_manual_fotmob_ids(&self.saved_manual_ids);
                } else if entry.trim().is_empty()
                    && !self.unlinked_clubs.contains(&id)
                    && self.saved_manual_ids.remove(&key).is_some()
                {
                    save_manual_fotmob_ids(&self.saved_manual_ids);
                }
            }
            if ui
                .small_button(
                    egui::RichText::new("Preview")
                        .small()
                        .color(egui::Color32::from_rgb(175, 215, 255)),
                )
                .on_hover_text("Ver cómo va a quedar este equipo en PES 6 (sin guardar)")
                .clicked()
            {
                preview_requested = Some(id);
            }
        }
        preview_requested
    }
}

impl eframe::App for Pes6App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(4.0);
            ui.heading("PES 6 Daily Edit");
            ui.label(
                egui::RichText::new(
                    "Actualizador diario de plantillas, datos de jugadores, dorsales, capitanes y formaciones para PES 6",
                )
                .weak(),
            );
            ui.separator();

            // Check if background run completed
            let finished = if let Screen::Running {
                result,
                single_preview_club,
                ..
            } = &self.screen
            {
                result
                    .lock()
                    .ok()
                    .and_then(|mut g| g.take())
                    .map(|outcome| (outcome, *single_preview_club))
            } else {
                None
            };
            if let Some((outcome, single_preview_club)) = finished {
                match outcome {
                    Ok(report) => {
                        if let Some(club_idx) = single_preview_club {
                            self.screen = Screen::ClubPreview { club_idx, report };
                        } else {
                            self.screen = Screen::Result(report);
                        }
                    }
                    Err(err) => self.screen = Screen::Error(err),
                }
            }

            match &self.screen {
                Screen::Setup => {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("Option File (KONAMI-WIN32PES6OPT):").strong());
                    ui.horizontal(|ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.save_input)
                                .desired_width(540.0)
                                .hint_text("Selecciona tu archivo KONAMI-WIN32PES6OPT..."),
                        );
                        if edit.lost_focus() {
                            self.refresh_summary();
                        }
                        if ui.button("Examinar...").clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .set_title("Seleccionar PES 6 Option File")
                                .pick_file()
                            {
                                self.save_input = path.display().to_string();
                                self.refresh_summary();
                            }
                        }
                    });

                    ui.add_space(4.0);
                    match &self.file_summary {
                        Some(Ok(sum)) => {
                            let matched_n = sum.fotmob_matches.len();
                            let unmatched_n = sum.clubs.saturating_sub(matched_n);
                            ui.label(
                                egui::RichText::new(format!(
                                    "✓ Option File válido — {} clubes ({} en FotMob, {} sin FotMob), {} jugadores, {} slots libres",
                                    sum.clubs,
                                    matched_n,
                                    unmatched_n,
                                    sum.named_players,
                                    sum.free_slots
                                ))
                                .color(egui::Color32::from_rgb(100, 210, 120)),
                            );
                        }
                        Some(Err(err)) => {
                            ui.label(
                                egui::RichText::new(format!("✗ {err}"))
                                    .color(egui::Color32::from_rgb(240, 100, 100)),
                            );
                        }
                        None => {
                            ui.label(
                                egui::RichText::new(
                                    "No se detectó un Option File automáticamente. Usa 'Examinar...' para elegirlo.",
                                )
                                .weak(),
                            );
                        }
                    }

                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);

                    if ui
                        .checkbox(&mut self.full_update, "Actualización completa (recomendado)")
                        .changed()
                    {
                        self.options.set_full(self.full_update);
                    }

                    if !self.full_update {
                        ui.indent("opts_indent", |ui| {
                            ui.checkbox(
                                &mut self.options.transfers,
                                "Traspasos y altas/bajas de plantillas",
                            );
                            ui.checkbox(
                                &mut self.options.player_data,
                                "Actualizar datos de jugadores (edad, altura, nacionalidad, posiciones)",
                            );
                            ui.checkbox(
                                &mut self.options.update_stats,
                                "Ajustar stats desde FotMob (rating, goles, asistencias y valor de mercado)",
                            );
                            ui.checkbox(
                                &mut self.options.create_missing_players,
                                "Crear jugadores faltantes en slots libres",
                            );
                            ui.checkbox(&mut self.options.shirt_numbers, "Dorsales reales");
                            ui.checkbox(&mut self.options.captains, "Capitanes");
                            ui.checkbox(&mut self.options.formations, "Formaciones reales");
                            ui.checkbox(
                                &mut self.options.lineups,
                                "Optimizar once titular y suplentes",
                            );
                        });
                    }

                    // Ranked data sources (#1 FotMob -> #2 API-Football -> #3 ESPN)
                    ui.add_space(4.0);
                    egui::CollapsingHeader::new("Fuentes de datos: #1 FotMob → #2 API-Football → #3 ESPN")
                        .id_salt("ranked_sources_panel")
                        .default_open(false)
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new("1. FotMob (Principal — plantillas, stats, formación modal 3-5 partidos, capitán)")
                                    .small()
                                    .color(egui::Color32::from_rgb(100, 210, 120)),
                            );
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new("2. API-Football Key (respaldo oficial, caché 24h):")
                                        .small(),
                                );
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.settings.api_football_key)
                                        .password(true)
                                        .desired_width(220.0)
                                        .hint_text("Pega tu x-apisports-key (opcional)..."),
                                );
                                if resp.changed() {
                                    save_settings(&self.settings);
                                }
                            });
                            if ui
                                .checkbox(
                                    &mut self.settings.enable_espn,
                                    "3. ESPN (respaldo sin clave — chi.1, Sudamérica y Europa, caché 12h)",
                                )
                                .changed()
                            {
                                save_settings(&self.settings);
                            }
                        });

                    // Club selector (By League or Exact Editor Order [000..139])
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Equipos a actualizar:").strong());
                        ui.radio_value(
                            &mut self.all_clubs,
                            false,
                            "Elegir equipos puntuales",
                        );
                        ui.radio_value(&mut self.all_clubs, true, "Todos los equipos")
                            .on_hover_text(
                                "Precaución: los equipos pueden quedar mal acomodados, se recomienda revisar manualmente.",
                            );
                    });

                    if self.all_clubs {
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(
                                "⚠ Precaución: los equipos pueden quedar mal acomodados, se recomienda revisar manualmente.",
                            )
                            .color(egui::Color32::from_rgb(245, 190, 75))
                            .strong(),
                        );
                    }

                    if !self.all_clubs {
                        if let Some(Ok(sum)) = &self.file_summary {
                            let leagues = sum.leagues.clone();
                            let editor_list = sum.all_clubs_editor.clone();
                            let fm_map = sum.fotmob_matches.clone();

                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.selectable_value(
                                    &mut self.club_view,
                                    ClubViewMode::ByLeague,
                                    "Por ligas",
                                );
                                ui.selectable_value(
                                    &mut self.club_view,
                                    ClubViewMode::EditorOrder,
                                    "Orden Editor [000..139]",
                                );
                                ui.separator();
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.club_search)
                                        .desired_width(165.0)
                                        .hint_text("Buscar equipo..."),
                                );
                                ui.checkbox(&mut self.only_unmatched_filter, "Solo sin FotMob");
                                if ui.small_button("Todos").clicked() {
                                    self.selected_club_ids = leagues
                                        .iter()
                                        .flat_map(|l| l.clubs.iter().map(|c| c.club.index))
                                        .collect();
                                }
                                if ui.small_button("Ninguno").clicked() {
                                    self.selected_club_ids.clear();
                                }
                                ui.label(
                                    egui::RichText::new(format!(
                                        "({} sel.)",
                                        self.selected_club_ids.len()
                                    ))
                                    .weak(),
                                );
                            });

                            let mut preview_club_req: Option<usize> = None;
                            let query = self.club_search.trim().to_lowercase();
                            ui.add_space(4.0);
                            egui::ScrollArea::vertical()
                                .id_salt("league_club_selector")
                                .max_height(240.0)
                                .show(ui, |ui| match self.club_view {
                                    ClubViewMode::EditorOrder => {
                                        for item in &editor_list {
                                            let id = item.club.index;
                                            let has_fm =
                                                self.effective_fotmob_id(id, &fm_map).is_some();
                                            if self.only_unmatched_filter && has_fm {
                                                continue;
                                            }
                                            if !query.is_empty()
                                                && !item.club.name.to_lowercase().contains(&query)
                                                && !item.club.tla.to_lowercase().contains(&query)
                                                && !format!("{id:03}").contains(&query)
                                            {
                                                continue;
                                            }
                                            ui.horizontal(|ui| {
                                                let mut checked =
                                                    self.selected_club_ids.contains(&id);
                                                let label = format!(
                                                    "[{id:03}] {} ({}) — {} jug.",
                                                    item.club.name,
                                                    item.club.tla,
                                                    item.player_count
                                                );
                                                if ui.checkbox(&mut checked, label).changed() {
                                                    if checked {
                                                        self.selected_club_ids.insert(id);
                                                    } else {
                                                        self.selected_club_ids.remove(&id);
                                                    }
                                                }
                                                if let Some(cid) = self.render_club_fotmob_controls(
                                                    ui,
                                                    id,
                                                    &item.club.name,
                                                    item.player_count,
                                                    &fm_map,
                                                    135.0,
                                                    "ID FotMob o link...",
                                                ) {
                                                    preview_club_req = Some(cid);
                                                }
                                            });
                                        }
                                    }
                                    ClubViewMode::ByLeague => {
                                        for (l_idx, league) in leagues.iter().enumerate() {
                                            let matching: Vec<_> = league
                                                .clubs
                                                .iter()
                                                .filter(|c| {
                                                    if self.only_unmatched_filter
                                                        && self
                                                            .effective_fotmob_id(
                                                                c.club.index,
                                                                &fm_map,
                                                            )
                                                            .is_some()
                                                    {
                                                        return false;
                                                    }
                                                    query.is_empty()
                                                        || c.club
                                                            .name
                                                            .to_lowercase()
                                                            .contains(&query)
                                                        || c.club
                                                            .tla
                                                            .to_lowercase()
                                                            .contains(&query)
                                                })
                                                .collect();
                                            if matching.is_empty() {
                                                continue;
                                            }
                                            let sel_in_league = league
                                                .clubs
                                                .iter()
                                                .filter(|c| {
                                                    self.selected_club_ids.contains(&c.club.index)
                                                })
                                                .count();
                                            let league_fm_ids: Vec<i64> = league
                                                .clubs
                                                .iter()
                                                .filter_map(|c| {
                                                    self.effective_fotmob_id(c.club.index, &fm_map)
                                                })
                                                .collect();
                                            let header = format!(
                                                "{} ({}/{})",
                                                league.name,
                                                sel_in_league,
                                                league.clubs.len()
                                            );
                                            let collapsing = egui::CollapsingHeader::new(header)
                                                .id_salt(("league_hdr", l_idx))
                                                .default_open(
                                                    !query.is_empty()
                                                        || self.only_unmatched_filter
                                                        || l_idx == 0,
                                                );
                                            collapsing.show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    if ui.small_button("Toda la liga").clicked() {
                                                        for c in &league.clubs {
                                                            self.selected_club_ids
                                                                .insert(c.club.index);
                                                        }
                                                    }
                                                    if ui.small_button("Quitar liga").clicked() {
                                                        for c in &league.clubs {
                                                            self.selected_club_ids
                                                                .remove(&c.club.index);
                                                        }
                                                    }
                                                    if !league_fm_ids.is_empty() {
                                                        if ui
                                                            .small_button(
                                                                egui::RichText::new(format!(
                                                                    "Abrir FotMob ({})",
                                                                    league_fm_ids.len()
                                                                ))
                                                                .color(egui::Color32::from_rgb(
                                                                    100, 210, 120,
                                                                )),
                                                            )
                                                            .on_hover_text(format!(
                                                                "Abre en el navegador los {} equipos encontrados de esta liga",
                                                                league_fm_ids.len()
                                                            ))
                                                            .clicked()
                                                        {
                                                            for fm_id in &league_fm_ids {
                                                                let _ = opener::open(format!(
                                                                    "https://www.fotmob.com/teams/{fm_id}/overview"
                                                                ));
                                                            }
                                                        }
                                                    }
                                                });
                                                for item in &matching {
                                                    let id = item.club.index;
                                                    ui.horizontal(|ui| {
                                                        let mut checked = self
                                                            .selected_club_ids
                                                            .contains(&id);
                                                        let label = format!(
                                                            "[{id:03}] {} ({})",
                                                            item.club.name, item.player_count
                                                        );
                                                        if ui
                                                            .checkbox(&mut checked, label)
                                                            .changed()
                                                        {
                                                            if checked {
                                                                self.selected_club_ids.insert(id);
                                                            } else {
                                                                self.selected_club_ids.remove(&id);
                                                            }
                                                        }
                                                        if let Some(cid) =
                                                            self.render_club_fotmob_controls(
                                                                ui,
                                                                id,
                                                                &item.club.name,
                                                                item.player_count,
                                                                &fm_map,
                                                                145.0,
                                                                "ID FotMob o URL...",
                                                            )
                                                        {
                                                            preview_club_req = Some(cid);
                                                        }
                                                    });
                                                }
                                            });
                                        }
                                    }
                                });
                            if let Some(cid) = preview_club_req {
                                self.start_club_preview(cid);
                                return;
                            }
                        }
                    }

                    ui.add_space(10.0);
                    let valid_file = matches!(self.file_summary, Some(Ok(_)));
                    let has_targets = self.all_clubs || !self.selected_club_ids.is_empty();
                    let can_run = valid_file && has_targets;

                    ui.horizontal(|ui| {
                        let update_btn = egui::Button::new(
                            egui::RichText::new("Actualizar Option File").strong(),
                        )
                        .min_size(egui::vec2(190.0, 36.0));
                        if ui.add_enabled(can_run, update_btn).clicked() {
                            self.start_run(false);
                        }
                        ui.add_space(8.0);
                        let preview_btn = egui::Button::new("Vista previa (sin guardar)")
                            .min_size(egui::vec2(180.0, 36.0));
                        if ui.add_enabled(can_run, preview_btn).clicked() {
                            self.start_run(true);
                        }
                        if valid_file && !has_targets {
                            ui.label(
                                egui::RichText::new("Selecciona al menos 1 equipo")
                                    .color(egui::Color32::from_rgb(240, 180, 80)),
                            );
                        }
                    });

                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(
                            "Cierra PES 6 antes de actualizar. Siempre se guarda un backup automático antes de escribir.",
                        )
                        .small()
                        .weak(),
                    );
                    ui.add_space(6.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui
                            .button(
                                egui::RichText::new("☕ Apoyar en Ko-fi")
                                    .color(egui::Color32::from_rgb(255, 196, 92)),
                            )
                            .clicked()
                        {
                            let _ = opener::open("https://ko-fi.com/javierchileno33");
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .link("Gracias a gvoze32 (FL Daily Edit, MIT)")
                                .clicked()
                            {
                                let _ = opener::open("https://github.com/gvoze32/fldailyedit");
                            }
                        });
                    });
                }

                Screen::Running { progress, .. } => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(120));
                    let ev = progress.lock().ok().map(|g| g.clone()).unwrap_or(ProgressEvent {
                        stage: "Trabajando".to_owned(),
                        detail: String::new(),
                        current: 0,
                        total: 1,
                    });
                    ui.add_space(24.0);
                    ui.heading(&ev.stage);
                    ui.add_space(6.0);
                    let frac = if ev.total > 0 {
                        (ev.current as f32 / ev.total as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    ui.add(egui::ProgressBar::new(frac).show_percentage().animate(true));
                    ui.add_space(8.0);
                    ui.label(&ev.detail);
                }

                Screen::ClubPreview { club_idx, report } => {
                    let club_idx = *club_idx;
                    let report = report.clone();
                    let snap = report.club_previews.first().cloned();

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let title = snap
                            .as_ref()
                            .map(|s| format!("Vista previa PES 6 — {}", s.club_name))
                            .unwrap_or_else(|| format!("Vista previa PES 6 — Club #{club_idx}"));
                        ui.heading(
                            egui::RichText::new(title).color(egui::Color32::from_rgb(120, 205, 255)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Volver").clicked() {
                                self.screen = Screen::Setup;
                                return;
                            }
                            if ui
                                .button(
                                    egui::RichText::new("Guardar este equipo")
                                        .strong()
                                        .color(egui::Color32::from_rgb(100, 220, 130)),
                                )
                                .clicked()
                            {
                                self.start_run_for(false, Some(club_idx));
                                return;
                            }
                        });
                    });

                    if let Some(snap) = snap {
                        let form_txt = snap
                            .formation
                            .as_deref()
                            .unwrap_or("Formación actual del OF");
                        ui.label(
                            egui::RichText::new(format!(
                                "Fuente: {}  |  Formación: {}  |  Traspasos: {}  |  Creados: {}  |  Dorsales: {}  |  Stats: {}",
                                snap.source,
                                form_txt,
                                report.transfers_applied.len(),
                                report.players_created.len(),
                                report.shirts_updated,
                                report.stats_updated.len(),
                            ))
                            .small(),
                        );
                        ui.add_space(6.0);

                        ui.columns(2, |cols| {
                            // Left column: 2D PES 6 Pitch (Cancha)
                            cols[0].label(egui::RichText::new("Once titular en cancha (PES 6)").strong());
                            let pitch_size = egui::vec2(cols[0].available_width().min(370.0), 430.0);
                            let (rect, _resp) = cols[0].allocate_exact_size(
                                pitch_size,
                                egui::Sense::hover(),
                            );
                            let painter = cols[0].painter();

                            // Grass background + alternating stripes
                            painter.rect_filled(rect, 6.0, egui::Color32::from_rgb(28, 108, 52));
                            let stripe_h = rect.height() / 8.0;
                            for s in 0..8 {
                                if s % 2 == 1 {
                                    let r = egui::Rect::from_min_max(
                                        egui::pos2(rect.left(), rect.top() + s as f32 * stripe_h),
                                        egui::pos2(rect.right(), rect.top() + (s + 1) as f32 * stripe_h),
                                    );
                                    painter.rect_filled(r, 0.0, egui::Color32::from_rgb(33, 120, 58));
                                }
                            }
                            let line_stroke = egui::Stroke::new(
                                1.5,
                                egui::Color32::from_rgba_unmultiplied(235, 245, 235, 170),
                            );
                            let inner = rect.shrink(10.0);
                            painter.rect_stroke(inner, 2.0, line_stroke, egui::StrokeKind::Inside);
                            // Halfway line & center circle
                            let mid_y = inner.center().y;
                            painter.line_segment(
                                [egui::pos2(inner.left(), mid_y), egui::pos2(inner.right(), mid_y)],
                                line_stroke,
                            );
                            painter.circle_stroke(inner.center(), inner.width() * 0.14, line_stroke);
                            // Top & bottom penalty boxes
                            let box_w = inner.width() * 0.56;
                            let box_h = inner.height() * 0.15;
                            painter.rect_stroke(
                                egui::Rect::from_min_size(
                                    egui::pos2(inner.center().x - box_w * 0.5, inner.top()),
                                    egui::vec2(box_w, box_h),
                                ),
                                0.0,
                                line_stroke,
                                egui::StrokeKind::Inside,
                            );
                            painter.rect_stroke(
                                egui::Rect::from_min_size(
                                    egui::pos2(inner.center().x - box_w * 0.5, inner.bottom() - box_h),
                                    egui::vec2(box_w, box_h),
                                ),
                                0.0,
                                line_stroke,
                                egui::StrokeKind::Inside,
                            );

                            // Plot 11 starters using Konami coordinates (x: 4..44 bottom->top, y: 16..88 left->right)
                            for p in snap.slots.iter().filter(|s| s.slot_index < 11) {
                                let nx = ((f32::from(p.pitch_y) - 10.0) / 84.0).clamp(0.08, 0.92);
                                let ny = (1.0 - (f32::from(p.pitch_x) - 2.0) / 44.0).clamp(0.08, 0.93);
                                let pos = egui::pos2(
                                    inner.left() + nx * inner.width(),
                                    inner.top() + ny * inner.height(),
                                );
                                let dot_color = match p.form_role.as_str() {
                                    "GK" => egui::Color32::from_rgb(235, 190, 45),
                                    "CB" | "CWP" | "SB" | "WB" => egui::Color32::from_rgb(65, 150, 240),
                                    "DMF" | "CMF" | "SMF" | "AMF" => egui::Color32::from_rgb(75, 205, 120),
                                    _ => egui::Color32::from_rgb(235, 85, 85),
                                };
                                painter.circle_filled(pos, 11.5, dot_color);
                                painter.circle_stroke(
                                    pos,
                                    11.5,
                                    egui::Stroke::new(
                                        if p.is_captain { 2.2 } else { 1.2 },
                                        if p.is_captain {
                                            egui::Color32::from_rgb(255, 235, 90)
                                        } else {
                                            egui::Color32::WHITE
                                        },
                                    ),
                                );
                                let num_str = if p.shirt_number > 0 {
                                    p.shirt_number.to_string()
                                } else {
                                    "-".to_owned()
                                };
                                painter.text(
                                    pos,
                                    egui::Align2::CENTER_CENTER,
                                    num_str,
                                    egui::FontId::proportional(10.5),
                                    egui::Color32::from_rgb(15, 20, 25),
                                );
                                let cap_tag = if p.is_captain { " (C)" } else { "" };
                                let label_txt = format!("{} {}{}", p.form_role, p.name, cap_tag);
                                let label_pos = egui::pos2(pos.x, pos.y + 16.0);
                                painter.text(
                                    egui::pos2(label_pos.x + 1.0, label_pos.y + 1.0),
                                    egui::Align2::CENTER_TOP,
                                    &label_txt,
                                    egui::FontId::proportional(10.0),
                                    egui::Color32::from_rgba_unmultiplied(0, 0, 0, 210),
                                );
                                painter.text(
                                    label_pos,
                                    egui::Align2::CENTER_TOP,
                                    label_txt,
                                    egui::FontId::proportional(10.0),
                                    egui::Color32::WHITE,
                                );
                            }

                            // Right column: Full PES 6 Squad (Titulares + Suplentes)
                            cols[1].label(
                                egui::RichText::new(format!(
                                    "Plantel completo ({} jugadores)",
                                    snap.slots.len()
                                ))
                                .strong(),
                            );
                            egui::ScrollArea::vertical()
                                .id_salt("club_preview_squad")
                                .max_height(430.0)
                                .show(&mut cols[1], |ui| {
                                    ui.label(
                                        egui::RichText::new("Titulares (1-11)")
                                            .small()
                                            .strong()
                                            .color(egui::Color32::from_rgb(100, 210, 120)),
                                    );
                                    for p in snap.slots.iter().filter(|s| s.slot_index < 11) {
                                        let num = if p.shirt_number > 0 {
                                            format!("#{:>2}", p.shirt_number)
                                        } else {
                                            " --".to_owned()
                                        };
                                        let cap = if p.is_captain { " (C)" } else { "" };
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{num}  {:<3}  {:<16}  {}a  OVR {:>2}{cap}",
                                                p.form_role, p.name, p.age, p.overall
                                            ))
                                            .monospace()
                                            .small(),
                                        );
                                    }
                                    ui.add_space(6.0);
                                    ui.separator();
                                    ui.label(
                                        egui::RichText::new("Suplentes / Reservas (12-32)")
                                            .small()
                                            .strong()
                                            .color(egui::Color32::from_rgb(175, 200, 230)),
                                    );
                                    for p in snap.slots.iter().filter(|s| s.slot_index >= 11) {
                                        let num = if p.shirt_number > 0 {
                                            format!("#{:>2}", p.shirt_number)
                                        } else {
                                            " --".to_owned()
                                        };
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{num}  {:<3}  {:<16}  {}a  OVR {:>2}",
                                                p.reg_pos, p.name, p.age, p.overall
                                            ))
                                            .monospace()
                                            .small(),
                                        );
                                    }
                                });
                        });

                        ui.add_space(6.0);
                        egui::CollapsingHeader::new("Ver detalle de cambios aplicados")
                            .id_salt("club_preview_changes_log")
                            .default_open(false)
                            .show(ui, |ui| {
                                let txt = report.render_text();
                                egui::ScrollArea::vertical()
                                    .max_height(140.0)
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::TextEdit::multiline(&mut txt.as_str())
                                                .font(egui::TextStyle::Monospace)
                                                .desired_width(f32::INFINITY),
                                        );
                                    });
                            });
                    }
                }

                Screen::Result(report) => {
                    let report = report.clone();
                    ui.add_space(8.0);
                    let title = if report.preview {
                        "Vista previa completada (no se modificó el archivo)"
                    } else {
                        "¡Option File actualizado correctamente!"
                    };
                    ui.heading(
                        egui::RichText::new(title).color(egui::Color32::from_rgb(100, 210, 120)),
                    );
                    ui.add_space(6.0);
                    ui.label(format!(
                        "Clubes: {}/{} emparejados ({} actualizados con datos en vivo)",
                        report.matched_clubs, report.total_clubs_in_save, report.scraped_clubs
                    ));
                    ui.label(format!(
                        "Traspasos: {} ({} contrastados)  |  Bio: {}  |  Stats ajustadas: {}  |  Creados: {}",
                        report.transfers_applied.len(),
                        report.corroborated_transfers.len(),
                        report.players_updated.len(),
                        report.stats_updated.len(),
                        report.players_created.len(),
                    ));
                    ui.label(format!(
                        "Dorsales: {}  |  Formaciones: {}  |  Capitanes: {}  |  Alineaciones: {}",
                        report.shirts_updated,
                        report.formations_updated.len(),
                        report.captains_updated.len(),
                        report.lineups_optimized,
                    ));

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if let Some(ref rpath) = report.report_path {
                            if ui.button("Abrir reporte completo").clicked() {
                                let _ = opener::open(rpath);
                            }
                        }
                        if ui.button("Abrir carpeta de backups").clicked() {
                            let _ = std::fs::create_dir_all(backups_dir());
                            let _ = opener::open(backups_dir());
                        }
                        if ui.button("Volver").clicked() {
                            self.screen = Screen::Setup;
                            self.refresh_summary();
                            return;
                        }
                    });

                    ui.add_space(8.0);
                    ui.separator();
                    let full_text = report.render_text();
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut full_text.as_str())
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                }

                Screen::Error(err) => {
                    let msg = err.clone();
                    ui.add_space(16.0);
                    ui.heading(
                        egui::RichText::new("Error durante la actualización")
                            .color(egui::Color32::from_rgb(240, 100, 100)),
                    );
                    ui.add_space(8.0);
                    ui.label(msg);
                    ui.add_space(12.0);
                    if ui.button("Volver").clicked() {
                        self.screen = Screen::Setup;
                    }
                }
            }
        });
    }
}

pub fn launch_gui(initial_save: Option<PathBuf>) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([820.0, 680.0])
            .with_min_inner_size([660.0, 540.0]),
        ..Default::default()
    };
    eframe::run_native(
        "PES 6 Daily Edit",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(Pes6App::new(initial_save)))
        }),
    )
}
