//! Desktop GUI for PES 6 Daily Edit (`eframe` / `egui`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui;
use pes6_engine::{
    FotmobMatchPreview, ProgressEvent, RunReport, TransfermarktClubRef, UpdateOptions,
    app_data_dir, backups_dir, discover_option_files,
    load_manual_fotmob_ids, load_transfermarkt_clubs,
    parse_fotmob_id_input, parse_transfermarkt_club_url, preview_fotmob_matches,
    save_manual_fotmob_ids, save_transfermarkt_clubs, load_flashscore_teams,
    parse_flashscore_team_url, save_flashscore_teams,
};
use pes6_engine::ai_import::{self, AiStore, PromptClub};
use pes6_save::{OptionFile, Pes6Club, Pes6LeagueClub, Pes6LeagueGroup};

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
    club_emblems: HashMap<usize, (usize, usize, Vec<u8>)>,
    /// Current squad of every club (name, PES 6 position) and its league, for AI prompts.
    club_squads: HashMap<usize, Vec<(String, String)>>,
    club_league: HashMap<usize, String>,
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
    /// Club indices explicitly unlinked from FotMob by clicking `X`.
    unlinked_clubs: HashSet<usize>,
    /// Persisted manual FotMob IDs keyed by lowercase club name (`0` = explicitly unlinked).
    saved_manual_ids: HashMap<String, i64>,
    /// Persisted user-linked Transfermarkt club URLs keyed by lowercase club name.
    tm_clubs: HashMap<String, TransfermarktClubRef>,
    /// PES6.exe checked for the ml5000 patch, and its status.
    pes6_exe: Option<std::path::PathBuf>,
    ml5000: pes6_engine::exe_patch::Ml5000Status,
    /// Clubs whose data was imported from an AI answer (`ai_imports.json`).
    ai_store: AiStore,
    /// "Importar respuesta de IA" window: open, pasted text, last result lines.
    ai_window_open: bool,
    ai_text: String,
    ai_result: Vec<String>,
    /// Last "prompt copied" notice.
    ai_notice: Option<String>,
    club_search: String,
    save_input: String,
    file_summary: Option<Result<FileSummary, String>>,
    /// GPU texture cache for embedded PES 6 Option File club emblems.
    emblem_textures: HashMap<usize, egui::TextureHandle>,
    /// Background-fetched FotMob PNG logos (`fotmob_id -> Option<(w, h, rgba)>`).
    fotmob_logos: Arc<Mutex<HashMap<i64, Option<(usize, usize, Vec<u8>)>>>>,
    /// FotMob IDs whose logo download has already been kicked off.
    fotmob_logo_requested: HashSet<i64>,
    /// GPU texture cache for downloaded FotMob club logos.
    fotmob_logo_textures: HashMap<i64, egui::TextureHandle>,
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
        let settings = pes6_engine::load_settings();
        options.formation_mode = settings.formation_mode;
        options.new_player_ids = settings.new_player_ids;
        let pes6_exe = settings
            .pes6_exe
            .clone()
            .filter(|p| p.is_file())
            .or_else(|| pes6_engine::exe_patch::guess_pes6_exe(&options.save_path));
        let ml5000 = pes6_exe
            .as_deref()
            .map(pes6_engine::exe_patch::ml5000_status)
            .unwrap_or(pes6_engine::exe_patch::Ml5000Status::Unknown);

        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime"),
        );

        let saved_manual_ids = load_manual_fotmob_ids();
        let tm_clubs = load_transfermarkt_clubs();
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
            tm_clubs,
            pes6_exe,
            ml5000,
            ai_store: ai_import::load_ai_imports(),
            ai_window_open: false,
            ai_text: String::new(),
            ai_result: Vec::new(),
            ai_notice: None,
            club_search: String::new(),
            save_input,
            file_summary: None,
            emblem_textures: HashMap::new(),
            fotmob_logos: Arc::new(Mutex::new(HashMap::new())),
            fotmob_logo_requested: HashSet::new(),
            fotmob_logo_textures: HashMap::new(),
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
                // Load real 64x64 in-game club crests:
                // 1. Default/patch crests from `unnamed_536.bin` (kitserver\dat\0_text.afs or dat\0_text.afs)
                // 2. Override with any custom emblem embedded directly in the Option File
                let mut club_emblems = discover_pes6_bin_emblems(&path);
                for c in &raw_clubs {
                    if let Some(rgba) = of.club_emblem_rgba(c.index) {
                        club_emblems.insert(c.index, rgba);
                    }
                }
                self.emblem_textures.clear();
                // Start with no clubs checked so the user picks specific teams deliberately
                self.selected_club_ids.clear();
                let club_squads: HashMap<usize, Vec<(String, String)>> = raw_clubs
                    .iter()
                    .map(|c| {
                        let squad = of
                            .club_squad(c.index)
                            .iter()
                            .filter_map(|e| of.player(e.player_id))
                            .map(|p| (p.name.clone(), p.reg_pos.label().to_owned()))
                            .collect();
                        (c.index, squad)
                    })
                    .collect();
                let club_league: HashMap<usize, String> = leagues
                    .iter()
                    .flat_map(|l| l.clubs.iter().map(|c| (c.club.index, l.name.clone())))
                    .collect();
                self.file_summary = Some(Ok(FileSummary {
                    clubs,
                    named_players,
                    free_slots,
                    leagues,
                    all_clubs_editor,
                    fotmob_matches,
                    club_emblems,
                    club_squads,
                    club_league,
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

        let progress = Arc::new(Mutex::new(ProgressEvent {
            stage: if single_club.is_some() && preview {
                "Loading preview".to_owned()
            } else {
                "Iniciando".to_owned()
            },
            detail: if single_club.is_some() && preview {
                "Fetching live data and building PES 6 squad...".to_owned()
            } else {
                "Preparing update...".to_owned()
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

    fn ensure_pes6_emblem(
        &mut self,
        ctx: &egui::Context,
        club_idx: usize,
        club_emblems: &HashMap<usize, (usize, usize, Vec<u8>)>,
    ) -> Option<egui::TextureId> {
        if let Some(tex) = self.emblem_textures.get(&club_idx) {
            return Some(tex.id());
        }
        let (w, h, rgba) = club_emblems.get(&club_idx)?;
        let img = egui::ColorImage::from_rgba_unmultiplied([*w, *h], rgba);
        let tex = ctx.load_texture(
            format!("pes6_emblem_{club_idx}"),
            img,
            egui::TextureOptions::LINEAR,
        );
        let tid = tex.id();
        self.emblem_textures.insert(club_idx, tex);
        Some(tid)
    }

    fn ensure_remote_logo(
        &mut self,
        ctx: &egui::Context,
        cache_key: i64,
        cache_filename: String,
        url: String,
    ) -> Option<egui::TextureId> {
        if let Some(tex) = self.fotmob_logo_textures.get(&cache_key) {
            return Some(tex.id());
        }
        if let Ok(guard) = self.fotmob_logos.lock() {
            if let Some(entry) = guard.get(&cache_key) {
                if let Some((w, h, rgba)) = entry {
                    let img = egui::ColorImage::from_rgba_unmultiplied([*w, *h], rgba);
                    let tex = ctx.load_texture(
                        format!("remote_logo_{cache_key}"),
                        img,
                        egui::TextureOptions::LINEAR,
                    );
                    let tid = tex.id();
                    self.fotmob_logo_textures.insert(cache_key, tex);
                    return Some(tid);
                }
                return None;
            }
        }
        if self.fotmob_logo_requested.insert(cache_key) {
            let logos = self.fotmob_logos.clone();
            let repaint_ctx = ctx.clone();
            self.runtime.spawn(async move {
                let cache_path = app_data_dir()
                    .join("cache")
                    .join("logos")
                    .join(cache_filename);
                let bytes = if let Ok(b) = std::fs::read(&cache_path) {
                    Some(b)
                } else {
                    match reqwest::get(&url).await {
                        Ok(resp) if resp.status().is_success() => {
                            if let Ok(b) = resp.bytes().await {
                                if let Some(parent) = cache_path.parent() {
                                    let _ = std::fs::create_dir_all(parent);
                                }
                                let _ = std::fs::write(&cache_path, &b);
                                Some(b.to_vec())
                            } else {
                                None
                            }
                        }
                        _ => None,
                    }
                };
                let decoded = bytes.and_then(|b| {
                    let dyn_img = image::load_from_memory(&b).ok()?;
                    let rgba = dyn_img.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    Some((w as usize, h as usize, rgba.into_raw()))
                });
                if let Ok(mut guard) = logos.lock() {
                    guard.insert(cache_key, decoded);
                }
                repaint_ctx.request_repaint();
            });
        }
        None
    }

    fn ensure_fotmob_logo(&mut self, ctx: &egui::Context, fm_id: i64) -> Option<egui::TextureId> {
        self.ensure_remote_logo(
            ctx,
            fm_id,
            format!("{fm_id}.png"),
            format!("https://images.fotmob.com/image_resources/logo/teamlogo/{fm_id}.png"),
        )
    }

    fn ensure_tm_logo(&mut self, ctx: &egui::Context, verein_id: i64) -> Option<egui::TextureId> {
        self.ensure_remote_logo(
            ctx,
            -verein_id.abs(),
            format!("tm_{verein_id}.png"),
            format!("https://tmssl.akamaized.net/images/wappen/head/{verein_id}.png"),
        )
    }

    /// Clubs of the loaded save as prompt input (current squad and league).
    fn prompt_clubs(&self, indices: &[usize]) -> Vec<PromptClub> {
        let Some(Ok(sum)) = &self.file_summary else {
            return Vec::new();
        };
        indices
            .iter()
            .filter_map(|idx| {
                let club = sum.all_clubs_editor.iter().find(|c| c.club.index == *idx)?;
                Some(PromptClub {
                    index: *idx,
                    name: club.club.name.clone(),
                    league: sum.club_league.get(idx).cloned().unwrap_or_default(),
                    players: sum.club_squads.get(idx).cloned().unwrap_or_default(),
                })
            })
            .collect()
    }

    /// Build the AI prompt for these clubs and put it on the clipboard.
    fn copy_ai_prompt(&mut self, ctx: &egui::Context, indices: &[usize]) {
        let clubs = self.prompt_clubs(indices);
        if clubs.is_empty() {
            return;
        }
        ctx.copy_text(ai_import::build_prompt_today(&clubs));
        self.ai_notice = Some(format!(
            "Prompt copiado ({} club(es)). Pégalo en ChatGPT, Gemini o Claude con búsqueda web activada; \
             luego copia la respuesta y usa \"Importar respuesta de IA\".",
            clubs.len()
        ));
    }

    /// The "Importar respuesta de IA" window.
    fn show_ai_window(&mut self, ctx: &egui::Context) {
        if !self.ai_window_open {
            return;
        }
        let mut open = true;
        egui::Window::new("Importar respuesta de IA")
            .open(&mut open)
            .default_width(560.0)
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(
                        "Pega aquí la respuesta completa de la IA (puede traer ```json o texto alrededor). \
                         Los datos se usan solo para clubes sin FotMob ni Transfermarkt y siempre pasan por la vista previa.",
                    )
                    .small(),
                );
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.ai_text)
                            .desired_rows(12)
                            .desired_width(f32::INFINITY)
                            .code_editor(),
                    );
                });
                ui.horizontal(|ui| {
                    if ui.button("Importar").clicked() {
                        let save_clubs: Vec<(usize, String)> = match &self.file_summary {
                            Some(Ok(sum)) => sum
                                .all_clubs_editor
                                .iter()
                                .map(|c| (c.club.index, c.club.name.clone()))
                                .collect(),
                            _ => Vec::new(),
                        };
                        self.ai_result = match ai_import::parse_response(&self.ai_text) {
                            Ok((clubs, warnings)) => {
                                let mut lines = ai_import::import_into_store(
                                    &mut self.ai_store,
                                    clubs,
                                    &save_clubs,
                                    ai_import::now_utc(),
                                );
                                ai_import::save_ai_imports(&self.ai_store);
                                lines.extend(warnings.into_iter().map(|w| format!("! {w}")));
                                self.ai_text.clear();
                                lines
                            }
                            Err(e) => vec![format!("✗ {e}")],
                        };
                    }
                    if ui.button("Limpiar").clicked() {
                        self.ai_text.clear();
                        self.ai_result.clear();
                    }
                    ui.label(
                        egui::RichText::new(format!(
                            "{} club(es) con datos de IA guardados",
                            self.ai_store.clubs.len()
                        ))
                        .small()
                        .weak(),
                    );
                });
                for line in &self.ai_result {
                    let color = if line.starts_with('✓') {
                        egui::Color32::from_rgb(100, 210, 120)
                    } else if line.starts_with('✗') {
                        egui::Color32::from_rgb(240, 110, 110)
                    } else {
                        egui::Color32::from_rgb(230, 190, 90)
                    };
                    ui.label(egui::RichText::new(line).small().color(color));
                }
            });
        if !open {
            self.ai_window_open = false;
        }
    }

    fn render_club_fotmob_controls(
        &mut self,
        ui: &mut egui::Ui,
        club: &Pes6Club,
        player_count: usize,
        fm_map: &HashMap<usize, FotmobMatchPreview>,
        club_emblems: &HashMap<usize, (usize, usize, Vec<u8>)>,
        input_width: f32,
        hint_text: &str,
    ) -> Option<usize> {
        let id = club.index;
        let mut preview_requested = None;
        let key = club.name.trim().to_lowercase();
        let manual_id = self
            .custom_inputs
            .get(&id)
            .and_then(|s| parse_fotmob_id_input(s));

        if let Some(tm) = self.tm_clubs.get(&key).cloned() {
            let url = format!(
                "https://www.transfermarkt.com/{}/leistungsdaten/verein/{}",
                tm.slug, tm.verein_id
            );
            let link = ui.link(
                egui::RichText::new(format!("★ TM #{}", tm.verein_id))
                    .small()
                    .color(egui::Color32::from_rgb(195, 145, 255)),
            );
            if link.hovered() {
                let ctx = ui.ctx().clone();
                let pes6_tex = self.ensure_pes6_emblem(&ctx, id, club_emblems);
                let tm_key = -tm.verein_id.abs();
                let tm_tex = self.ensure_tm_logo(&ctx, tm.verein_id);
                let tm_loading = self.fotmob_logo_requested.contains(&tm_key)
                    && self
                        .fotmob_logos
                        .lock()
                        .map(|g| !g.contains_key(&tm_key))
                        .unwrap_or(false);
                let tm_label = tm.slug.replace('-', " ");
                link.clone().on_hover_ui(|ui| {
                    draw_club_comparison_tooltip(
                        ui,
                        "★ Transfermarkt (country/division + minutes)",
                        egui::Color32::from_rgb(195, 145, 255),
                        club,
                        pes6_tex,
                        "En Transfermarkt",
                        &tm_label,
                        tm_tex,
                        tm_loading,
                    );
                });
            }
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
                .on_hover_text("Eliminar enlace de Transfermarkt")
                .clicked()
            {
                self.tm_clubs.remove(&key);
                self.custom_inputs.remove(&id);
                save_transfermarkt_clubs(&self.tm_clubs);
            }
        } else if let Some(m_id) = manual_id {
            let url = format!("https://www.fotmob.com/teams/{m_id}/overview");
            let link = ui.link(
                egui::RichText::new(format!("★ Manual #{m_id}"))
                    .small()
                    .color(egui::Color32::from_rgb(100, 195, 255)),
            );
            if link.hovered() {
                let ctx = ui.ctx().clone();
                let pes6_tex = self.ensure_pes6_emblem(&ctx, id, club_emblems);
                let fm_tex = self.ensure_fotmob_logo(&ctx, m_id);
                let fm_loading = self.fotmob_logo_requested.contains(&m_id)
                    && self
                        .fotmob_logos
                        .lock()
                        .map(|g| !g.contains_key(&m_id))
                        .unwrap_or(false);
                link.clone().on_hover_ui(|ui| {
                    draw_club_comparison_tooltip(
                        ui,
                        "★ ID Manual de FotMob",
                        egui::Color32::from_rgb(100, 195, 255),
                        club,
                        pes6_tex,
                        "En FotMob",
                        &format!("FotMob #{m_id}"),
                        fm_tex,
                        fm_loading,
                    );
                });
            }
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
            let fm_id = m.fotmob_id;
            let url = format!("https://www.fotmob.com/teams/{fm_id}/overview");
            let (badge_text, badge_color, header_txt) = if m.needs_review {
                (
                    format!("⚠ FotMob #{fm_id}"),
                    egui::Color32::from_rgb(245, 195, 70),
                    format!("⚠ Revisar ({})", m.reason),
                )
            } else {
                (
                    format!("✓ FotMob #{fm_id}"),
                    egui::Color32::from_rgb(100, 210, 120),
                    "✓ Coincidencia exacta".to_owned(),
                )
            };
            let link = ui.link(egui::RichText::new(badge_text).small().color(badge_color));
            if link.hovered() {
                let ctx = ui.ctx().clone();
                let pes6_tex = self.ensure_pes6_emblem(&ctx, id, club_emblems);
                let fm_tex = self.ensure_fotmob_logo(&ctx, fm_id);
                let fm_loading = self.fotmob_logo_requested.contains(&fm_id)
                    && self
                        .fotmob_logos
                        .lock()
                        .map(|g| !g.contains_key(&fm_id))
                        .unwrap_or(false);
                let fm_name = m.fotmob_name.clone();
                link.clone().on_hover_ui(|ui| {
                    draw_club_comparison_tooltip(
                        ui,
                        &header_txt,
                        badge_color,
                        club,
                        pes6_tex,
                        "En FotMob",
                        &fm_name,
                        fm_tex,
                        fm_loading,
                    );
                });
            }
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
                .on_hover_text("Unlink FotMob mapping (if club is mismatched)")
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
                if let Some(fs_link) = parse_flashscore_team_url(entry) {
                    let mut links = load_flashscore_teams();
                    links.insert(key, fs_link);
                    save_flashscore_teams(&links);
                } else if let Some(tm_ref) = parse_transfermarkt_club_url(entry) {
                    self.unlinked_clubs.remove(&id);
                    self.tm_clubs.insert(key, tm_ref);
                    save_transfermarkt_clubs(&self.tm_clubs);
                } else if let Some(fm_id) = parse_fotmob_id_input(entry) {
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
                .on_hover_text("Preview how this team will look in PES 6 (dry run)")
                .clicked()
            {
                preview_requested = Some(id);
            }
            if ui
                .small_button(
                    egui::RichText::new("TM")
                        .small()
                        .color(egui::Color32::from_rgb(195, 145, 255)),
                )
                .on_hover_text(format!("Search \"{}\" on Transfermarkt", club.name))
                .clicked()
            {
                let q = club.name.trim().replace(' ', "+");
                let _ = opener::open(format!(
                    "https://www.transfermarkt.com/schnellsuche/ergebnis/schnellsuche?query={q}"
                ));
            }
            let has_ai = self.ai_store.clubs.contains_key(&id);
            if ui
                .small_button(
                    egui::RichText::new(if has_ai { "IA ✓" } else { "IA" })
                        .small()
                        .color(egui::Color32::from_rgb(240, 180, 90)),
                )
                .on_hover_text(if has_ai {
                    "Tiene datos importados de IA (se usan si no hay FotMob ni Transfermarkt). Clic: copiar de nuevo el prompt de este club"
                } else {
                    "Copiar el prompt de IA de este club (para ChatGPT, Gemini o Claude)"
                })
                .clicked()
            {
                let ctx = ui.ctx().clone();
                self.copy_ai_prompt(&ctx, &[id]);
            }
        }
        preview_requested
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_club_comparison_tooltip(
    ui: &mut egui::Ui,
    header: &str,
    header_color: egui::Color32,
    club: &Pes6Club,
    pes6_tex: Option<egui::TextureId>,
    remote_title: &str,
    remote_name: &str,
    remote_tex: Option<egui::TextureId>,
    remote_loading: bool,
) {
    ui.set_max_width(240.0);
    ui.label(
        egui::RichText::new(header)
            .small()
            .strong()
            .color(header_color),
    );
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        // Left: In-game PES 6 logo (unnamed_536.bin or OF emblem or real OF colors)
        ui.allocate_ui(egui::vec2(108.0, 96.0), |ui| {
            ui.vertical(|ui| {
                ui.label(egui::RichText::new("En PES 6").small().weak());
                if let Some(tid) = pes6_tex {
                    ui.add(egui::Image::new(egui::load::SizedTexture::new(
                        tid,
                        egui::vec2(52.0, 52.0),
                    )));
                } else {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(52.0, 52.0), egui::Sense::hover());
                    let p = ui.painter();
                    let c1 =
                        egui::Color32::from_rgb(club.color1[0], club.color1[1], club.color1[2]);
                    let c2 =
                        egui::Color32::from_rgb(club.color2[0], club.color2[1], club.color2[2]);
                    let left_half =
                        egui::Rect::from_min_max(rect.min, egui::pos2(rect.center().x, rect.max.y));
                    let right_half =
                        egui::Rect::from_min_max(egui::pos2(rect.center().x, rect.min.y), rect.max);
                    p.rect_filled(left_half, 4.0, c1);
                    p.rect_filled(right_half, 4.0, c2);
                    p.rect_stroke(
                        rect,
                        4.0,
                        egui::Stroke::new(1.5_f32, egui::Color32::from_rgb(220, 220, 225)),
                        egui::StrokeKind::Inside,
                    );
                    p.text(
                        egui::pos2(rect.center().x + 1.0, rect.center().y + 1.0),
                        egui::Align2::CENTER_CENTER,
                        &club.tla,
                        egui::FontId::proportional(13.0),
                        egui::Color32::BLACK,
                    );
                    p.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        &club.tla,
                        egui::FontId::proportional(13.0),
                        egui::Color32::WHITE,
                    );
                }
                ui.label(egui::RichText::new(&club.name).small().strong());
            });
        });

        ui.separator();

        // Right: Remote source PNG logo (FotMob or Transfermarkt)
        ui.allocate_ui(egui::vec2(108.0, 96.0), |ui| {
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(remote_title).small().weak());
                if let Some(tid) = remote_tex {
                    ui.add(egui::Image::new(egui::load::SizedTexture::new(
                        tid,
                        egui::vec2(52.0, 52.0),
                    )));
                } else {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(52.0, 52.0), egui::Sense::hover());
                    let msg = if remote_loading { "..." } else { "N/A" };
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        msg,
                        egui::FontId::proportional(12.0),
                        egui::Color32::GRAY,
                    );
                }
                ui.label(egui::RichText::new(remote_name).small().strong());
            });
        });
    });
    ui.add_space(2.0);
    ui.label(
        egui::RichText::new("Click para abrir en el navegador")
            .small()
            .weak(),
    );
}

