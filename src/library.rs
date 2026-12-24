//! Clip library: list, thumbnail, play, rename, delete (recycle bin), lossless trim.
use crate::config::{Config, app_dir, ram_estimate_mb, save_request_path, validate};
use crate::icon;
use crate::monitors::{self, Monitor};
use crate::recorder::{NO_WINDOW, recorder_running};
use crate::sound::{SoundApp, app_label, apps_with_sound};
use crate::theme::{self, Art, CONTROL_H, CONTROL_W, WHITE, bold_font, pal, text_font};
use crate::widgets::*;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke,
    Vec2,
};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Time::FileTimeToSystemTime;

/// Space between the window edge and the content.
const EDGE: i8 = 24;
const SETTINGS_W: f32 = 820.0;
const INSPECTOR_W: f32 = 356.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Clips,
    Settings,
}

enum LoadMsg {
    Thumb(PathBuf, egui::ColorImage),
    Info {
        path: PathBuf,
        duration: Option<f64>,
        fps: Option<u32>,
    },
}

struct Clip {
    path: PathBuf,
    name: String,
    size: u64,
    modified: SystemTime,
    duration: Option<f64>,
    fps: Option<u32>,
    thumb: Option<egui::TextureHandle>,
}

struct App {
    cfg: Config,
    settings: Config,
    clips: Vec<Clip>,
    loads: Receiver<LoadMsg>,
    tab: Tab,
    filter: String,
    trimmed_only: bool,
    selected: Option<PathBuf>,
    rename_draft: String,
    trim_start: String,
    trim_end: String,
    confirm_delete: bool,
    toast: Option<(String, Instant)>,
    pending_save: Option<(Instant, usize)>,
    pending_start: Option<Instant>,
    recording: bool,
    clips_stamp: Option<SystemTime>,
    ffmpeg_draft: String,
    buffer_draft: String,
    bitrate_draft: String,
    fps_draft: String,
    clips_dir_draft: String,
    listening_hotkey: bool,
    /// Apps and monitors to choose from in Settings, refreshed while it is open.
    sound_apps: Vec<SoundApp>,
    monitors: Vec<Monitor>,
    choices: Option<Receiver<(Vec<SoundApp>, Vec<Monitor>)>>,
    choices_at: Option<Instant>,
    icon_tex: Option<egui::TextureHandle>,
    art: Option<Art>,
}

/// Rejects empty names and path tricks; appends .mp4.
pub fn clean_name(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches(".mp4").trim_end_matches(".MP4");
    let bad = |c: char| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
    (!s.is_empty() && !s.contains(bad) && s != "." && s != "..").then(|| format!("{s}.mp4"))
}

/// Accepts seconds ("12.5") or m:ss ("1:05").
pub fn parse_time(s: &str) -> Option<f64> {
    let s = s.trim();
    match s.split_once(':') {
        Some((m, sec)) => Some(m.parse::<f64>().ok()? * 60.0 + sec.parse::<f64>().ok()?),
        None => s.parse().ok(),
    }
    .filter(|t| *t >= 0.0)
}

pub fn format_clock(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

pub fn format_size(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1_000_000_000.0)
    } else {
        format!(
            "{} MB",
            ((bytes as f64) / 1_000_000.0)
                .round()
                .max(if bytes > 0 { 1.0 } else { 0.0 }) as u64
        )
    }
}

pub fn is_trimmed_name(name: &str) -> bool {
    name.ends_with("_trim")
}

pub fn parse_ffmpeg_duration(stderr: &str) -> Option<f64> {
    let rest = stderr.split("Duration: ").nth(1)?;
    let stamp = rest.split(',').next()?.trim();
    if stamp.starts_with("N/A") {
        return None;
    }
    let mut parts = stamp.split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

pub fn parse_ffmpeg_fps(stderr: &str) -> Option<u32> {
    let video = stderr.lines().find(|l| l.contains("Video:"))?;
    let fps = video.split(" fps").next()?;
    let token = fps
        .split(|c: char| c == ',' || c.is_whitespace())
        .rfind(|s| !s.is_empty())?;
    token
        .parse::<f64>()
        .ok()
        .map(|n| n.round() as u32)
        .filter(|n| *n > 0)
}

pub fn format_hotkey(ctrl: bool, alt: bool, shift: bool, key: &str) -> Option<String> {
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    parts.push(key);
    let hotkey = parts.join("+");
    crate::config::valid_hotkey(&hotkey).then_some(hotkey)
}

fn ffmpeg_ok(cfg: &Config, args: &[&std::ffi::OsStr]) -> bool {
    Command::new(&cfg.ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .creation_flags(NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success())
}

fn ffmpeg_stderr(cfg: &Config, args: &[&std::ffi::OsStr]) -> Option<String> {
    let out = Command::new(&cfg.ffmpeg)
        .args(["-hide_banner"])
        .args(args)
        .creation_flags(NO_WINDOW)
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stderr).into_owned())
}

fn list(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.path()
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("mp4"))
        })
        .map(|e| (e.metadata().and_then(|m| m.modified()).ok(), e.path()))
        .collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.0));
    v.into_iter().map(|x| x.1).collect()
}

fn folder_stamp(dir: &Path) -> Option<SystemTime> {
    list(dir)
        .into_iter()
        .filter_map(|p| p.metadata().and_then(|m| m.modified()).ok())
        .max()
}

fn spawn_loads(cfg: Config, paths: Vec<PathBuf>, ctx: egui::Context) -> Receiver<LoadMsg> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let dir = app_dir().join("thumbs");
        let _ = std::fs::create_dir_all(&dir);
        for p in paths {
            if let Some(info) = ffmpeg_stderr(&cfg, &["-i".as_ref(), p.as_os_str()]) {
                let _ = tx.send(LoadMsg::Info {
                    path: p.clone(),
                    duration: parse_ffmpeg_duration(&info),
                    fps: parse_ffmpeg_fps(&info),
                });
                ctx.request_repaint();
            }
            let jpg = dir.join(format!("{}.jpg", p.file_name().unwrap().to_string_lossy()));
            let stale = image::open(&jpg)
                .map(|img| img.width() < 320)
                .unwrap_or(true);
            if stale {
                ffmpeg_ok(
                    &cfg,
                    &[
                        "-ss".as_ref(),
                        "1".as_ref(),
                        "-i".as_ref(),
                        p.as_os_str(),
                        "-frames:v".as_ref(),
                        "1".as_ref(),
                        "-vf".as_ref(),
                        "scale=640:-2".as_ref(),
                        jpg.as_os_str(),
                    ],
                );
            }
            if let Ok(img) = image::open(&jpg) {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let _ = tx.send(LoadMsg::Thumb(
                    p,
                    egui::ColorImage::from_rgba_unmultiplied(size, &rgba),
                ));
                ctx.request_repaint();
            }
        }
    });
    rx
}

fn local_now() -> SYSTEMTIME {
    let mut t = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    unsafe { GetLocalTime(&mut t) };
    t
}

fn local_parts(t: SystemTime) -> Option<(u16, u16, u16, u16, u16)> {
    let dur = t.duration_since(UNIX_EPOCH).ok()?;
    let ticks =
        dur.as_secs() * 10_000_000 + u64::from(dur.subsec_nanos() / 100) + 116_444_736_000_000_000;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut local = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut st = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    unsafe {
        if FileTimeToLocalFileTime(&ft, &mut local) == 0 {
            return None;
        }
        if FileTimeToSystemTime(&local, &mut st) == 0 {
            return None;
        }
    }
    Some((st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute))
}

fn day_index(y: u16, m: u16, d: u16) -> i32 {
    let (y, m) = if m <= 2 {
        (y as i32 - 1, m as i32 + 12)
    } else {
        (y as i32, m as i32)
    };
    365 * y + y / 4 - y / 100 + y / 400 + (153 * (m - 3) + 2) / 5 + d as i32
}

pub fn format_when(modified: SystemTime) -> String {
    let Some((y, m, d, hh, mm)) = local_parts(modified) else {
        return String::new();
    };
    let now = local_now();
    let today = day_index(now.wYear, now.wMonth, now.wDay);
    let then = day_index(y, m, d);
    let clock = format!("{hh:02}:{mm:02}");
    if then == today {
        format!("Today, {clock}")
    } else if then == today - 1 {
        format!("Yesterday, {clock}")
    } else {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let mon = MONTHS
            .get((m as usize).saturating_sub(1))
            .copied()
            .unwrap_or("Jan");
        if y == now.wYear {
            format!("{mon} {d}, {clock}")
        } else {
            format!("{mon} {d} {y}, {clock}")
        }
    }
}

fn key_token(key: egui::Key) -> Option<String> {
    let name = format!("{key:?}");
    if matches!(
        key,
        egui::Key::Escape
            | egui::Key::ShiftLeft
            | egui::Key::ShiftRight
            | egui::Key::ControlLeft
            | egui::Key::ControlRight
            | egui::Key::AltLeft
            | egui::Key::AltRight
    ) {
        return None;
    }
    Some(name)
}

