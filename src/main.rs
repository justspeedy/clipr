#![windows_subsystem = "windows"]
mod config;
mod library;
mod recorder;
mod ts;

use anyhow::Result;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, TrayIconBuilder};

fn main() -> Result<()> {
    // GUI subsystem: reattach to the launching terminal so prints/errors show there.
    unsafe {
        windows_sys::Win32::System::Console::AttachConsole(
            windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS,
        )
    };
    let cfg = config::load()?;
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("library") => library::run(cfg),
        Some("--save-after") => {
            let secs: u64 = args.get(2).map_or(Ok(10), |s| s.parse())?;
            let rec = recorder::Recorder::start(&cfg)?;
            std::thread::sleep(std::time::Duration::from_secs(secs));
            println!("buffer: {} MB", rec.buffered_bytes() / 1_000_000);
            println!("saved: {}", rec.save()?.display());
            Ok(())
        }
        _ => run_tray(cfg),
    }
}

fn icon() -> Icon {
    let n = 32;
    let mut px = Vec::with_capacity(n * n * 4);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as i32 - 16, y as i32 - 16);
            let a = if dx * dx + dy * dy < 196 { 255 } else { 0 };
            px.extend_from_slice(&[230, 40, 60, a]); // red record dot
        }
    }
    Icon::from_rgba(px, n as u32, n as u32).unwrap()
}

fn run_tray(cfg: config::Config) -> Result<()> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, MSG, SetTimer, TranslateMessage, WM_TIMER,
    };

    let hotkeys = GlobalHotKeyManager::new()?;
    let hk: HotKey = cfg.hotkey.parse()?;
    hotkeys.register(hk)?;

    let open = MenuItem::new("Open library", true, None);
    let save = MenuItem::new(format!("Save clip ({})", cfg.hotkey), true, None);
    let quit = MenuItem::new("Quit", true, None);
    let menu = Menu::new();
    menu.append_items(&[&open, &save, &quit])?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(format!("clipr - last {} s", cfg.buffer_seconds))
        .with_icon(icon())
        .build()?;

    let rec = recorder::Recorder::start(&cfg)?;
    let do_save = || {
        let tip = match rec.save() {
            Ok(p) => format!("clipr - saved {}", p.file_name().unwrap().to_string_lossy()),
            Err(e) => format!("clipr - save failed: {e}"),
        };
        let _ = tray.set_tooltip(Some(tip));
    };

    // Wake periodically so the library window can request a clip save via save.request.
    unsafe { SetTimer(std::ptr::null_mut(), 1, 250, None) };

    // Blocking message loop: zero CPU while idle; tray/hotkey events arrive via window messages.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if msg.message == WM_TIMER {
            let req = config::save_request_path();
            if req.exists() {
                let _ = std::fs::remove_file(&req);
                do_save();
            }
        }
        while let Ok(e) = GlobalHotKeyEvent::receiver().try_recv() {
            if e.id == hk.id() && e.state == HotKeyState::Pressed {
                do_save();
            }
        }
        while let Ok(e) = MenuEvent::receiver().try_recv() {
            if e.id == open.id() {
                let _ = std::process::Command::new(std::env::current_exe()?)
                    .arg("library")
                    .spawn();
            } else if e.id == save.id() {
                do_save();
            } else if e.id == quit.id() {
                return Ok(());
            }
        }
    }
    Ok(())
}
