//! PES 6 Daily Edit — Desktop GUI & CLI entrypoint.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gui;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use clap::{Parser, Subcommand};
use pes6_engine::{ProgressEvent, UpdateOptions, discover_option_files};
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
        /// No contrastar con fuentes secundarias (solo FotMob)
        #[arg(long)]
        no_cross_check: bool,
        /// Limitar cantidad de clubes a procesar (útil para pruebas rápidas)
        #[arg(long)]
        max_clubs: Option<usize>,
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
            for c in &clubs {
                let sq = of.club_squad(c.index);
                println!("  [{:03}] {:<32} ({:<3}) — {:>2} players", c.index, c.name, c.tla, sq.len());
            }
            Ok(())
        }
        Some(Commands::Run {
            save,
            preview,
            no_create,
            no_cross_check,
            max_clubs,
        }) => {
            let save_path = save
                .or_else(|| discover_option_files().into_iter().next())
                .ok_or_else(|| anyhow::anyhow!("No se encontró KONAMI-WIN32PES6OPT; usa --save <ruta>"))?;

            let opts = UpdateOptions {
                save_path,
                preview,
                create_missing_players: !no_create,
                cross_check_sources: !no_cross_check,
                max_clubs,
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