impl App {
    fn toast(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        // Longer messages need longer to read.
        let ms = 1800 + 45 * msg.chars().count() as u64;
        self.toast = Some((msg, Instant::now() + Duration::from_millis(ms)));
    }

    fn selected_index(&self) -> Option<usize> {
        let path = self.selected.as_ref()?;
        self.clips.iter().position(|c| &c.path == path)
    }

    fn select_path(&mut self, path: PathBuf) {
        if self.selected.as_ref() == Some(&path) {
            return;
        }
        self.selected = Some(path.clone());
        self.confirm_delete = false;
        if let Some(c) = self.clips.iter().find(|c| c.path == path) {
            self.rename_draft = c.name.clone();
            self.trim_start = "0:00".into();
            self.trim_end = c.duration.map(format_clock).unwrap_or_default();
        }
    }

    fn sync_drafts_from_settings(&mut self) {
        self.ffmpeg_draft = self.settings.ffmpeg.clone();
        self.buffer_draft = self.settings.buffer_seconds.to_string();
        self.bitrate_draft = self.settings.bitrate_mbps.to_string();
        self.fps_draft = self.settings.fps.to_string();
        self.clips_dir_draft = self.settings.clips_dir.display().to_string();
    }

    fn library_bytes(&self) -> u64 {
        self.clips.iter().map(|c| c.size).sum()
    }

    fn reload(&mut self, ctx: &egui::Context) {
        let keep = self.selected.clone();
        let paths = list(&self.cfg.clips_dir);
        self.clips_stamp = folder_stamp(&self.cfg.clips_dir);
        // Unchanged clips keep their thumbnail and details, so the grid does not flash.
        let mut old = std::mem::take(&mut self.clips);
        self.clips = paths
            .iter()
            .map(|p| {
                let meta = p.metadata().ok();
                let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                let modified = meta.and_then(|m| m.modified().ok()).unwrap_or(UNIX_EPOCH);
                if let Some(i) = old
                    .iter()
                    .position(|c| c.path == *p && c.size == size && c.modified == modified)
                {
                    return old.swap_remove(i);
                }
                Clip {
                    path: p.clone(),
                    name: p.file_stem().unwrap().to_string_lossy().into(),
                    size,
                    modified,
                    duration: None,
                    fps: None,
                    thumb: None,
                }
            })
            .collect();
        self.loads = spawn_loads(self.cfg.clone(), paths, ctx.clone());
        if let Some(path) = keep.filter(|p| self.clips.iter().any(|c| &c.path == p)) {
            self.selected = Some(path);
        } else if let Some(first) = self.clips.first().map(|c| c.path.clone()) {
            self.selected = None;
            self.select_path(first);
        } else {
            self.selected = None;
            self.rename_draft.clear();
            self.trim_start = "0:00".into();
            self.trim_end.clear();
        }
    }

    fn play(&self, path: &Path) -> Result<String, String> {
        Command::new("explorer")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Ok(format!("Opening {name}"))
    }

    fn reveal(&self, path: &Path) -> Result<String, String> {
        Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok("Revealed clip in Explorer".into())
    }

    fn rename_selected(&mut self) -> Result<String, String> {
        let i = self.selected_index().ok_or("no clip selected")?;
        let n = clean_name(&self.rename_draft).ok_or("Invalid clip name")?;
        let to = self.clips[i].path.with_file_name(&n);
        if to.exists() && to != self.clips[i].path {
            return Err("That name is already taken".into());
        }
        if to != self.clips[i].path {
            std::fs::rename(&self.clips[i].path, &to)
                .map_err(|_| "Could not rename clip".to_string())?;
        }
        self.selected = Some(to);
        Ok(format!("Renamed to {n}"))
    }

    fn delete_selected(&mut self) -> Result<String, String> {
        let i = self.selected_index().ok_or("no clip selected")?;
        let name = self.clips[i]
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        trash::delete(&self.clips[i].path)
            .map_err(|_| "Could not move clip to Recycle Bin".to_string())?;
        self.selected = None;
        self.confirm_delete = false;
        Ok(format!("Moved {name} to Recycle Bin"))
    }

    fn trim_selected(&mut self) -> Result<(String, PathBuf), String> {
        let i = self.selected_index().ok_or("no clip selected")?;
        let s = parse_time(&self.trim_start).ok_or("Enter a valid start time")?;
        let e = parse_time(&self.trim_end).ok_or("Enter a valid end time")?;
        if e <= s {
            return Err("End time must be after start time".into());
        }
        let stem = self.clips[i].path.file_stem().unwrap().to_string_lossy();
        // Never overwrite an earlier trim of the same clip.
        let out = (1..)
            .map(|n| match n {
                1 => format!("{stem}_trim.mp4"),
                n => format!("{stem}_{n}_trim.mp4"),
            })
            .map(|name| self.clips[i].path.with_file_name(name))
            .find(|p| !p.exists())
            .unwrap();
        let (ss, to) = (s.to_string(), e.to_string());
        let ok = ffmpeg_ok(
            &self.cfg,
            &[
                "-ss".as_ref(),
                ss.as_ref(),
                "-to".as_ref(),
                to.as_ref(),
                "-i".as_ref(),
                self.clips[i].path.as_os_str(),
                "-c".as_ref(),
                "copy".as_ref(),
                "-movflags".as_ref(),
                "+faststart".as_ref(),
                out.as_os_str(),
            ],
        );
        if !ok {
            return Err("Could not save trimmed copy".into());
        }
        let name = out
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        Ok((format!("Trimmed copy saved as {name}"), out))
    }

    fn persist_settings(&mut self) -> Result<String, String> {
        self.settings.ffmpeg = self.ffmpeg_draft.trim().to_string();
        self.settings.clips_dir = PathBuf::from(self.clips_dir_draft.trim());
        self.settings.buffer_seconds = self
            .buffer_draft
            .trim()
            .parse()
            .map_err(|_| "Clip length must be a number")?;
        self.settings.bitrate_mbps = self
            .bitrate_draft
            .trim()
            .parse()
            .map_err(|_| "Quality must be a number")?;
        self.settings.fps = self
            .fps_draft
            .trim()
            .parse()
            .map_err(|_| "Frame rate must be a number")?;
        validate(&self.settings)?;
        crate::config::save(&self.settings)
            .map_err(|_| "Could not write config.toml".to_string())?;
        let dir_changed = self.cfg.clips_dir != self.settings.clips_dir;
        let source_changed = self.cfg.needs_new_capture(&self.settings);
        let mut only_live = self.cfg.clone();
        only_live.copy_live_from(&self.settings);
        let only_live = only_live == self.settings;
        self.cfg = self.settings.clone();
        if dir_changed {
            self.selected = None;
        }
        Ok(if self.recording && only_live && source_changed {
            "Settings saved. The replay starts again from now."
        } else if self.recording && only_live {
            "Settings saved and in use"
        } else if self.recording {
            "Settings saved. Quit clipr in the tray and start it again to use them."
        } else {
            "Settings saved"
        }
        .into())
    }

    fn request_save_clip(&mut self) {
        let path = save_request_path();
        if std::fs::write(&path, b"1").is_err() {
            self.toast("Could not request a clip save");
            return;
        }
        self.pending_save = Some((Instant::now(), self.clips.len()));
    }

    fn capture_hotkey(&mut self, ctx: &egui::Context) {
        if !self.listening_hotkey {
            return;
        }
        ctx.input(|i| {
            if i.key_pressed(egui::Key::Escape) {
                self.listening_hotkey = false;
                return;
            }
            for event in &i.events {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                else {
                    continue;
                };
                let Some(token) = key_token(*key) else {
                    continue;
                };
                if let Some(hotkey) =
                    format_hotkey(modifiers.ctrl, modifiers.alt, modifiers.shift, &token)
                {
                    self.settings.hotkey = hotkey;
                    self.listening_hotkey = false;
                } else {
                    self.toast("That shortcut is not valid");
                }
            }
        });
    }
}

enum UiAction {
    Reload,
    OpenFolder,
    SaveClip,
    StartRecorder,
    Play(PathBuf),
    Reveal(PathBuf),
    Select(PathBuf),
    Rename,
    Trim,
    AskDelete,
    Delete,
    SaveSettings,
    DiscardSettings,
    SwitchTheme,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.capture_hotkey(&ctx);
        self.receive_loads(&ctx);
        if folder_stamp(&self.cfg.clips_dir) != self.clips_stamp {
            self.reload(&ctx);
        }
        self.recording = recorder_running();
        self.check_pending();
        ctx.request_repaint_after(Duration::from_millis(400));
        if self.tab == Tab::Settings {
            self.refresh_choices(&ctx);
        }

        let mut action: Option<UiAction> = None;
        self.draw(ui, &mut action);
        if let Some(action) = action {
            self.handle_action(action, &ctx);
        }
    }
}

