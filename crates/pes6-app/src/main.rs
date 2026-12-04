//! PES 6 Daily Edit — Desktop GUI & CLI entrypoint.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gui;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use clap::{Parser, Subcommand};
use pes6_engine::{
    ProgressEvent, UpdateOptions, discover_option_files, load_manual_fotmob_ids,
    parse_fotmob_id_input, preview_fotmob_matches,
};
use pes6_save::OptionFile;

#[derive(Parser)]
#[command(
    name = "PES6DailyEdit",
    version,
    about = "Actualizador diario de plantillas, datos de jugadores y formaciones para PES 6"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Ejecutar actualización desde línea de comandos
    Run {
        /// Ruta al archivo KONAMI-WIN32PES6OPT (si se omite, se autodetecta)
        #[arg(short, long)]
        save: Option<PathBuf>,
        /// Modo vista previa (no guarda cambios en el Option File)
        #[arg(long)]
        preview: bool,
        /// No crear jugadores faltantes en slots libres
        #[arg(long)]
        no_create: bool,
        /// No ajustar stats de jugadores existentes desde FotMob
        #[arg(long)]
        no_stats: bool,
        /// Lista separada por comas de equipos puntuales a actualizar (ej: "Colo-Colo,Real Madrid")
        #[arg(long)]
        clubs: Option<String>,
        /// IDs manuales de FotMob por club (ej: "Provincial Ovalle=123456,Colo-Colo=7815")
        #[arg(long)]
        fotmob_id: Option<String>,
        /// Limitar cantidad de clubes a procesar (útil para pruebas rápidas)
        #[arg(long)]
        max_clubs: Option<usize>,
        /// Copiar el once y la formación del último partido (por defecto: formación habitual
        /// de los últimos 5 partidos)
        #[arg(long)]
        ultimo_partido: bool,
        /// Crear jugadores nuevos también en los cupos vacíos 4784–4999 (solo con PES6.exe
        /// parchado con ml5000)
        #[arg(long)]
        usar_ids_4784: bool,
    },
    /// Inspeccionar un PES 6 Option File (clubes, jugadores, slots libres)
    Inspect {
        #[arg(short, long)]
        save: PathBuf,
    },
}

fn attach_parent_console() {
    #[cfg(windows)]
    {
        use std::fs::OpenOptions;
        use std::os::windows::io::IntoRawHandle;
        type Handle = *mut core::ffi::c_void;
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
        const STD_ERROR_HANDLE: u32 = -12i32 as u32;
        unsafe extern "system" {
            fn AttachConsole(process_id: u32) -> i32;
            fn GetStdHandle(which: u32) -> Handle;
            fn SetStdHandle(which: u32, handle: Handle) -> i32;
        }
        unsafe {
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return;
            }
            for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                let current = GetStdHandle(which);
                if (current.is_null() || current as isize == -1)
                    && let Ok(console) = OpenOptions::new().write(true).open("CONOUT$")
                {
                    SetStdHandle(which, console.into_raw_handle());
                }
            }
        }
    }
}

fn main() -> Result<()> {
    if std::env::args_os().len() > 1 {
        attach_parent_console();
    }
    let cli = Cli::parse();
    match cli.command {
        None => {
            gui::launch_gui(None).map_err(|e| anyhow::anyhow!("GUI error: {e}"))?;
            Ok(())
        }
        Some(Commands::Inspect { save }) => {
            let of = OptionFile::load(&save)?;
            of.validate()?;
            let clubs = of.clubs();
            let players = of.players();
            let named = players.iter().filter(|p| !p.is_unused_slot()).count();
            let reg = of.registered_club_players();
            let free = of.available_creation_slots();
            println!("Option File: {}", save.display());
            println!("Clubs: {} total", clubs.len());
            println!(
                "Players: {} named, {} registered in clubs, {} free creation slots",
                named,
                reg.len(),
                free
            );
            let fm_matches = preview_fotmob_matches(&clubs);
            for league in of.club_leagues() {
                println!("\n=== {} ({} clubes) ===", league.name, league.clubs.len());
                for item in league.clubs {
                    let badge = if let Some(m) = fm_matches.get(&item.club.index) {
                        if m.needs_review {
                            format!("⚠ Revisar FotMob #{} ({})", m.fotmob_id, m.fotmob_name)
                        } else {
                            format!("✓ FotMob #{}", m.fotmob_id)
                        }
                    } else {
                        "⚠ Sin FotMob".to_owned()
                    };
                    println!(
                        "  [{:03}] {:<32} ({:<3}) — {:>2} jug.  [{}]",
                        item.club.index, item.club.name, item.club.tla, item.player_count, badge
                    );
                }
            }
            Ok(())
        }
        Some(Commands::Run {
            save,
            preview,
            no_create,
            no_stats,
            clubs,
            fotmob_id,
            max_clubs,
            ultimo_partido,
            usar_ids_4784,
        }) => {
            let save_path = save
                .or_else(|| discover_option_files().into_iter().next())
                .ok_or_else(|| {
                    anyhow::anyhow!("No se encontró KONAMI-WIN32PES6OPT; usa --save <ruta>")
                })?;

            let of = OptionFile::load(&save_path)?;
            let of_clubs = of.clubs();

            let mut manual_fotmob_ids = std::collections::HashMap::new();
            let saved_ids = load_manual_fotmob_ids();
            for c in &of_clubs {
                if let Some(&id) = saved_ids.get(&c.name.trim().to_lowercase()) {
                    manual_fotmob_ids.insert(c.index, id);
                }
            }
            if let Some(raw_pairs) = fotmob_id {
                for pair in raw_pairs.split(',') {
                    if let Some((club_q, id_str)) = pair.split_once('=') {
                        if let Some(fm_id) = parse_fotmob_id_input(id_str) {
                            let q = club_q.trim().to_lowercase();
                            for c in &of_clubs {
                                if c.name.to_lowercase().contains(&q) || q == c.index.to_string() {
                                    manual_fotmob_ids.insert(c.index, fm_id);
                                }
                            }
                        }
                    }
                }
            }

            let selected_clubs = if let Some(filter) = clubs {
                let queries: Vec<String> = filter
                    .split(',')
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                let mut ids = Vec::new();
                for c in &of_clubs {
                    let cname = c.name.to_lowercase();
                    if queries
                        .iter()
                        .any(|q| cname.contains(q) || q == &c.index.to_string())
                    {
                        ids.push(c.index);
                    }
                }
                if ids.is_empty() {
                    anyhow::bail!("Ningún club del Option File coincide con --clubs \"{filter}\"");
                }
                Some(ids)
            } else {
                None
            };

            let opts = UpdateOptions {
                save_path,
                preview,
                create_missing_players: !no_create,
                update_stats: !no_stats,
                selected_clubs,
                manual_fotmob_ids,
                max_clubs,
                formation_mode: if ultimo_partido {
                    pes6_engine::FormationMode::LastMatch
                } else {
                    pes6_engine::FormationMode::Usual
                },
                new_player_ids: if usar_ids_4784 {
                    pes6_engine::NewPlayerIds::UnusedIds
                } else {
                    pes6_engine::NewPlayerIds::SafeSlots
                },
                ..UpdateOptions::default()
            };

            let rt = tokio::runtime::Runtime::new()?;
            let cb = Arc::new(|ev: ProgressEvent| {
                println!("[{}] ({}/{}) {}", ev.stage, ev.current, ev.total, ev.detail);
            });
            let report = rt.block_on(pes6_engine::run_update(&opts, Some(cb)))?;
            println!("\n{}", report.render_text());
            Ok(())
        }
    }
}
