#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
//! RT One — suite d'automatisation radio.

// En premier : ses macros servent partout.
#[macro_use]
mod i18n;
mod guard;
#[macro_use]
extern crate rt_macros;
mod action_list;
mod actions;
mod ai;
mod ai_ui;
mod ai_view;
mod air_link;
mod ads;
mod ads_content;
mod airlog;
mod alone;
mod catch_up;
mod cert;
mod cards;
mod pick;
mod follow;
mod airtime;
mod audience;
mod app;
mod audio;
mod automix;
mod length;
mod missed;
mod merge;
mod mic_right;
mod refrain;
mod relink;
mod removed;
mod saver;
mod backup;
mod batch;
mod bin;
mod bug_report;
mod bus;
mod back_sound;
mod cartwall;
mod cfg_undo;
mod clash;
mod colors;
mod columns;
mod command;
mod command_run;
mod controls;
mod csv_io;
mod cuert;
mod demo;
mod dialog;
mod download;
mod dsp;
mod dtmf;
mod dupes;
mod dupes_ui;
mod editors;
mod engine;
mod event_draft;
mod files;
mod ffmpeg;
mod ftp;
mod icy;
mod logger;
mod source;
mod mbsongs;
mod other_db;
mod live;
mod load;
mod lock;
mod live_mic;
mod loudness;
mod midi;
mod marks;
mod mix_editor;
mod mp4;
mod nested;
mod news;
mod news_link;
mod story;
mod net_watch;
mod random_rule;
mod rec_titles;
mod ntp;
mod ple_tools;
mod mix_lib;
mod preload;
mod priority;
mod quota;
#[cfg(target_os = "macos")]
mod quit_mac;
mod random_file;
mod recorder;
mod remote;
mod model;
mod reply;
mod restore;
mod rotation;
mod same;
mod send;
mod streaming;
mod streams;
mod secret;
mod stretch;
mod swap;
mod tags;
mod tempo;
mod theme;
mod updater;
mod ping;
mod views;
mod voice_track;
mod vst;
mod upnext;
mod web;
mod widgets;
mod width;
mod windows;

use std::path::PathBuf;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let capture = args.iter().any(|a| a == "--screenshot");
    if !capture && alone::watch() {
        return Ok(());
    }
    alone::trace_panics();
    // Gardé jusqu'à la fin du programme.
    let _only = if capture { None } else { Some(alone::enter()) };
    if matches!(_only, Some(None)) {
        return Ok(());
    }
    if !capture {
        #[cfg(target_os = "macos")]
        alone::mac::guard();
        priority::process();
    }
    ntp::start();
    let mut screenshot: Option<PathBuf> = None;
    let mut open_win = String::new();
    let mut clicks = vec![];
    let mut size = [1680.0, 940.0];
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--screenshot" && i + 1 < args.len() {
            screenshot = Some(PathBuf::from(&args[i + 1]));
            i += 1;
        } else if args[i] == "--open" && i + 1 < args.len() {
            open_win = args[i + 1].clone();
            i += 1;
        } else if ["--click", "--rclick", "--hover"].contains(&args[i].as_str()) && i + 1 < args.len() {
            // Clic simulé avant la capture, dans l'ordre des arguments : « x,y ».
            if let Some((Ok(x), Ok(y))) = args[i + 1].split_once(',').map(|(x, y)| (x.parse(), y.parse())) {
                clicks.push((egui::pos2(x, y), (args[i] != "--hover").then_some(args[i] == "--rclick")));
            }
            i += 1;
        } else if args[i] == "--size" && i + 1 < args.len() {
            // Largeur x hauteur, par exemple 1366x768.
            if let Some((Ok(w), Ok(h))) = args[i + 1].split_once('x').map(|(w, h)| (w.parse(), h.parse())) {
                size = [w, h];
            }
            i += 1;
        }
        i += 1;
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id("rt-one")
        .with_title(dialog::MAIN_TITLE)
        .with_inner_size(size)
        .with_min_inner_size([1100.0, 680.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")) {
        viewport = viewport.with_icon(icon);
    }
    if screenshot.is_some() {
        viewport = viewport.with_active(false);
        #[cfg(target_os = "windows")]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }
    #[allow(unused_mut)]
    // Sans vsync : chaque fenêtre ouverte attendrait l'écran à son tour et ralentirait tout le
    // programme. La cadence est tenue par App::update.
    let mut options = eframe::NativeOptions { viewport, vsync: false, ..Default::default() };
    #[cfg(target_os = "macos")]
    if screenshot.is_some() {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        options.event_loop_builder = Some(Box::new(|b| {
            b.with_activate_ignoring_other_apps(false);
        }));
    }
    let res = eframe::run_native("RT One", options, Box::new(move |cc| {
        let mut a = app::App::new(cc, screenshot.clone());
        a.open_window(&open_win);
        #[cfg(target_os = "macos")]
        if screenshot.is_none() && !quit_mac::install(&cc.egui_ctx) {
            logger::log("ERROR", "Pomme+Q : fermeture normale impossible à brancher");
        }
        a.clicks = clicks;
        Ok(Box::new(a))
    }));
    // Le fichier en cours et ses titres finissent de s'écrire.
    rec_titles::wait_all(std::time::Duration::from_secs(20));
    vst::shutdown();
    restore::reopen();
    res
}