impl App {
    fn new(cfg: Config) -> Self {
        let (_tx, rx) = channel();
        let mut app = App {
            settings: cfg.clone(),
            cfg,
            clips: vec![],
            loads: rx,
            tab: Tab::Clips,
            filter: String::new(),
            trimmed_only: false,
            selected: None,
            rename_draft: String::new(),
            trim_start: "0:00".into(),
            trim_end: String::new(),
            confirm_delete: false,
            toast: None,
            pending_save: None,
            pending_start: None,
            recording: false,
            clips_stamp: None,
            ffmpeg_draft: String::new(),
            buffer_draft: String::new(),
            bitrate_draft: String::new(),
            fps_draft: String::new(),
            clips_dir_draft: String::new(),
            listening_hotkey: false,
            sound_apps: vec![],
            monitors: vec![],
            choices: None,
            choices_at: None,
            icon_tex: None,
            art: None,
        };
        app.sync_drafts_from_settings();
        app
    }

    fn receive_loads(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.loads.try_recv() {
            match msg {
                LoadMsg::Thumb(p, img) => {
                    if let Some(c) = self.clips.iter_mut().find(|c| c.path == p) {
                        c.thumb = Some(ctx.load_texture(
                            p.to_string_lossy(),
                            img,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
                LoadMsg::Info {
                    path,
                    duration,
                    fps,
                } => {
                    let selected = self.selected.as_ref() == Some(&path);
                    if let Some(c) = self.clips.iter_mut().find(|c| c.path == path) {
                        c.duration = duration;
                        c.fps = fps;
                    }
                    if let Some(d) = duration.filter(|_| selected && self.trim_end.is_empty()) {
                        self.trim_end = format_clock(d);
                    }
                }
            }
        }
    }

    fn check_pending(&mut self) {
        if let Some((started, before)) = self.pending_save {
            if self.clips.len() > before {
                self.pending_save = None;
                self.toast("Clip saved");
            } else if started.elapsed() > Duration::from_millis(1400)
                && save_request_path().exists()
            {
                let _ = std::fs::remove_file(save_request_path());
                self.pending_save = None;
                self.toast("The recorder is not running. Start it, then save again.");
            } else if started.elapsed() > Duration::from_secs(6) {
                self.pending_save = None;
                self.toast("No clip was saved. Wait a few seconds and try again.");
            }
        }
        if let Some(started) = self.pending_start {
            // A failed ffmpeg start shows as running for a moment, so wait before confirming.
            if started.elapsed() > Duration::from_secs(3) {
                self.pending_start = None;
                self.toast(if self.recording {
                    "Recorder started"
                } else {
                    "The recorder did not start. If clipr is in the tray, quit it there and try again."
                });
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, action: &mut Option<UiAction>) {
        if self.listening_hotkey || self.confirm_delete {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F5)) {
            *action = Some(UiAction::Reload);
        }
        if self.tab != Tab::Clips {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F)) {
            ctx.memory_mut(|m| m.request_focus(egui::Id::unique("search")));
        }
        if self.selected.is_some()
            && !ctx.text_edit_focused()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
        {
            *action = Some(UiAction::AskDelete);
        }
    }

    /// The whole window, without anything that reaches outside of it.
    fn draw(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        let ctx = ui.ctx().clone();
        if self.icon_tex.is_none() {
            let px = icon::rgba(64);
            self.icon_tex = Some(ctx.load_texture(
                "icon-b",
                egui::ColorImage::from_rgba_unmultiplied([64, 64], &px),
                egui::TextureOptions::LINEAR,
            ));
        }
        let art = self.art.take().filter(Art::is_current);
        let art = art.unwrap_or_else(|| Art::new(&ctx));
        paint_picture(ui, ui.max_rect(), &art.backdrop, 0);
        self.art = Some(art);

        self.shortcuts(&ctx, action);
        self.top_bar(ui, action);
        match self.tab {
            Tab::Clips => self.clips_tab(ui, action),
            Tab::Settings => self.settings_tab(ui, action),
        }
        self.show_toast(&ctx);
        self.delete_dialog(&ctx, action);
    }

    fn show_toast(&mut self, ctx: &egui::Context) {
        let Some((msg, until)) = &self.toast else {
            return;
        };
        if Instant::now() >= *until {
            self.toast = None;
            return;
        }
        let lift = if self.tab == Tab::Settings && self.dirty() {
            -104.0
        } else {
            -24.0
        };
        egui::Area::new(egui::Id::unique("toast"))
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, lift))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(pal().text)
                    .corner_radius(22)
                    .inner_margin(Margin::symmetric(22, 12))
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(msg).color(pal().bg))
                                .wrap_mode(egui::TextWrapMode::Extend),
                        );
                    });
            });
    }

    fn delete_dialog(&mut self, ctx: &egui::Context, action: &mut Option<UiAction>) {
        if !self.confirm_delete {
            return;
        }
        let name = self
            .selected_index()
            .map(|i| self.clips[i].name.clone())
            .unwrap_or_else(|| "This clip".into());
        let modal = egui::Modal::new(egui::Id::unique("confirm_delete"))
            .frame(Frame::window(&ctx.global_style()))
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.label(title("Move clip to Recycle Bin?", 23.0));
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!("You can restore “{name}” from there later."))
                        .color(pal().muted),
                );
                ui.add_space(18.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), CONTROL_H),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        if button(ui, "Move to Recycle Bin", Kind::Primary, None, true).clicked() {
                            *action = Some(UiAction::Delete);
                        }
                        if button(ui, "Cancel", Kind::Quiet, None, true).clicked() {
                            self.confirm_delete = false;
                        }
                    },
                );
            });
        if modal.should_close() {
            self.confirm_delete = false;
        }
    }

    /// Changes only the theme in config.toml, so open edits in Settings stay unsaved.
    fn switch_theme(&mut self, ctx: &egui::Context) {
        let light = !self.cfg.light_theme;
        self.cfg.light_theme = light;
        self.settings.light_theme = light;
        theme::apply(ctx, light);
        theme::color_caption();
        let mut saved = crate::config::read_saved().unwrap_or_else(|| self.cfg.clone());
        saved.light_theme = light;
        if crate::config::save(&saved).is_err() {
            self.toast("Could not write config.toml, so the theme resets next time");
        }
    }

    fn handle_action(&mut self, action: UiAction, ctx: &egui::Context) {
        match action {
            UiAction::Reload => {
                self.reload(ctx);
                self.toast("Clips refreshed");
            }
            UiAction::OpenFolder => {
                let _ = Command::new("explorer").arg(&self.cfg.clips_dir).spawn();
            }
            UiAction::SaveClip => self.request_save_clip(),
            UiAction::SwitchTheme => self.switch_theme(ctx),
            UiAction::StartRecorder => {
                let started = std::env::current_exe().and_then(|exe| Command::new(exe).spawn());
                if started.is_ok() {
                    self.pending_start = Some(Instant::now());
                } else {
                    self.toast("Could not start the recorder");
                }
            }
            UiAction::Play(path) => match self.play(&path) {
                Ok(s) => self.toast(s),
                Err(_) => self.toast("Could not open clip"),
            },
            UiAction::Reveal(path) => {
                if self.reveal(&path).is_err() {
                    self.toast("Could not show clip in folder");
                }
            }
            UiAction::Select(path) => self.select_path(path),
            UiAction::Rename => match self.rename_selected() {
                Ok(s) => {
                    self.toast(s);
                    self.reload(ctx);
                }
                Err(e) => self.toast(e),
            },
            UiAction::Trim => match self.trim_selected() {
                Ok((s, path)) => {
                    self.toast(s);
                    self.reload(ctx);
                    self.select_path(path);
                }
                Err(e) => self.toast(e),
            },
            UiAction::AskDelete => self.confirm_delete = true,
            UiAction::Delete => match self.delete_selected() {
                Ok(s) => {
                    self.toast(s);
                    self.reload(ctx);
                }
                Err(e) => {
                    self.confirm_delete = false;
                    self.toast(e);
                }
            },
            UiAction::SaveSettings => match self.persist_settings() {
                Ok(s) => {
                    self.sync_drafts_from_settings();
                    self.toast(s);
                    self.reload(ctx);
                }
                Err(e) => self.toast(e),
            },
            UiAction::DiscardSettings => {
                self.settings = self.cfg.clone();
                self.listening_hotkey = false;
                self.sync_drafts_from_settings();
            }
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        egui::Panel::top("top_bar")
            .exact_size(76.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().inner_margin(Margin::symmetric(EDGE, 14)))
            .show(ui, |ui| {
                // Three overlapping layers keep the tabs in the middle of the window.
                let bar = ui.max_rect();
                let layer = |layout| egui::UiBuilder::new().max_rect(bar).layout(layout);
                ui.scope_builder(layer(Layout::left_to_right(Align::Center)), |ui| {
                    if let Some(tex) = &self.icon_tex {
                        ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(36.0)));
                    }
                    ui.add_space(2.0);
                    ui.label(title("clipr", 25.0));
                });
                ui.scope_builder(layer(Layout::top_down(Align::Center)), |ui| {
                    let count = self.clips.len().to_string();
                    let mark = if self.dirty() { "Unsaved" } else { "" };
                    let names = [("Clips", count.as_str()), ("Settings", mark)];
                    let now = usize::from(self.tab == Tab::Settings);
                    match tabs(ui, &names, Some(now), None, 48.0) {
                        Some(0) => {
                            self.tab = Tab::Clips;
                            self.listening_hotkey = false;
                        }
                        Some(_) => self.tab = Tab::Settings,
                        None => {}
                    }
                });
                ui.scope_builder(layer(Layout::right_to_left(Align::Center)), |ui| {
                    let (name, paint): (_, fn(&egui::Painter, _, _)) = if theme::is_light() {
                        ("Dark theme", paint_moon)
                    } else {
                        ("Light theme", paint_sun)
                    };
                    if icon_button(ui, name, paint).clicked() {
                        *action = Some(UiAction::SwitchTheme);
                    }
                    // The Clips view has the big one.
                    if self.tab == Tab::Settings {
                        self.recorder_button(ui, Kind::Primary, None, CONTROL_H, action);
                    }
                    self.recorder_status(ui);
                });
            });
    }

    fn recorder_status(&self, ui: &mut egui::Ui) {
        let p = pal();
        let (label, tip) = if self.recording {
            let secs = self.cfg.buffer_seconds;
            ("Recording", format!("Keeps the last {secs} seconds."))
        } else {
            (
                "Not recording",
                "Start the recorder to save clips.".to_owned(),
            )
        };
        let text = ui
            .painter()
            .layout_no_wrap(label.to_owned(), text_font(14.0), p.text);
        let size = Vec2::new(text.size().x + 30.0, CONTROL_H);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
        let dot = rect.left_center() + Vec2::new(10.0, 0.0);
        if self.recording {
            ui.painter().circle_filled(dot, 5.0, p.accent);
        } else {
            let line = Stroke::new(1.5, p.dim);
            ui.painter().circle_stroke(dot, 4.0, line);
        }
        let at = rect.left_center() + Vec2::new(22.0, -text.size().y / 2.0);
        ui.painter().galley(at, text, p.text);
        resp.on_hover_text(tip);
    }

    /// "Save clip" while recording, "Start recorder" otherwise.
    fn recorder_button(
        &self,
        ui: &mut egui::Ui,
        kind: Kind,
        width: Option<f32>,
        height: f32,
        action: &mut Option<UiAction>,
    ) {
        let (busy, label) = match (self.recording, &self.pending_save, &self.pending_start) {
            (true, Some(_), _) => (true, "Saving"),
            (true, None, _) => (false, "Save clip"),
            (false, _, Some(_)) => (true, "Starting"),
            (false, _, None) => (false, "Start recorder"),
        };
        if button_sized(ui, label, kind, width, height, !busy).clicked() {
            *action = Some(if self.recording {
                UiAction::SaveClip
            } else {
                UiAction::StartRecorder
            });
        }
    }

    /// Wide banner with the recorder state and its one main action.
    fn hero(&self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        const BUTTON_W: f32 = 172.0;
        const BUTTON_H: f32 = 54.0;
        let p = pal();
        let size = Vec2::new(ui.available_width(), 132.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let (kind, head_color, sub_color) = match &self.art {
            Some(art) if self.recording => {
                paint_picture(ui, rect, &art.hero, 28);
                (Kind::OnRed, WHITE, Color32::from_rgb(255, 232, 228))
            }
            _ => {
                ui.painter().rect_filled(rect, 28, p.panel);
                (Kind::Primary, p.text, p.muted)
            }
        };
        let inner = rect.shrink2(Vec2::new(32.0, 20.0));
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| self.recorder_button(ui, kind, Some(BUTTON_W), BUTTON_H, action),
        );

        let mut room = inner.width() - BUTTON_W - 24.0;
        let key = self.cfg.hotkey.trim();
        let mut sub = "Start the recorder to save clips.".to_owned();
        if self.recording {
            let caps = Keycaps::new(ui, key, BUTTON_H);
            if room - caps.width() >= 390.0 {
                let x = inner.right() - BUTTON_W - 16.0 - caps.width();
                let at = egui::pos2(x, inner.center().y - BUTTON_H / 2.0);
                let (face, side) = (Color32::from_rgb(58, 27, 33), Color32::from_rgb(36, 16, 20));
                caps.paint(ui.painter(), at, face, side, WHITE);
                room -= caps.width() + 16.0;
                sub = "Press the shortcut in your game, or save from here.".into();
            } else {
                sub = format!("Press {key} in your game, or save from here.");
            }
        }
        let head = if self.recording {
            format!("Keeping the last {} seconds", self.cfg.buffer_seconds)
        } else {
            "Not recording".to_owned()
        };
        let head_size = if room >= 390.0 { 31.0 } else { 25.0 };
        let wrap = |text: String, font, color| ui.painter().layout(text, font, color, room);
        let head = wrap(head, theme::display_font(head_size), head_color);
        let sub = wrap(sub, text_font(14.5), sub_color);
        let height = head.size().y + 4.0 + sub.size().y;
        let mut at = egui::pos2(inner.left(), inner.center().y - height / 2.0);
        let step = head.size().y + 4.0;
        ui.painter().galley(at, head, head_color);
        at.y += step;
        ui.painter().galley(at, sub, sub_color);
    }

    fn clips_tab(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        let wide = ui.available_width() >= 940.0 && !self.clips.is_empty();
        let inspector_margin = Margin::same(20);
        if wide {
            egui::Panel::right("inspector")
                .exact_size(INSPECTOR_W + f32::from(EDGE))
                .resizable(false)
                .show_separator_line(false)
                .frame(Frame::new().inner_margin(Margin {
                    right: EDGE,
                    bottom: EDGE,
                    ..Margin::ZERO
                }))
                .show(ui, |ui| {
                    ui.painter().rect_filled(ui.max_rect(), 28, pal().panel);
                    egui::ScrollArea::vertical()
                        .id_salt("inspector_scroll")
                        .auto_shrink([false, false])
                        .content_margin(inspector_margin)
                        .show(ui, |ui| self.inspector(ui, action));
                });
        }
        let right = if wide { 20 } else { EDGE };
        let side = Margin {
            left: EDGE,
            right,
            ..Margin::ZERO
        };
        egui::Panel::top("clips_header")
            .exact_size(if self.clips.is_empty() { 132.0 } else { 212.0 })
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().inner_margin(side))
            .show(ui, |ui| {
                self.hero(ui, action);
                if !self.clips.is_empty() {
                    ui.add_space(16.0);
                    self.clips_header(ui, action);
                }
            });
        egui::CentralPanel::default()
            .frame(Frame::new())
            .show(ui, |ui| {
                if self.clips.is_empty() {
                    self.no_clips(ui, action);
                    return;
                }
                let q = self.filter.trim().to_lowercase();
                let visible: Vec<usize> = self
                    .clips
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| {
                        (q.is_empty() || c.name.to_lowercase().contains(&q))
                            && (!self.trimmed_only || is_trimmed_name(&c.name))
                    })
                    .map(|(i, _)| i)
                    .collect();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .content_margin(Margin {
                        bottom: EDGE,
                        ..side
                    })
                    .show(ui, |ui| {
                        if visible.is_empty() {
                            self.no_matches(ui);
                        } else {
                            self.clip_grid(ui, &visible, action);
                        }
                        if !wide {
                            ui.add_space(16.0);
                            Frame::new()
                                .fill(pal().panel)
                                .corner_radius(28)
                                .inner_margin(inspector_margin)
                                .show(ui, |ui| self.inspector(ui, action));
                        }
                    });
            });
    }

    fn clips_header(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        let roomy = ui.available_width() >= 780.0;
        center_row(ui, 56.0, |ui| {
            ui.label(title("Clips", 27.0));
            let used = format_size(self.library_bytes());
            let short = if roomy {
                format!("{used} used by clips")
            } else {
                used.clone()
            };
            ui.label(note(short))
                .on_hover_text(format!("{used} used by clips"));
            ui.add_space(8.0);
            let picked = segmented(
                ui,
                &["All", "Trimmed"],
                Some(usize::from(self.trimmed_only)),
                None,
            );
            if let Some(i) = picked {
                self.trimmed_only = i == 1;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, "Refresh (F5)", paint_refresh).clicked() {
                    *action = Some(UiAction::Reload);
                }
                let folder = if roomy {
                    button(ui, "Open folder", Kind::Quiet, None, true)
                } else {
                    icon_button(ui, "Open folder", paint_folder)
                };
                if folder
                    .on_hover_text(self.cfg.clips_dir.display().to_string())
                    .clicked()
                {
                    *action = Some(UiAction::OpenFolder);
                }
                let w = ui.available_width().min(240.0);
                ui.add(
                    field(&mut self.filter, w)
                        .id(egui::Id::unique("search"))
                        .hint_text("Search clips"),
                );
            });
        });
    }

    fn no_clips(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.28).max(32.0));
            ui.label(title("No clips yet", 34.0));
            ui.add_space(2.0);
            let (key, secs) = (self.cfg.hotkey.trim(), self.cfg.buffer_seconds);
            let text = if self.recording {
                format!("Press {key} while you play to save the last {secs} seconds.")
            } else {
                format!(
                    "Start the recorder, then press {key} while you play\nto save the last {secs} seconds."
                )
            };
            ui.label(RichText::new(text).size(15.0).color(pal().muted));
            ui.add_space(14.0);
            const W: f32 = 132.0;
            let row = Vec2::new(W * 2.0 + ui.spacing().item_spacing.x, CONTROL_H);
            ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
                if button(ui, "Open folder", Kind::Quiet, Some(W), true).clicked() {
                    *action = Some(UiAction::OpenFolder);
                }
                if button(ui, "Refresh", Kind::Quiet, Some(W), true).clicked() {
                    *action = Some(UiAction::Reload);
                }
            });
            ui.add_space(4.0);
            ui.label(note(self.cfg.clips_dir.display().to_string()));
        });
    }

    fn no_matches(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(96.0);
            let q = self.filter.trim();
            ui.label(title(
                if q.is_empty() {
                    "No trimmed clips yet".to_owned()
                } else {
                    format!("No clips match “{q}”")
                },
                23.0,
            ));
            ui.add_space(8.0);
            if button(ui, "Show all clips", Kind::Quiet, None, true).clicked() {
                self.filter.clear();
                self.trimmed_only = false;
            }
        });
    }

    fn clip_grid(&mut self, ui: &mut egui::Ui, visible: &[usize], action: &mut Option<UiAction>) {
        let gap = 14.0;
        let width = ui.available_width();
        let cols = grid_columns(width, gap);
        let card_w = (width - gap * (cols - 1) as f32) / cols as f32;
        ui.spacing_mut().item_spacing = Vec2::splat(gap);
        for row in visible.chunks(cols) {
            ui.horizontal(|ui| {
                for &i in row {
                    self.clip_card(ui, i, card_w, action);
                }
            });
        }
    }

    fn clip_card(&self, ui: &mut egui::Ui, i: usize, card_w: f32, action: &mut Option<UiAction>) {
        const PAD: f32 = 8.0;
        let p = pal();
        let clip = &self.clips[i];
        let selected = self.selected.as_ref() == Some(&clip.path);
        let thumb_size = Vec2::new(card_w - PAD * 2.0, (card_w - PAD * 2.0) * 9.0 / 16.0);
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(card_w, PAD + thumb_size.y + 66.0), Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let id = egui::Id::unique(("clip", &clip.path));
        let resp = ui.interact(rect, id, Sense::click());
        let thumb = egui::Rect::from_min_size(rect.min + Vec2::splat(PAD), thumb_size);
        let play_rect = egui::Rect::from_center_size(thumb.center(), Vec2::splat(56.0));
        let play = ui.interact(play_rect, id.with("play"), Sense::click());
        let hovered = resp.hovered() || play.hovered() || resp.has_focus() || play.has_focus();
        let hot = ease(ui, id.with("hot"), hovered);

        let radius = CornerRadius::same(24);
        let fill = if selected {
            p.panel_hot
        } else {
            p.panel.lerp_to_gamma(p.panel_hot, hot)
        };
        ui.painter().rect_filled(rect, radius, fill);
        if selected {
            let line = Stroke::new(2.5, p.accent);
            ui.painter()
                .rect_stroke(rect, radius, line, egui::StrokeKind::Inside);
        }
        focus_ring(ui, &resp, rect, radius);
        paint_thumb(ui, thumb, clip.thumb.as_ref(), 17);
        if let Some(d) = clip.duration {
            paint_badge(
                ui,
                thumb.right_bottom() - Vec2::splat(8.0),
                Align2::RIGHT_BOTTOM,
                &format_clock(d),
            );
        }
        if is_trimmed_name(&clip.name) {
            paint_badge(
                ui,
                thumb.left_bottom() + Vec2::new(8.0, -8.0),
                Align2::LEFT_BOTTOM,
                "Trimmed",
            );
        }
        if hot > 0.0 {
            let on_play = play.hovered() || play.has_focus();
            paint_play_icon(ui, thumb.center(), 28.0, hot, on_play);
        }

        let left = thumb.left() + 8.0;
        let text_w = thumb.width() - 16.0;
        let name = egui::WidgetText::from(RichText::new(&clip.name).color(p.text)).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            text_w,
            bold_font(14.5),
        );
        let elided = name.elided;
        ui.painter()
            .galley(egui::pos2(left, thumb.bottom() + 10.0), name, p.text);
        let y = thumb.bottom() + 43.0;
        for (x, align, text) in [
            (left, Align2::LEFT_CENTER, format_when(clip.modified)),
            (left + text_w, Align2::RIGHT_CENTER, format_size(clip.size)),
        ] {
            let at = egui::pos2(x, y);
            ui.painter().text(at, align, text, text_font(13.0), p.dim);
        }

        if play.clicked() || resp.double_clicked() {
            *action = Some(UiAction::Play(clip.path.clone()));
        } else if resp.clicked() {
            *action = Some(UiAction::Select(clip.path.clone()));
        }
        if elided {
            resp.on_hover_text(&clip.name);
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        let Some(i) = self.selected_index() else {
            ui.label(title("Select a clip", 21.0));
            ui.label(note("Its details and trim controls show here."));
            return;
        };
        let clip = &self.clips[i];
        let path = clip.path.clone();
        let duration = clip.duration;
        let width = ui.available_width();

        let (rect, preview) =
            ui.allocate_exact_size(Vec2::new(width, width * 9.0 / 16.0), Sense::click());
        paint_thumb(ui, rect, clip.thumb.as_ref(), 18);
        let hot = preview.hovered() || preview.has_focus();
        paint_play_icon(ui, rect.center(), 30.0, 1.0, hot);
        focus_ring(ui, &preview, rect, CornerRadius::same(18));
        if preview.clicked() {
            *action = Some(UiAction::Play(path.clone()));
        }

        ui.add_space(6.0);
        ui.add(egui::Label::new(title(&clip.name, 22.0)).truncate());
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let unknown = || "Unknown".to_owned();
            fact(ui, "Length", &duration.map_or_else(unknown, format_clock));
            fact(ui, "Size", &format_size(clip.size));
            let fps = clip.fps.map_or_else(unknown, |f| format!("{f} fps"));
            fact(ui, "Frame rate", &fps);
            fact(ui, "Saved", &format_when(clip.modified));
        });
        ui.add_space(6.0);
        center_row(ui, CONTROL_H, |ui| {
            let w = half_width(ui);
            if button(ui, "Play", Kind::Primary, Some(w), true).clicked() {
                *action = Some(UiAction::Play(path.clone()));
            }
            if button(ui, "Show in folder", Kind::Quiet, Some(w), true).clicked() {
                *action = Some(UiAction::Reveal(path.clone()));
            }
        });

        ui.add_space(6.0);
        ui.label(title("Name", 16.5));
        let can_rename = clean_name(&self.rename_draft)
            .is_some_and(|n| Some(n.as_str()) != path.file_name().and_then(|f| f.to_str()));
        center_row(ui, CONTROL_H, |ui| {
            let save_w = 92.0;
            let field_w = (ui.available_width() - save_w - ui.spacing().item_spacing.x).max(80.0);
            let edit = ui.add(field(&mut self.rename_draft, field_w));
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let click = button(ui, "Rename", Kind::Quiet, Some(save_w), can_rename).clicked();
            if can_rename && (click || enter) {
                *action = Some(UiAction::Rename);
            }
        });

        ui.add_space(6.0);
        let range = trim_range(&self.trim_start, &self.trim_end, duration);
        center_row(ui, 22.0, |ui| {
            ui.label(title("Trim", 16.5));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let keep = match range {
                    Some((s, e)) => format!("Keeps {}", format_clock(e - s)),
                    None => "Choose the part to keep".into(),
                };
                ui.label(note(keep));
            });
        });
        self.trim_timeline(ui, duration.unwrap_or(0.0));
        center_row(ui, CONTROL_H, |ui| {
            let gap = ui.spacing().item_spacing.x;
            let w = (ui.available_width() - 24.0 - gap * 2.0) / 2.0;
            ui.add(field(&mut self.trim_start, w).hint_text("0:00"));
            ui.add_sized(Vec2::new(24.0, CONTROL_H), egui::Label::new(note("to")));
            ui.add(field(&mut self.trim_end, w).hint_text("0:00"));
        });
        if button(
            ui,
            "Save trimmed copy",
            Kind::Quiet,
            Some(width),
            range.is_some(),
        )
        .clicked()
        {
            *action = Some(UiAction::Trim);
        }
        ui.label(note("The original stays. Cuts can be a second off."));

        ui.add_space(2.0);
        if button(ui, "Move to Recycle Bin", Kind::Danger, Some(width), true).clicked() {
            *action = Some(UiAction::AskDelete);
        }
    }

    fn trim_timeline(&mut self, ui: &mut egui::Ui, duration: f64) {
        let p = pal();
        let width = ui.available_width();
        let (outer, resp) = ui.allocate_exact_size(Vec2::new(width, 44.0), Sense::click_and_drag());
        #[cfg(test)]
        ui.data_mut(|d| d.insert_temp(egui::Id::unique("timeline"), outer));
        // Inset by half a handle so both handles stay inside the panel.
        let rect = outer.shrink2(Vec2::new(6.0, 4.0));
        let radius = CornerRadius::same(12);
        ui.painter().rect_filled(rect, radius, p.control);
        if duration < 1.0 {
            return;
        }
        let s = parse_time(&self.trim_start)
            .unwrap_or(0.0)
            .clamp(0.0, duration);
        let e = parse_time(&self.trim_end)
            .unwrap_or(duration)
            .clamp(0.0, duration);
        let x_of = |t: f64| rect.left() + rect.width() * (t / duration) as f32;

        // Remember which handle was grabbed, so handles cannot swap in the middle of a drag.
        let grab_id = resp.id.with("grab");
        if resp.is_pointer_button_down_on() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let grabbed = ui.data(|d| d.get_temp::<bool>(grab_id));
                let start =
                    grabbed.unwrap_or_else(|| (pos.x - x_of(s)).abs() <= (pos.x - x_of(e)).abs());
                ui.data_mut(|d| d.insert_temp(grab_id, start));
                let t = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64 * duration;
                // The fields hold whole seconds, so keep the handles at least one apart.
                if start {
                    self.trim_start = format_clock(t.min(e.floor() - 1.0).max(0.0));
                } else {
                    self.trim_end = format_clock(t.max(s.ceil() + 1.0).min(duration));
                }
            }
        } else {
            ui.data_mut(|d| d.remove::<bool>(grab_id));
        }

        if e > s {
            let kept = egui::Rect::from_min_max(
                egui::pos2(x_of(s), rect.top()),
                egui::pos2(x_of(e), rect.bottom()),
            );
            ui.painter().rect_filled(kept, radius, p.selection);
            for x in [kept.left(), kept.right()] {
                let handle = egui::Rect::from_center_size(
                    egui::pos2(x, rect.center().y),
                    Vec2::new(12.0, 44.0),
                );
                ui.painter()
                    .rect_filled(handle, CornerRadius::same(6), p.red);
                ui.painter().vline(
                    x,
                    (handle.center().y - 6.0)..=(handle.center().y + 6.0),
                    Stroke::new(2.0, WHITE),
                );
            }
        }
        resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    }

    /// True while the Settings view holds edits that are not in config.toml yet.
    fn dirty(&self) -> bool {
        let c = &self.cfg;
        self.settings != *c
            || self.ffmpeg_draft.trim() != c.ffmpeg
            || self.buffer_draft.trim() != c.buffer_seconds.to_string()
            || self.bitrate_draft.trim() != c.bitrate_mbps.to_string()
            || self.fps_draft.trim() != c.fps.to_string()
            || self.clips_dir_draft.trim() != c.clips_dir.display().to_string()
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        egui::CentralPanel::default()
            .frame(Frame::new())
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("settings_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let all = ui.available_rect_before_wrap();
                        let half = (all.width() / 2.0 - f32::from(EDGE)).min(SETTINGS_W / 2.0);
                        let mid = all.center().x;
                        let column =
                            egui::Rect::from_x_y_ranges(mid - half..=mid + half, all.y_range());
                        ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
                            ui.add_space(12.0);
                            ui.label(title("Settings", 42.0));
                            self.replay_settings(ui);
                            self.monitor_settings(ui);
                            self.sound_settings(ui);
                            self.app_settings(ui);
                            self.video_settings(ui);
                            self.file_settings(ui);
                            // Room for the floating save bar.
                            ui.add_space(104.0);
                        });
                    });
            });
        if self.dirty() {
            self.save_bar(ui.ctx(), action);
        }
    }

    fn save_bar(&self, ctx: &egui::Context, action: &mut Option<UiAction>) {
        egui::Area::new(egui::Id::unique("save_bar"))
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -24.0))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(pal().pop)
                    .stroke(Stroke::new(1.0, pal().line))
                    .corner_radius(32)
                    .shadow(egui::Shadow {
                        offset: [0, 10],
                        blur: 36,
                        spread: 0,
                        color: Color32::from_black_alpha(if theme::is_light() { 50 } else { 130 }),
                    })
                    .inner_margin(Margin {
                        left: 26,
                        right: 12,
                        top: 12,
                        bottom: 12,
                    })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new("You have unsaved changes")
                                    .wrap_mode(egui::TextWrapMode::Extend),
                            );
                            ui.add_space(20.0);
                            if button(ui, "Discard", Kind::Quiet, None, true).clicked() {
                                *action = Some(UiAction::DiscardSettings);
                            }
                            if button(ui, "Save settings", Kind::Primary, None, true).clicked() {
                                *action = Some(UiAction::SaveSettings);
                            }
                        });
                    });
            });
    }

    fn replay_settings(&mut self, ui: &mut egui::Ui) {
        group(ui, "Replay", |ui| {
            let ram = ram_estimate_mb(self.settings.buffer_seconds, self.settings.bitrate_mbps);
            setting_row(
                ui,
                "Clip length",
                &format!("Seconds kept ready to save. Uses about {ram} MB of memory."),
                |ui| {
                    let edit = ui.add(field(&mut self.buffer_draft, 64.0));
                    if edit.changed()
                        && let Ok(v) = self.buffer_draft.trim().parse::<u32>()
                    {
                        self.settings.buffer_seconds = v.clamp(10, 300);
                    }
                    let mut secs = self.settings.buffer_seconds;
                    if slider(ui, &mut secs, 10..=300) {
                        self.settings.buffer_seconds = secs;
                        self.buffer_draft = secs.to_string();
                    }
                },
            );
            setting_row(ui, "Common lengths", "", |ui| {
                const SECS: [u32; 5] = [15, 30, 60, 90, 120];
                let now = SECS.iter().position(|s| *s == self.settings.buffer_seconds);
                let labels = ["15 s", "30 s", "60 s", "90 s", "120 s"];
                if let Some(i) = segmented(ui, &labels, now, Some(CONTROL_W)) {
                    self.settings.buffer_seconds = SECS[i];
                    self.buffer_draft = SECS[i].to_string();
                }
            });
            setting_row(
                ui,
                "Save shortcut",
                "Click the button, then press the keys you want.",
                |ui| {
                    let (label, kind) = if self.listening_hotkey {
                        ("Press keys, or Esc to cancel", Kind::Primary)
                    } else {
                        ("", Kind::Quiet)
                    };
                    let resp = button(ui, label, kind, Some(CONTROL_W), true);
                    if !self.listening_hotkey {
                        let caps = Keycaps::new(ui, self.settings.hotkey.trim(), 28.0);
                        let min = resp.rect.center() - Vec2::new(caps.width() / 2.0, 14.0);
                        let p = pal();
                        caps.paint(ui.painter(), min, p.pop, p.field_line, p.text);
                    }
                    if resp.clicked() {
                        self.listening_hotkey = true;
                    }
                },
            );
            setting_row(ui, "Common shortcuts", "", |ui| {
                const KEYS: [&str; 4] = ["F8", "F9", "Alt+F10", "Ctrl+Shift+S"];
                let now = KEYS.iter().position(|k| *k == self.settings.hotkey);
                if let Some(i) = segmented(ui, &KEYS, now, Some(CONTROL_W)) {
                    self.settings.hotkey = KEYS[i].into();
                    self.listening_hotkey = false;
                }
            });
        });
    }

    fn sound_settings(&mut self, ui: &mut egui::Ui) {
        group(ui, "Sound", |ui| {
            setting_row(
                ui,
                "Record sound",
                "Records what you hear. The microphone is not recorded.",
                |ui| {
                    toggle(ui, &mut self.settings.audio);
                },
            );
            if !self.settings.audio {
                ui.disable();
            }
            setting_row(
                ui,
                "Volume in clips",
                "Only changes the clips, not what you hear.",
                |ui| {
                    let percent = format!("{} %", self.settings.volume);
                    ui.add_sized([52.0, CONTROL_H], egui::Label::new(percent));
                    slider(ui, &mut self.settings.volume, 0..=100);
                },
            );
        });
    }

    /// Looks up apps and monitors in the background every few seconds.
    fn refresh_choices(&mut self, ctx: &egui::Context) {
        if let Some(Ok((apps, monitors))) = self.choices.as_ref().map(|rx| rx.try_recv()) {
            (self.sound_apps, self.monitors) = (apps, monitors);
            self.choices = None;
        }
        let due = |t: Instant| t.elapsed() > Duration::from_secs(3);
        if self.choices_at.is_none_or(due) {
            self.choices_at = Some(Instant::now());
            let (tx, rx) = channel();
            self.choices = Some(rx);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send((apps_with_sound(), monitors::list()));
                ctx.request_repaint();
            });
        }
    }

    fn app_settings(&mut self, ui: &mut egui::Ui) {
        // Apps that were switched earlier stay in the list while they are closed.
        let mut apps: Vec<(String, String, bool)> = self
            .sound_apps
            .iter()
            .map(|a| (a.exe.clone(), a.name.clone(), true))
            .collect();
        let s = &self.settings;
        for exe in self.cfg.skip_apps.iter().chain(&self.cfg.record_apps) {
            add_closed_app(&mut apps, exe);
        }
        for exe in s.skip_apps.iter().chain(&s.record_apps) {
            add_closed_app(&mut apps, exe);
        }
        group(ui, "Apps in your clips", |ui| {
            if !self.settings.audio {
                ui.disable();
            }
            for (exe, name, open) in &apps {
                ui.push_id(exe, |ui| {
                    let desc = if *open { "" } else { "Not open right now." };
                    setting_row(ui, name, desc, |ui| {
                        let mut on = self.settings.records_app(exe);
                        if toggle(ui, &mut on).changed() {
                            self.settings.set_app(exe, on);
                        }
                    });
                });
            }
            let desc = if apps.is_empty() {
                "Play something in an app and it shows up here with its own switch."
            } else {
                "Everything not listed above, and apps you open later."
            };
            setting_row(ui, "All other apps", desc, |ui| {
                let mut on = self.settings.other_apps;
                if toggle(ui, &mut on).changed() {
                    let listed = apps.iter().map(|a| a.0.as_str());
                    self.settings.set_other_apps(on, listed);
                }
            });
        });
    }

    fn monitor_settings(&mut self, ui: &mut egui::Ui) {
        group(ui, "Monitor to record", |ui| {
            if self.monitors.is_empty() {
                let text = if self.choices.is_some() {
                    "Looking for monitors"
                } else {
                    "No monitor found on the main graphics card"
                };
                center_row(ui, 170.0, |ui| ui.label(note(text)));
                return;
            }
            let (area, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 170.0), Sense::hover());
            let rects = monitor_layout(&self.monitors, area.shrink2(Vec2::new(0.0, 10.0)));
            for (m, rect) in self.monitors.iter().zip(rects) {
                let on = self.settings.monitor == m.index;
                if monitor_tile(ui, rect.shrink(3.0), m, on).clicked() {
                    self.settings.monitor = m.index;
                }
            }
            let chosen = |m: &Monitor| m.index == self.settings.monitor;
            if !self.monitors.iter().any(chosen) {
                ui.label(note(
                    "The monitor you chose before is not connected. Click another one.",
                ));
                ui.add_space(10.0);
            }
        });
    }

    fn video_settings(&mut self, ui: &mut egui::Ui) {
        group(ui, "Video", |ui| {
            setting_row(ui, "Frame rate", "Frames per second, up to 240.", |ui| {
                ui.add(field(&mut self.fps_draft, CONTROL_W));
            });
            setting_row(
                ui,
                "Quality",
                "Bitrate in Mbit/s, 1 to 100. Higher looks better and makes bigger files.",
                |ui| {
                    ui.add(field(&mut self.bitrate_draft, CONTROL_W));
                },
            );
            setting_row(
                ui,
                "Video format",
                "Both need an NVIDIA graphics card.",
                |ui| {
                    egui::ComboBox::from_id_salt("encoder")
                        .width(CONTROL_W)
                        .selected_text(encoder_label(&self.settings.encoder))
                        .show_ui(ui, |ui| {
                            for enc in ["h264_nvenc", "hevc_nvenc"] {
                                ui.selectable_value(
                                    &mut self.settings.encoder,
                                    enc.into(),
                                    encoder_label(enc),
                                );
                            }
                        });
                },
            );
        });
    }

    fn file_settings(&mut self, ui: &mut egui::Ui) {
        group(ui, "Files", |ui| {
            setting_row(ui, "Clips folder", "Saved clips go here.", |ui| {
                ui.add(field(&mut self.clips_dir_draft, CONTROL_W))
                    .on_hover_text(&self.clips_dir_draft);
            });
            setting_row(
                ui,
                "FFmpeg",
                "The program that makes the video files. Enter its name or full path.",
                |ui| {
                    ui.add(field(&mut self.ffmpeg_draft, CONTROL_W));
                },
            );
        });
        ui.add_space(4.0);
        ui.label(note(
            "Settings are stored in %APPDATA%\\clipr\\config.toml.",
        ));
    }
}

