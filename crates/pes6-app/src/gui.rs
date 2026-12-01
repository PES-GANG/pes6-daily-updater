//! Desktop GUI for PES 6 Daily Edit (`eframe` / `egui`).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui;
use pes6_engine::{ProgressEvent, RunReport, UpdateOptions, backups_dir, discover_option_files};
use pes6_save::{OptionFile, Pes6LeagueGroup};

enum Screen {
    Setup,
    Running {
        progress: Arc<Mutex<ProgressEvent>>,
        result: Arc<Mutex<Option<Result<RunReport, String>>>>,
    },
    Result(RunReport),
    Error(String),
}

struct FileSummary {
    clubs: usize,
    named_players: usize,
    free_slots: usize,
    leagues: Vec<Pes6LeagueGroup>,
}

pub struct Pes6App {
    screen: Screen,
    options: UpdateOptions,
    full_update: bool,
    all_clubs: bool,
    selected_club_ids: HashSet<usize>,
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

        let mut app = Self {
            screen: Screen::Setup,
            options,
            full_update: true,
            all_clubs: true,
            selected_club_ids: HashSet::new(),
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
                let leagues = of.club_leagues();
                let clubs = leagues.iter().map(|l| l.clubs.len()).sum();
                let players = of.players();
                let named_players = players.iter().filter(|p| !p.is_unused_slot()).count();
                let free_slots = of.available_creation_slots();
                // Pre-select all clubs when loading a new Option File
                self.selected_club_ids = leagues
                    .iter()
                    .flat_map(|l| l.clubs.iter().map(|c| c.club.index))
                    .collect();
                self.file_summary = Some(Ok(FileSummary {
                    clubs,
                    named_players,
                    free_slots,
                    leagues,
                }));
            }
            Err(e) => {
                self.selected_club_ids.clear();
                self.file_summary = Some(Err(e.to_string()));
            }
        }
    }

    fn start_run(&mut self, preview: bool) {
        self.options.save_path = PathBuf::from(self.save_input.trim());
        self.options.preview = preview;
        if self.full_update {
            self.options.set_full(true);
        }
        self.options.selected_clubs = if self.all_clubs {
            None
        } else {
            let mut ids: Vec<usize> = self.selected_club_ids.iter().copied().collect();
            ids.sort_unstable();
            Some(ids)
        };

        let progress = Arc::new(Mutex::new(ProgressEvent {
            stage: "Iniciando".to_owned(),
            detail: "Preparando actualización...".to_owned(),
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

        self.screen = Screen::Running { progress, result };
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
            let finished = if let Screen::Running { result, .. } = &self.screen {
                result.lock().ok().and_then(|mut g| g.take())
            } else {
                None
            };
            if let Some(outcome) = finished {
                match outcome {
                    Ok(report) => self.screen = Screen::Result(report),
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
                                .desired_width(490.0)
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
                            ui.label(
                                egui::RichText::new(format!(
                                    "✓ Option File válido — {} clubes en {} ligas, {} jugadores, {} slots libres",
                                    sum.clubs,
                                    sum.leagues.len(),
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

                    ui.add_space(8.0);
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
                                &mut self.options.cross_check_sources,
                                "Contrastar con otras fuentes (Transfermarkt, Wikipedia, Sofascore, BeSoccer, Soccerway, Sortitoutsi)",
                            );
                            ui.checkbox(
                                &mut self.options.player_data,
                                "Actualizar datos de jugadores (edad, nacionalidad, posición)",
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

                    // League-grouped club selector
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Equipos a actualizar:").strong());
                        ui.radio_value(&mut self.all_clubs, true, "Todos los equipos");
                        ui.radio_value(
                            &mut self.all_clubs,
                            false,
                            "Elegir equipos puntuales por liga",
                        );
                    });

                    if !self.all_clubs {
                        if let Some(Ok(sum)) = &self.file_summary {
                            let leagues = sum.leagues.clone();
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.club_search)
                                        .desired_width(220.0)
                                        .hint_text("Buscar equipo..."),
                                );
                                if ui.button("Todos").clicked() {
                                    self.selected_club_ids = leagues
                                        .iter()
                                        .flat_map(|l| l.clubs.iter().map(|c| c.club.index))
                                        .collect();
                                }
                                if ui.button("Ninguno").clicked() {
                                    self.selected_club_ids.clear();
                                }
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} seleccionados",
                                        self.selected_club_ids.len()
                                    ))
                                    .weak(),
                                );
                            });

                            let query = self.club_search.trim().to_lowercase();
                            ui.add_space(4.0);
                            egui::ScrollArea::vertical()
                                .id_salt("league_club_selector")
                                .max_height(220.0)
                                .show(ui, |ui| {
                                    for (l_idx, league) in leagues.iter().enumerate() {
                                        let matching: Vec<_> = league
                                            .clubs
                                            .iter()
                                            .filter(|c| {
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
                                        let header = format!(
                                            "{} ({}/{})",
                                            league.name,
                                            sel_in_league,
                                            league.clubs.len()
                                        );
                                        let collapsing = egui::CollapsingHeader::new(header)
                                            .id_salt(("league_hdr", l_idx))
                                            .default_open(!query.is_empty() || l_idx == 0);
                                        collapsing.show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                if ui.small_button("Toda la liga").clicked() {
                                                    for c in &league.clubs {
                                                        self.selected_club_ids.insert(c.club.index);
                                                    }
                                                }
                                                if ui.small_button("Quitar liga").clicked() {
                                                    for c in &league.clubs {
                                                        self.selected_club_ids
                                                            .remove(&c.club.index);
                                                    }
                                                }
                                            });
                                            egui::Grid::new(("league_grid", l_idx))
                                                .num_columns(2)
                                                .spacing([18.0, 2.0])
                                                .show(ui, |ui| {
                                                    for (i, item) in matching.iter().enumerate() {
                                                        let id = item.club.index;
                                                        let mut checked =
                                                            self.selected_club_ids.contains(&id);
                                                        let label = format!(
                                                            "{} ({})",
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
                                                        if i % 2 == 1 {
                                                            ui.end_row();
                                                        }
                                                    }
                                                });
                                        });
                                    }
                                });
                        }
                    }

                    ui.add_space(12.0);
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

                    ui.add_space(10.0);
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
                        "Traspasos: {} ({} contrastados)  |  Datos actualizados: {}  |  Jugadores creados: {}",
                        report.transfers_applied.len(),
                        report.corroborated_transfers.len(),
                        report.players_updated.len(),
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
            .with_inner_size([680.0, 620.0])
            .with_min_inner_size([560.0, 480.0]),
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