/// Decode all 140 real 64x64 in-game club crests from PES 6 `unnamed_536.bin`
/// (either unpacked in `kitserver\dat\0_text.afs\unnamed_536.bin` or packed inside `dat\0_text.afs` entry #536).
fn discover_pes6_bin_emblems(
    save_path: &std::path::Path,
) -> HashMap<usize, (usize, usize, Vec<u8>)> {
    let save_lower = save_path.to_string_lossy().to_lowercase();
    let mut game_dirs: Vec<PathBuf> = Vec::new();

    for anc in save_path.ancestors().take(5) {
        if anc.join("kitserver").is_dir() || anc.join("dat").join("0_text.afs").is_file() {
            game_dirs.push(anc.to_path_buf());
        }
    }

    let roots = [
        PathBuf::from(r"C:\"),
        PathBuf::from(r"D:\"),
        PathBuf::from(r"E:\"),
        PathBuf::from(r"C:\Program Files (x86)\KONAMI"),
        PathBuf::from(r"C:\Program Files\KONAMI"),
        PathBuf::from(r"D:\Games"),
    ];
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            if dir
                .join("kitserver")
                .join("dat")
                .join("0_text.afs")
                .join("unnamed_536.bin")
                .is_file()
                || dir.join("dat").join("0_text.afs").is_file()
            {
                game_dirs.push(dir);
            }
        }
    }

    // Prefer the game installation matching the Option File's patch name (e.g. PECH, Den)
    game_dirs.sort_by_key(|p| {
        let pl = p.to_string_lossy().to_lowercase();
        let has_unpacked = p
            .join("kitserver")
            .join("dat")
            .join("0_text.afs")
            .join("unnamed_536.bin")
            .is_file();
        let matches_pech = save_lower.contains("pech") && pl.contains("pech");
        let matches_den = save_lower.contains("den") && pl.contains("den");
        let name_rank = if matches_pech || matches_den { 0 } else { 1 };
        (name_rank, if has_unpacked { 0 } else { 1 })
    });

    for dir in game_dirs {
        // 1. Unpacked afs2fs `kitserver\dat\0_text.afs\unnamed_536.bin`
        let unpacked = dir
            .join("kitserver")
            .join("dat")
            .join("0_text.afs")
            .join("unnamed_536.bin");
        if let Ok(bytes) = std::fs::read(&unpacked) {
            let parsed = parse_pes6_emblem_bin(&bytes);
            if !parsed.is_empty() {
                return parsed;
            }
        }
        // 2. Packed AFS archive `dat\0_text.afs` entry #536
        let afs_path = dir.join("dat").join("0_text.afs");
        if let Some(bytes) = read_afs_entry(&afs_path, 536) {
            let parsed = parse_pes6_emblem_bin(&bytes);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }

    HashMap::new()
}

fn read_afs_entry(afs_path: &std::path::Path, entry_idx: usize) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(afs_path).ok()?;
    let mut hdr = [0u8; 8];
    f.read_exact(&mut hdr).ok()?;
    if &hdr[0..3] != b"AFS" {
        return None;
    }
    let count = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
    if entry_idx >= count {
        return None;
    }
    f.seek(SeekFrom::Start((8 + entry_idx * 8) as u64)).ok()?;
    let mut rec = [0u8; 8];
    f.read_exact(&mut rec).ok()?;
    let offset = u32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]) as u64;
    let len = u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]) as usize;
    if len == 0 || len > 4 * 1024 * 1024 {
        return None;
    }
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = vec![0u8; len];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn parse_pes6_emblem_bin(data: &[u8]) -> HashMap<usize, (usize, usize, Vec<u8>)> {
    use std::io::Read;
    if data.len() < 80 {
        return HashMap::new();
    }
    let payload = &data[32..];
    if payload.len() < 48 {
        return HashMap::new();
    }
    let u32_at = |off: usize| -> u32 {
        u32::from_le_bytes([
            payload[off],
            payload[off + 1],
            payload[off + 2],
            payload[off + 3],
        ])
    };
    // Group 1 (at payload[24..36]) holds the 140+ club crests (64x64 8-bit indexed + PS2 CLUT palette)
    let count = u32_at(24) as usize;
    let pal_off = u32_at(28) as usize;
    let tbl_off = u32_at(32) as usize;
    if pal_off + 1024 > payload.len() || tbl_off + count * 8 > payload.len() {
        return HashMap::new();
    }

    // Unswizzle 256-entry PS2 CLUT palette & scale alpha 0..=128 -> 0..=255
    let mut pal = [[0u8; 4]; 256];
    for c in 0..256usize {
        let src = (c & !0x18) | ((c & 0x08) << 1) | ((c & 0x10) >> 1);
        let a = pal_off + src * 4;
        let raw_alpha = payload[a + 3];
        let alpha = if raw_alpha >= 128 {
            255
        } else {
            raw_alpha.saturating_mul(2)
        };
        pal[c] = [payload[a], payload[a + 1], payload[a + 2], alpha];
    }

    let mut out = HashMap::new();
    for club_idx in 0..count.min(pes6_save::CLUB_TOTAL) {
        let e = tbl_off + club_idx * 8;
        let sz = u16::from_le_bytes([payload[e + 2], payload[e + 3]]) as usize;
        let ptr = u32::from_le_bytes([
            payload[e + 4],
            payload[e + 5],
            payload[e + 6],
            payload[e + 7],
        ]) as usize;
        if sz == 0 || ptr + sz > payload.len() {
            continue;
        }
        let mut dec = Vec::with_capacity(4096);
        let mut zr = flate2::read::ZlibDecoder::new(&payload[ptr..ptr + sz]);
        if zr.read_to_end(&mut dec).is_err() || dec.len() != 4096 {
            continue;
        }
        let mut rgba = vec![0u8; 4096 * 4];
        for (p, &idx) in dec.iter().enumerate() {
            let col = pal[idx as usize];
            let o = p * 4;
            rgba[o..o + 4].copy_from_slice(&col);
        }
        out.insert(club_idx, (64, 64, rgba));
    }
    out
}