fn add_closed_app(apps: &mut Vec<(String, String, bool)>, exe: &str) {
    if !apps.iter().any(|a| a.0.eq_ignore_ascii_case(exe)) {
        apps.push((exe.into(), app_label(exe), false));
    }
}

/// The monitors as they stand on the desk, scaled to fit into `area`, centred.
fn monitor_layout(monitors: &[Monitor], area: egui::Rect) -> Vec<egui::Rect> {
    let real = |m: &Monitor| {
        egui::Rect::from_min_size(
            egui::pos2(m.x as f32, m.y as f32),
            Vec2::new(m.width as f32, m.height as f32),
        )
    };
    let all = monitors
        .iter()
        .fold(egui::Rect::NOTHING, |all, m| all.union(real(m)));
    let scale = (area.width() / all.width()).min(area.height() / all.height());
    monitors
        .iter()
        .map(|m| {
            let r = real(m);
            egui::Rect::from_center_size(
                area.center() + (r.center() - all.center()) * scale,
                r.size() * scale,
            )
        })
        .collect()
}

fn monitor_tile(ui: &egui::Ui, rect: egui::Rect, m: &Monitor, on: bool) -> egui::Response {
    let p = pal();
    let resp = ui.interact(
        rect,
        ui.scope_id().with(("monitor", m.index)),
        Sense::click(),
    );
    let radius = CornerRadius::same(18);
    let hot = ease(ui, resp.id.with("hot"), resp.hovered());
    let fill = match (on, resp.is_pointer_button_down_on()) {
        (true, _) => p.red,
        (false, true) => p.control_down,
        (false, false) => p.control.lerp_to_gamma(p.control_hot, hot),
    };
    ui.painter().rect_filled(rect, radius, fill);
    let (text, muted) = if on {
        (WHITE, WHITE)
    } else {
        (p.text, p.muted)
    };
    let small = |s: String| RichText::new(s).size(13.0).color(muted);
    let lines = [
        Some(title(&m.name, 16.0).color(text)),
        Some(small(format!("{} x {}", m.width, m.height))),
        m.hz.map(|hz| small(format!("{hz} Hz"))),
        m.main.then(|| small("Main monitor".into())),
        on.then(|| small("Recorded".into()).font(bold_font(13.0))),
    ];
    let galleys: Vec<_> = lines
        .into_iter()
        .flatten()
        .map(|line| {
            egui::WidgetText::from(line).into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                rect.width() - 16.0,
                text_font(13.0),
            )
        })
        .collect();
    let height: f32 = galleys.iter().map(|g| g.size().y + 2.0).sum();
    let mut y = rect.center().y - height / 2.0;
    let painter = ui.painter().with_clip_rect(rect);
    for g in galleys {
        let (w, h) = (g.size().x, g.size().y);
        painter.galley(egui::pos2(rect.center().x - w / 2.0, y), g, text);
        y += h + 2.0;
    }
    focus_ring(ui, &resp, rect, radius);
    resp
}