impl eframe::App for Pes6App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.show_ai_window(ctx);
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
                        if ui.button("Browse...").clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .set_title("Select PES 6 Option File")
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
                                    "✓ Valid Option File — {} clubs ({} on FotMob, {} unmatched), {} players, {} free slots",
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
                                    "No Option File auto-detected. Use 'Browse...' to select it.",
                                )
                                .weak(),
                            );
                        }
                    }

                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);

                    ui.horizontal(|ui| {
                        if ui
                            .checkbox(&mut self.full_update, "Full update (recommended)")
                            .changed()
                        {
                            self.options.set_full(self.full_update);
                        }
                        ui.add_space(12.0);
                        ui.checkbox(
                            &mut self.options.recalc_stats_by_division,
                            "Recalculate stats by division",
                        )
                        .on_hover_text(
                            "Adjusts directly to the real level of the current division/country without the ±2 per-pass cap (ideal if a club was relegated or replaced).",
                        );
                        ui.add_space(12.0);
                        ui.checkbox(
                            &mut self.options.rebalance_stats,
                            "Rebalancear stats (rehacer desde cero)",
                        )
                        .on_hover_text(
                            "Rehace las 26 habilidades de cada jugador actualizado según su posición y el nivel real de su liga, conservando solo ±4 de sus puntos fuertes y débiles, y aplica los bonus una vez. Úsalo una vez por liga (selecciona todos sus clubes) para dejarla pareja o limpiar stats infladas. No hace falta dejarlo marcado.",
                        );
                    });

                    if !self.full_update {
                        ui.indent("opts_indent", |ui| {
                            ui.checkbox(
                                &mut self.options.transfers,
                                "Transfers & squad ins/outs",
                            );
                            ui.checkbox(
                                &mut self.options.player_data,
                                "Update player bio (age, height, nationality, positions)",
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
                            ui.checkbox(&mut self.options.formations, "Real formations");
                            ui.checkbox(
                                &mut self.options.lineups,
                                "Optimizar once titular y suplentes",
                            );
                        });
                    }

                    // Which real match the XI and formation are copied from.
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Formación y once:").strong());
                        let before = self.options.formation_mode;
                        ui.radio_value(
                            &mut self.options.formation_mode,
                            pes6_engine::FormationMode::Usual,
                            "Formación habitual",
                        )
                        .on_hover_text(
                            "La formación más usada en los últimos 5 partidos, copiando el once del último partido jugado con ella (evita rotaciones de copa).",
                        );
                        ui.radio_value(
                            &mut self.options.formation_mode,
                            pes6_engine::FormationMode::LastMatch,
                            "Último partido",
                        )
                        .on_hover_text(
                            "Copia exacto el once y la formación del partido más reciente, aunque haya sido una rotación o un cambio de esquema.",
                        );
                        if self.options.formation_mode != before {
                            let mut st = pes6_engine::load_settings();
                            st.formation_mode = self.options.formation_mode;
                            pes6_engine::save_settings(&st);
                        }
                    });

                    // Where new players are created (Master League ids 4784–4999).
                    ui.add_space(4.0);
                    {
                        use pes6_engine::exe_patch::Ml5000Status;
                        use pes6_engine::NewPlayerIds;
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Jugadores nuevos:").strong());
                            let before = self.options.new_player_ids;
                            ui.radio_value(
                                &mut self.options.new_player_ids,
                                NewPlayerIds::SafeSlots,
                                "Cupos seguros (< 4414)",
                            )
                            .on_hover_text(
                                "Úsalo si tu PES6.exe NO tiene el parche ml5000 o no quieres depender de él. Crea a los jugadores en cupos vacíos bajo 4414 y, si no quedan, reemplaza copias repetidas y agentes libres débiles. Funciona con cualquier PES6.exe.",
                            );
                            ui.radio_value(
                                &mut self.options.new_player_ids,
                                NewPlayerIds::UnusedIds,
                                "Usar también 4784–4999",
                            )
                            .on_hover_text(
                                "Úsalo si parchaste PES6.exe con ml5000 (desde PES 6 Editor AIo: Fixes). Usa los cupos vacíos 4784–4999 antes de reemplazar agentes libres, así no se pierde ningún jugador del juego. Sin el parche, en Liga Master esos jugadores salen con stats en 1.",
                            );
                            if self.options.new_player_ids != before {
                                let mut st = pes6_engine::load_settings();
                                st.new_player_ids = self.options.new_player_ids;
                                pes6_engine::save_settings(&st);
                            }
                        });
                        ui.horizontal(|ui| {
                            let (txt, color) = match self.ml5000 {
                                Ml5000Status::Patched => (
                                    "PES6.exe con parche ml5000 ✓ — puedes usar 4784–4999".to_owned(),
                                    egui::Color32::from_rgb(100, 210, 120),
                                ),
                                Ml5000Status::Unpatched => (
                                    "PES6.exe sin parche ml5000 — usa \"Cupos seguros\"".to_owned(),
                                    egui::Color32::from_rgb(230, 180, 90),
                                ),
                                Ml5000Status::Unknown => (
                                    if self.pes6_exe.is_some() {
                                        "PES6.exe no reconocido (no se puede verificar ml5000)".to_owned()
                                    } else {
                                        "PES6.exe no encontrado — elígelo para verificar ml5000".to_owned()
                                    },
                                    egui::Color32::GRAY,
                                ),
                            };
                            ui.label(egui::RichText::new(txt).small().color(color));
                            if self.options.new_player_ids == NewPlayerIds::UnusedIds
                                && self.ml5000 == Ml5000Status::Unpatched
                            {
                                ui.label(
                                    egui::RichText::new("⚠ sin parche, esos jugadores tendrán stats 1 en Liga Master")
                                        .small()
                                        .color(egui::Color32::from_rgb(240, 100, 100)),
                                );
                            }
                            if ui.small_button("Elegir PES6.exe…").clicked() {
                                if let Some(path) = rfd::FileDialog::new()
                                    .add_filter("PES6.exe", &["exe"])
                                    .pick_file()
                                {
                                    self.ml5000 = pes6_engine::exe_patch::ml5000_status(&path);
                                    let mut st = pes6_engine::load_settings();
                                    st.pes6_exe = Some(path.clone());
                                    pes6_engine::save_settings(&st);
                                    self.pes6_exe = Some(path);
                                }
                            }
                        });
                    }

                    // Fixed data sources (no selector): FotMob + Transfermarkt.
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "Fuentes: FotMob (principal) + Transfermarkt (manual: pega la URL del club; botón TM para buscarlo) + IA (botón IA: copia el prompt; luego \"Importar respuesta de IA\"). Flashscore aporta las alineaciones de los últimos 5 partidos.",
                        )
                        .small()
                        .color(egui::Color32::from_rgb(100, 210, 120)),
                    );

                    // Club selector (By League or Exact Editor Order [000..139])
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Teams to update:").strong());
                        ui.radio_value(
                            &mut self.all_clubs,
                            false,
                            "Elegir equipos puntuales",
                        );
                        ui.radio_value(&mut self.all_clubs, true, "Todos los equipos")
                            .on_hover_text(
                                "Warning: teams may be misaligned; manual review recommended.",
                            );
                    });

                    if self.all_clubs {
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(
                                "⚠ Warning: teams may be misaligned; manual review recommended.",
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
                            let club_emblems = sum.club_emblems.clone();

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
                                        .hint_text("Search team..."),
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
                                ui.separator();
                                if ui
                                    .small_button(
                                        egui::RichText::new("Importar respuesta de IA")
                                            .color(egui::Color32::from_rgb(240, 180, 90)),
                                    )
                                    .on_hover_text("Pegar el JSON que devolvió ChatGPT, Gemini o Claude")
                                    .clicked()
                                {
                                    self.ai_window_open = true;
                                }
                            });
                            if let Some(notice) = &self.ai_notice {
                                ui.label(
                                    egui::RichText::new(notice)
                                        .small()
                                        .color(egui::Color32::from_rgb(240, 180, 90)),
                                );
                            }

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
                                                self.effective_fotmob_id(id, &fm_map).is_some()
                                                    || self.tm_clubs.contains_key(
                                                        &item.club.name.trim().to_lowercase(),
                                                    );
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
                                                    &item.club,
                                                    item.player_count,
                                                    &fm_map,
                                                    &club_emblems,
                                                    140.0,
                                                    "ID FotMob / URL TM...",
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
                                                        && (self
                                                            .effective_fotmob_id(
                                                                c.club.index,
                                                                &fm_map,
                                                            )
                                                            .is_some()
                                                            || self.tm_clubs.contains_key(
                                                                &c.club.name.trim().to_lowercase(),
                                                            ))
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
                                                    if ui
                                                        .small_button(
                                                            egui::RichText::new("Prompt IA (liga)")
                                                                .color(egui::Color32::from_rgb(
                                                                    240, 180, 90,
                                                                )),
                                                        )
                                                        .on_hover_text(
                                                            "Copiar un prompt de IA con todos los clubes de esta liga (para ligas largas, mejor por club)",
                                                        )
                                                        .clicked()
                                                    {
                                                        let ids: Vec<usize> = league
                                                            .clubs
                                                            .iter()
                                                            .map(|c| c.club.index)
                                                            .collect();
                                                        let ctx = ui.ctx().clone();
                                                        self.copy_ai_prompt(&ctx, &ids);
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
                                                                &item.club,
                                                                item.player_count,
                                                                &fm_map,
                                                                &club_emblems,
                                                                145.0,
                                                                "ID FotMob / URL TM...",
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
                            egui::RichText::new("Update Option File").strong(),
                        )
                        .min_size(egui::vec2(190.0, 36.0));
                        if ui.add_enabled(can_run, update_btn).clicked() {
                            self.start_run(false);
                        }
                        ui.add_space(8.0);
                        let preview_btn = egui::Button::new("Preview (dry run)")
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
                            "Close PES 6 before updating. An automatic backup is always saved before writing.",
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
                            .map(|s| format!("PES 6 Preview — {}", s.club_name))
                            .unwrap_or_else(|| format!("PES 6 Preview — Club #{club_idx}"));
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
                            .unwrap_or("Current OF formation");
                        ui.label(
                            egui::RichText::new(format!(
                                "Source: {}  |  Formation: {}  |  Transfers: {}  |  Created: {}  |  Shirts: {}  |  Stats: {}",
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
                                1.5_f32,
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
                                        if p.is_captain { 2.2_f32 } else { 1.2_f32 },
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
                        "Preview completed (file was not modified)"
                    } else {
                        "Option File updated successfully!"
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
                        "Transfers: {} ({} cross-checked)  |  Bio: {}  |  Stats adjusted: {}  |  Created: {}",
                        report.transfers_applied.len(),
                        report.corroborated_transfers.len(),
                        report.players_updated.len(),
                        report.stats_updated.len(),
                        report.players_created.len(),
                    ));
                    ui.label(format!(
                        "Shirts: {}  |  Formations: {}  |  Captains: {}  |  Lineups: {}",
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
                        egui::RichText::new("Error during update")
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