fn encoder_label(encoder: &str) -> &str {
    match encoder {
        "h264_nvenc" => "H.264, plays everywhere",
        "hevc_nvenc" => "HEVC, better quality per MB",
        other => other,
    }
}

/// As many cards per row as fit at a readable size.
fn grid_columns(width: f32, gap: f32) -> usize {
    (((width + gap) / (250.0 + gap)).floor() as usize).max(1)
}

/// The part to keep, or `None` when the fields are invalid or nothing would be cut.
fn trim_range(start: &str, end: &str, duration: Option<f64>) -> Option<(f64, f64)> {
    let (s, e) = (parse_time(start)?, parse_time(end)?);
    let whole = duration.is_some_and(|d| s == 0.0 && e >= d.round());
    let past_end = duration.is_some_and(|d| s >= d);
    (e > s && !whole && !past_end).then_some((s, duration.map_or(e, |d| e.min(d.max(s)))))
}

pub fn run(cfg: Config) -> anyhow::Result<()> {
    let icon = egui::IconData {
        rgba: icon::rgba(64),
        width: 64,
        height: 64,
    };
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([1040.0, 680.0])
            .with_title("clipr")
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "clipr",
        opts,
        Box::new(move |cc| {
            cc.egui_ctx.set_fonts(theme::ui_fonts());
            theme::apply(&cc.egui_ctx, cfg.light_theme);
            theme::color_caption();
            let mut app = App::new(cfg);
            app.reload(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

#[cfg(test)]
mod shots;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(clean_name(" boss fight "), Some("boss fight.mp4".into()));
        assert_eq!(clean_name("a.mp4"), Some("a.mp4".into()));
        assert_eq!(clean_name("..\\x"), None);
        assert_eq!(clean_name(""), None);
    }

    #[test]
    fn times() {
        assert_eq!(parse_time("12.5"), Some(12.5));
        assert_eq!(parse_time("1:05"), Some(65.0));
        assert_eq!(parse_time("-3"), None);
        assert_eq!(parse_time("x"), None);
    }

    #[test]
    fn clocks_and_sizes() {
        assert_eq!(format_clock(58.0), "0:58");
        assert_eq!(format_clock(65.2), "1:05");
        assert_eq!(format_size(108_000_000), "108 MB");
        assert!(is_trimmed_name("endgame_1v3_clutch_trim"));
        assert!(!is_trimmed_name("endgame_1v3_clutch"));
    }

    #[test]
    fn ffmpeg_probe_parsers() {
        let sample = "Duration: 00:00:58.12, start: 0.000000, bitrate: 15000 kb/s\n  Stream #0:0: Video: h264, yuv420p, 1920x1080, 60 fps, 60 tbr";
        assert_eq!(parse_ffmpeg_duration(sample), Some(58.12));
        assert_eq!(parse_ffmpeg_fps(sample), Some(60));
        assert_eq!(
            parse_ffmpeg_duration("Duration: N/A, start: 0.000000"),
            None
        );
    }

    #[test]
    fn hotkey_formatting() {
        assert_eq!(
            format_hotkey(true, false, true, "S").as_deref(),
            Some("Ctrl+Shift+S")
        );
        assert_eq!(
            format_hotkey(false, true, false, "F10").as_deref(),
            Some("Alt+F10")
        );
        assert_eq!(
            format_hotkey(false, false, false, "F8").as_deref(),
            Some("F8")
        );
        assert_eq!(format_hotkey(false, false, false, "Nope"), None);
    }

    #[test]
    fn trim_ranges() {
        assert_eq!(trim_range("0:02", "0:05", Some(9.0)), Some((2.0, 5.0)));
        assert_eq!(trim_range("0:02", "0:20", Some(9.0)), Some((2.0, 9.0)));
        assert_eq!(trim_range("0:00", "0:09", Some(9.3)), None);
        assert_eq!(trim_range("0:05", "0:05", Some(9.0)), None);
        assert_eq!(trim_range("0:12", "0:15", Some(9.0)), None);
        assert_eq!(trim_range("x", "0:05", None), None);
    }

    pub(super) fn monitor(index: u32, x: i32, y: i32, width: i32, height: i32) -> Monitor {
        Monitor {
            index,
            name: format!("Screen {}", index + 1),
            x,
            y,
            width,
            height,
            hz: Some(60),
            main: x == 0,
        }
    }

    #[test]
    fn monitors_keep_their_real_arrangement() {
        let area = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), Vec2::new(720.0, 150.0));
        let r = monitor_layout(
            &[
                monitor(0, 0, 0, 1920, 1080),
                monitor(1, -2560, -191, 2560, 1440),
            ],
            area,
        );
        assert!(r[1].right() <= r[0].left() + 0.01, "left one stays left");
        assert!(r.iter().all(|r| area.expand(0.01).contains_rect(*r)));
        assert!((r[1].height() - 150.0).abs() < 0.01, "uses the full height");
        assert!((r[0].width() / r[0].height() - 16.0 / 9.0).abs() < 0.01);
    }

    #[test]
    fn clicking_a_monitor_and_an_app_changes_the_settings() {
        let (ctx, mut app) = (test_ctx(), test_app());
        app.choices_at = Some(Instant::now());
        app.tab = Tab::Settings;
        app.monitors = vec![
            monitor(0, 0, 0, 1920, 1080),
            monitor(1, 1920, 0, 1920, 1080),
        ];
        app.sound_apps = vec![SoundApp {
            exe: "Discord.exe".into(),
            name: "Discord".into(),
        }];
        let mut click = |pos: Option<egui::Pos2>| {
            // The sweep also passes the Record sound switch, which would lock the apps.
            app.settings.audio = true;
            for pressed in [true, false] {
                let events = pos.map_or(vec![], |pos| {
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]
                });
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1360.0, 1400.0),
                    )),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| app.draw(ui, &mut None));
                out.textures_delta.clear();
            }
            (app.settings.monitor, app.settings.skip_apps.clone())
        };
        click(None);
        click(None);
        // Sweep down the column that holds the right monitor, then the one with the switches.
        let mut monitor = 0;
        for y in (5..70).map(|i| i as f32 * 20.0) {
            monitor = monitor.max(click(Some(egui::pos2(814.0, y))).0);
        }
        assert_eq!(monitor, 1);
        let mut skipped = false;
        for y in (10..140).map(|i| i as f32 * 10.0) {
            skipped |= click(Some(egui::pos2(1034.0, y))).1 == ["Discord.exe"];
        }
        assert!(skipped);
    }

    #[test]
    fn grid_adapts_to_width() {
        assert_eq!(grid_columns(300.0, 14.0), 1);
        assert_eq!(grid_columns(514.0, 14.0), 2);
        assert_eq!(grid_columns(780.0, 14.0), 3);
    }

    fn test_app() -> App {
        let mut app = App::new(Config {
            clips_dir: PathBuf::from("no-such-folder"),
            ..Config::default()
        });
        app.clips = vec![Clip {
            path: PathBuf::from("no-such-folder/ace.mp4"),
            name: "ace".into(),
            size: 1,
            modified: UNIX_EPOCH,
            duration: Some(10.0),
            fps: Some(60),
            thumb: None,
        }];
        app.select_path(PathBuf::from("no-such-folder/ace.mp4"));
        app
    }

    /// Runs one frame of the clips view without a window.
    fn frame(ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>) -> Option<UiAction> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1360.0, 860.0),
            )),
            events,
            ..Default::default()
        };
        let mut action = None;
        let mut out = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            app.shortcuts(&ctx, &mut action);
            app.draw(ui, &mut action);
        });
        out.textures_delta.clear();
        action
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    pub(super) fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        ctx.set_fonts(theme::ui_fonts());
        theme::apply(&ctx, false);
        ctx
    }

    #[test]
    fn dragging_a_trim_handle_follows_the_pointer() {
        let (ctx, mut app) = (test_ctx(), test_app());
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![]);
        // The timeline is 10 seconds long.
        let line: egui::Rect = ctx
            .data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("timeline")))
            .expect("timeline")
            .shrink2(Vec2::new(6.0, 0.0));
        let at = |secs: f32| {
            let x = line.left() + line.width() * secs / 10.0;
            egui::pos2(x, line.center().y)
        };
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(at(0.05))]);
        frame(&ctx, &mut app, vec![press(at(0.05), true)]);
        for x in [1.0, 2.0, 3.0] {
            frame(&ctx, &mut app, vec![egui::Event::PointerMoved(at(x))]);
        }
        assert_eq!(
            (app.trim_start.as_str(), app.trim_end.as_str()),
            ("0:03", "0:10")
        );
        // Past the other handle it stops one second short instead of swapping.
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(at(10.5))]);
        assert_eq!(
            (app.trim_start.as_str(), app.trim_end.as_str()),
            ("0:09", "0:10")
        );
        frame(&ctx, &mut app, vec![press(at(10.5), false)]);
    }

    #[test]
    fn keyboard_shortcuts() {
        let (ctx, mut app) = (test_ctx(), test_app());
        frame(&ctx, &mut app, vec![]);
        let delete = || vec![key(egui::Key::Delete, egui::Modifiers::NONE)];
        assert!(matches!(
            frame(&ctx, &mut app, delete()),
            Some(UiAction::AskDelete)
        ));
        app.confirm_delete = true;
        frame(&ctx, &mut app, vec![]);
        frame(
            &ctx,
            &mut app,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert!(!app.confirm_delete, "Esc closes the dialog");
        // The dialog blocks input below it until the frame after it closed.
        frame(&ctx, &mut app, vec![]);

        frame(
            &ctx,
            &mut app,
            vec![key(egui::Key::F, egui::Modifiers::CTRL)],
        );
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![egui::Event::Text("zzz".into())]);
        assert_eq!(app.filter, "zzz");
        // While typing, Delete edits the text and must not touch the clip.
        assert!(frame(&ctx, &mut app, delete()).is_none());
    }
}
