//! Clip library: list, thumbnail, play, rename, delete (recycle bin), lossless trim.
use crate::config::{Config, app_dir, ram_estimate_mb, save_request_path, validate};
use crate::recorder::NO_WINDOW;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, RichText, Sense,
    Stroke, Vec2,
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

const BG: Color32 = Color32::from_rgb(9, 9, 11);
const SURFACE: Color32 = Color32::from_rgb(17, 17, 20);
const SURFACE_2: Color32 = Color32::from_rgb(24, 24, 29);
const SURFACE_3: Color32 = Color32::from_rgb(34, 34, 41);
const TEXT: Color32 = Color32::from_rgb(244, 244, 245);
const TEXT_MUTED: Color32 = Color32::from_rgb(161, 161, 170);
const TEXT_DIM: Color32 = Color32::from_rgb(113, 113, 122);
const ACCENT: Color32 = Color32::from_rgb(239, 68, 68);
const DANGER_FG: Color32 = Color32::from_rgb(252, 165, 165);
const TRIM_FG: Color32 = Color32::from_rgb(147, 197, 253);
const BORDER: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 20);
const BORDER_STRONG: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 36);
const ACCENT_SOFT: Color32 = Color32::from_rgba_unmultiplied_const(239, 68, 68, 36);
const ACCENT_BORDER: Color32 = Color32::from_rgba_unmultiplied_const(239, 68, 68, 89);
const THUMB_BG: Color32 = Color32::from_rgb(13, 13, 17);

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
    selected: Option<PathBuf>,
    rename_draft: String,
    trim_start: String,
    trim_end: String,
    confirm_delete: bool,
    toast: Option<(String, Instant)>,
    pending_save: Option<(Instant, usize)>,
    clips_stamp: Option<SystemTime>,
    ffmpeg_draft: String,
    buffer_draft: String,
    bitrate_draft: String,
    monitor_draft: String,
    clips_dir_draft: String,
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
    // Civil date to days; good enough for today/yesterday labels.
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

fn apply_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut visuals = egui::Visuals::dark();
    visuals.dark_mode = true;
    visuals.override_text_color = Some(TEXT);
    visuals.weak_text_color = Some(TEXT_MUTED);
    visuals.panel_fill = BG;
    visuals.window_fill = SURFACE;
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.extreme_bg_color = BG;
    visuals.text_edit_bg_color = Some(BG);
    visuals.faint_bg_color = SURFACE_2;
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.noninteractive.bg_fill = SURFACE;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.bg_fill = SURFACE;
    visuals.widgets.inactive.weak_bg_fill = SURFACE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.hovered.bg_fill = SURFACE_2;
    visuals.widgets.hovered.weak_bg_fill = SURFACE_2;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.active.bg_fill = SURFACE_3;
    visuals.widgets.active.weak_bg_fill = SURFACE_3;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_BORDER);
    visuals.widgets.open.bg_fill = SURFACE_2;
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    visuals.widgets.open.corner_radius = CornerRadius::same(8);
    ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, visuals);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(13.0, 8.0);
        style.spacing.interact_size = Vec2::new(40.0, 36.0);
        style.spacing.window_margin = Margin::same(16);
        style.visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
        style.visuals.text_edit_bg_color = Some(BG);
        style.visuals.extreme_bg_color = BG;
    });
}

fn field(text: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text)
        .background_color(BG)
        .margin(Margin::symmetric(10, 8))
}

fn hairline() -> Stroke {
    Stroke::new(1.0, BORDER)
}

fn ghost_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(13.0).color(TEXT))
            .fill(SURFACE)
            .stroke(hairline())
            .corner_radius(8)
            .min_size(Vec2::new(0.0, 36.0)),
    )
}

fn subtle_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(13.0).color(TEXT))
            .fill(SURFACE_2)
            .stroke(hairline())
            .corner_radius(8)
            .min_size(Vec2::new(0.0, 36.0)),
    )
}

fn primary_button(ui: &mut egui::Ui, label: impl Into<egui::WidgetText>) -> egui::Response {
    ui.add(
        egui::Button::new(label)
            .fill(ACCENT)
            .stroke(Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(255, 255, 255, 30),
            ))
            .corner_radius(8)
            .min_size(Vec2::new(0.0, 36.0)),
    )
}

fn danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(13.0).color(DANGER_FG))
            .fill(Color32::from_rgba_unmultiplied(239, 68, 68, 26))
            .stroke(Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(239, 68, 68, 64),
            ))
            .corner_radius(8)
            .min_size(Vec2::new(0.0, 36.0)),
    )
}

fn seg_button(
    ui: &mut egui::Ui,
    label: &str,
    count: Option<usize>,
    active: bool,
) -> egui::Response {
    let fill = if active {
        SURFACE_3
    } else {
        Color32::TRANSPARENT
    };
    let color = if active { TEXT } else { TEXT_MUTED };
    let mut text = RichText::new(label).size(13.0).color(color);
    if active {
        text = text.strong();
    }
    let mut btn = egui::Button::new(text)
        .fill(fill)
        .corner_radius(7)
        .min_size(Vec2::new(0.0, 30.0));
    if !active {
        btn = btn.stroke(Stroke::NONE);
    }
    let resp = ui.add(btn);
    if let Some(n) = count {
        let galley_pos = resp.rect.right_center() + Vec2::new(-18.0, 0.0);
        ui.painter().text(
            galley_pos,
            Align2::RIGHT_CENTER,
            n.to_string(),
            FontId::monospace(11.0),
            if active { TEXT_MUTED } else { TEXT_DIM },
        );
    }
    resp
}

fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = Vec2::new(44.0, 24.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let fill = if *on { ACCENT } else { SURFACE_3 };
    ui.painter().rect(
        rect,
        CornerRadius::same(12),
        fill,
        Stroke::new(1.0, if *on { ACCENT } else { BORDER_STRONG }),
        egui::StrokeKind::Inside,
    );
    let knob_x = if *on {
        rect.right() - 12.0
    } else {
        rect.left() + 12.0
    };
    ui.painter()
        .circle_filled(egui::pos2(knob_x, rect.center().y), 9.0, Color32::WHITE);
    resp
}

fn paint_placeholder(ui: &mut egui::Ui, rect: egui::Rect) {
    ui.painter()
        .rect_filled(rect, CornerRadius::same(0), THUMB_BG);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        "No preview",
        FontId::proportional(13.0),
        TEXT_DIM,
    );
}

fn paint_badge(ui: &egui::Ui, pos: egui::Pos2, align: Align2, text: &str) {
    let font = FontId::monospace(11.0);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, TEXT);
    let pad = Vec2::new(7.0, 3.0);
    let size = galley.size() + pad * 2.0;
    let rect = align.anchor_size(pos, size);
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(9, 9, 11, 200),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 26)),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(rect.min + pad, galley, TEXT);
}

impl App {
    fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now() + Duration::from_millis(2600)));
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
            self.trim_start = "0".into();
            self.trim_end = c.duration.map(format_clock).unwrap_or_default();
        }
    }

    fn sync_drafts_from_settings(&mut self) {
        self.ffmpeg_draft = self.settings.ffmpeg.clone();
        self.buffer_draft = self.settings.buffer_seconds.to_string();
        self.bitrate_draft = self.settings.bitrate_mbps.to_string();
        self.monitor_draft = self.settings.monitor.to_string();
        self.clips_dir_draft = self.settings.clips_dir.display().to_string();
    }

    fn reload(&mut self, ctx: &egui::Context) {
        let keep = self.selected.clone();
        let paths = list(&self.cfg.clips_dir);
        self.clips_stamp = folder_stamp(&self.cfg.clips_dir);
        self.clips = paths
            .iter()
            .map(|p| {
                let meta = p.metadata().ok();
                Clip {
                    path: p.clone(),
                    name: p.file_stem().unwrap().to_string_lossy().into(),
                    size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                    modified: meta.and_then(|m| m.modified().ok()).unwrap_or(UNIX_EPOCH),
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
            self.trim_start = "0".into();
            self.trim_end.clear();
        }
    }

    fn play(&self, path: &Path) -> Result<String, String> {
        Command::new("explorer")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Ok(format!("Opening {name} in default player"))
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
        let out = self.clips[i]
            .path
            .with_file_name(format!("{stem}_trim.mp4"));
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
            .map_err(|_| "Buffer length must be a number")?;
        self.settings.bitrate_mbps = self
            .bitrate_draft
            .trim()
            .parse()
            .map_err(|_| "Bitrate must be a number")?;
        self.settings.monitor = self
            .monitor_draft
            .trim()
            .parse()
            .map_err(|_| "Monitor index must be a number")?;
        validate(&self.settings)?;
        crate::config::save(&self.settings)
            .map_err(|_| "Could not write config.toml".to_string())?;
        let dir_changed = self.cfg.clips_dir != self.settings.clips_dir;
        self.cfg = self.settings.clone();
        if dir_changed {
            self.selected = None;
        }
        Ok("Settings saved. Restart clipr to apply recorder changes.".into())
    }

    fn request_save_clip(&mut self) {
        let path = save_request_path();
        if std::fs::write(&path, b"1").is_err() {
            self.toast("Could not request a clip save");
            return;
        }
        self.pending_save = Some((Instant::now(), self.clips.len()));
        self.toast("Saving clip from RAM buffer");
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        apply_theme(&ctx);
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

        if folder_stamp(&self.cfg.clips_dir) != self.clips_stamp {
            self.reload(&ctx);
        }
        if let Some((started, before)) = self.pending_save {
            if self.clips.len() > before {
                self.pending_save = None;
                self.toast("Clip saved from RAM buffer");
            } else if started.elapsed() > Duration::from_millis(1400)
                && save_request_path().exists()
            {
                let _ = std::fs::remove_file(save_request_path());
                self.pending_save = None;
                self.toast("Start clipr from the tray to save a clip");
            } else if started.elapsed() > Duration::from_secs(6) {
                self.pending_save = None;
            }
        }
        ctx.request_repaint_after(Duration::from_millis(400));

        let mut action: Option<UiAction> = None;

        egui::Panel::top("topbar")
            .exact_size(60.0)
            .frame(
                Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(24, 12))
                    .stroke(Stroke::NONE),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 5.0, ACCENT);
                    ui.painter()
                        .circle_stroke(dot.center(), 8.0, Stroke::new(3.0, ACCENT_SOFT));
                    ui.label(RichText::new("clipr").size(16.0).strong().color(TEXT));
                    Frame::new()
                        .fill(SURFACE_2)
                        .stroke(hairline())
                        .corner_radius(99)
                        .inner_margin(Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("{}s", self.settings.buffer_seconds))
                                        .monospace()
                                        .size(12.0)
                                        .color(TEXT),
                                );
                                ui.label(RichText::new("RAM buffer").size(12.0).color(TEXT_MUTED));
                            });
                        });

                    ui.add_space((ui.available_width() - 520.0).max(12.0) * 0.35);
                    Frame::new()
                        .fill(SURFACE)
                        .stroke(hairline())
                        .corner_radius(10)
                        .inner_margin(Margin::same(3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                if seg_button(
                                    ui,
                                    "Clips     ",
                                    Some(self.clips.len()),
                                    self.tab == Tab::Clips,
                                )
                                .clicked()
                                {
                                    self.tab = Tab::Clips;
                                }
                                if seg_button(ui, "Settings", None, self.tab == Tab::Settings)
                                    .clicked()
                                {
                                    self.tab = Tab::Settings;
                                }
                            });
                        });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let save = primary_button(
                            ui,
                            RichText::new(format!("Save clip   {}", self.settings.hotkey.trim()))
                                .size(13.0)
                                .color(Color32::WHITE),
                        );
                        if save.clicked() {
                            action = Some(UiAction::SaveClip);
                        }
                        if ghost_button(ui, "Open folder").clicked() {
                            action = Some(UiAction::OpenFolder);
                        }
                        if ghost_button(ui, "Refresh").clicked() {
                            action = Some(UiAction::Reload);
                        }
                    });
                });
            });
        ui.painter()
            .hline(ui.max_rect().x_range(), ui.cursor().top(), hairline());

        match self.tab {
            Tab::Clips => self.clips_tab(ui, &mut action),
            Tab::Settings => self.settings_tab(ui, &mut action),
        }

        if let Some((msg, until)) = &self.toast {
            if Instant::now() < *until {
                egui::Area::new(egui::Id::unique("toast"))
                    .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -22.0))
                    .order(egui::Order::Foreground)
                    .show(&ctx, |ui| {
                        Frame::new()
                            .fill(SURFACE_3)
                            .stroke(Stroke::new(1.0, BORDER_STRONG))
                            .corner_radius(10)
                            .inner_margin(Margin::symmetric(16, 10))
                            .show(ui, |ui| {
                                ui.label(RichText::new(msg).size(13.0).color(TEXT));
                            });
                    });
            } else {
                self.toast = None;
            }
        }

        if self.confirm_delete {
            let name = self
                .selected
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "this clip".into());
            egui::Modal::new(egui::Id::unique("confirm_delete")).show(&ctx, |ui| {
                ui.set_width(360.0);
                ui.label(
                    RichText::new("Move clip to Recycle Bin?")
                        .size(16.0)
                        .strong(),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("{name} will be moved to the Windows Recycle Bin."))
                        .size(13.0)
                        .color(TEXT_MUTED),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ghost_button(ui, "Cancel").clicked() {
                        self.confirm_delete = false;
                    }
                    if danger_button(ui, "Delete").clicked() {
                        action = Some(UiAction::Delete);
                    }
                });
            });
        }

        if let Some(action) = action {
            self.handle_action(action, &ctx);
        }
    }
}

enum UiAction {
    Reload,
    OpenFolder,
    SaveClip,
    Play(PathBuf),
    Select(PathBuf),
    Rename,
    Trim,
    AskDelete,
    Delete,
    SaveSettings,
}

impl App {
    fn handle_action(&mut self, action: UiAction, ctx: &egui::Context) {
        match action {
            UiAction::Reload => {
                self.reload(ctx);
                self.toast(format!("Reloaded {} clips", self.clips.len()));
            }
            UiAction::OpenFolder => {
                let _ = Command::new("explorer").arg(&self.cfg.clips_dir).spawn();
                self.toast("Opened clips folder");
            }
            UiAction::SaveClip => self.request_save_clip(),
            UiAction::Play(path) => match self.play(&path) {
                Ok(s) => self.toast(s),
                Err(_) => self.toast("Could not open clip"),
            },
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
                    self.selected = Some(path);
                    self.reload(ctx);
                }
                Err(e) => self.toast(e),
            },
            UiAction::AskDelete => self.confirm_delete = true,
            UiAction::Delete => match self.delete_selected() {
                Ok(s) => {
                    self.toast(s);
                    self.reload(ctx);
                }
                Err(e) => self.toast(e),
            },
            UiAction::SaveSettings => match self.persist_settings() {
                Ok(s) => {
                    self.toast(s);
                    self.reload(ctx);
                }
                Err(e) => self.toast(e),
            },
        }
    }

    fn clips_tab(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        let wide = ui.available_width() >= 980.0;
        if wide {
            egui::Panel::right("inspector")
                .exact_size(390.0)
                .resizable(false)
                .frame(
                    Frame::new()
                        .fill(SURFACE)
                        .inner_margin(Margin::same(24))
                        .stroke(Stroke::NONE),
                )
                .show(ui, |ui| self.inspector(ui, action));
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin::same(24)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("Clip library")
                                .size(20.0)
                                .strong()
                                .color(TEXT),
                        );
                        ui.label(
                            RichText::new(self.cfg.clips_dir.display().to_string())
                                .size(13.0)
                                .color(TEXT_MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(
                            field(&mut self.filter)
                                .desired_width(240.0)
                                .hint_text("Filter clips..."),
                        );
                    });
                });
                ui.add_space(10.0);
                let q = self.filter.trim().to_ascii_lowercase();
                let visible: Vec<usize> = self
                    .clips
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| q.is_empty() || c.name.to_ascii_lowercase().contains(&q))
                    .map(|(i, _)| i)
                    .collect();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if visible.is_empty() {
                        ui.add_space(40.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(if self.clips.is_empty() {
                                    "No clips yet"
                                } else {
                                    "No clips match that filter"
                                })
                                .size(16.0)
                                .color(TEXT),
                            );
                            ui.label(
                                RichText::new(if self.clips.is_empty() {
                                    "Save a clip with the hotkey, then refresh this library."
                                } else {
                                    "Try a different name."
                                })
                                .size(13.0)
                                .color(TEXT_DIM),
                            );
                        });
                    } else {
                        let cols = if ui.available_width() >= 560.0 { 2 } else { 1 };
                        let gap = 16.0;
                        let card_w = if cols == 2 {
                            (ui.available_width() - gap) / 2.0
                        } else {
                            ui.available_width()
                        };
                        for row in visible.chunks(cols) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for &i in row {
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(card_w, card_w * 9.0 / 16.0 + 72.0),
                                        Layout::top_down(Align::Min),
                                        |ui| {
                                            self.clip_card(ui, i, card_w, action);
                                        },
                                    );
                                }
                            });
                            ui.add_space(gap);
                        }
                    }
                    if !wide {
                        ui.add_space(8.0);
                        Frame::new()
                            .fill(SURFACE)
                            .stroke(hairline())
                            .corner_radius(12)
                            .inner_margin(Margin::same(16))
                            .show(ui, |ui| self.inspector(ui, action));
                    }
                });
            });
    }

    fn clip_card(
        &mut self,
        ui: &mut egui::Ui,
        i: usize,
        card_w: f32,
        action: &mut Option<UiAction>,
    ) {
        let clip = &self.clips[i];
        let selected = self.selected.as_ref() == Some(&clip.path);
        let path = clip.path.clone();
        let name = clip.name.clone();
        let trimmed = is_trimmed_name(&name);
        let info = format!(
            "{} · {}",
            format_when(clip.modified),
            format_size(clip.size)
        );
        let fps = clip.fps.unwrap_or(self.cfg.fps);
        let dur = clip.duration.map(format_clock);
        let thumb = clip.thumb.clone();
        let stroke = if selected {
            Stroke::new(1.0, ACCENT_BORDER)
        } else {
            hairline()
        };
        let fill = if selected { SURFACE_2 } else { SURFACE };

        let inner = Frame::new()
            .fill(fill)
            .stroke(stroke)
            .corner_radius(12)
            .inner_margin(Margin::ZERO)
            .show(ui, |ui| {
                ui.set_width(card_w);
                ui.vertical(|ui| {
                    let thumb_h = card_w * 9.0 / 16.0;
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(card_w, thumb_h), Sense::hover());
                    if let Some(tex) = &thumb {
                        ui.put(
                            rect,
                            egui::Image::new(tex)
                                .fit_to_exact_size(rect.size())
                                .corner_radius(CornerRadius {
                                    nw: 12,
                                    ne: 12,
                                    sw: 0,
                                    se: 0,
                                }),
                        );
                    } else {
                        paint_placeholder(ui, rect);
                    }
                    paint_badge(
                        ui,
                        rect.right_top() + Vec2::new(-8.0, 8.0),
                        Align2::RIGHT_TOP,
                        &format!("{fps} FPS"),
                    );
                    if let Some(d) = &dur {
                        paint_badge(
                            ui,
                            rect.right_bottom() + Vec2::new(-8.0, -8.0),
                            Align2::RIGHT_BOTTOM,
                            d,
                        );
                    }
                    ui.add_space(0.0);
                    Frame::new()
                        .inner_margin(Margin::symmetric(14, 12))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.set_max_width(card_w - 90.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&name).size(14.0).color(TEXT),
                                        )
                                        .truncate(),
                                    );
                                    ui.label(RichText::new(&info).size(12.0).color(TEXT_DIM));
                                });
                                if trimmed {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        Frame::new()
                                            .fill(Color32::from_rgba_unmultiplied(59, 130, 246, 36))
                                            .stroke(Stroke::new(
                                                1.0,
                                                Color32::from_rgba_unmultiplied(59, 130, 246, 64),
                                            ))
                                            .corner_radius(99)
                                            .inner_margin(Margin::symmetric(7, 2))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    RichText::new("Trimmed")
                                                        .size(11.0)
                                                        .color(TRIM_FG),
                                                );
                                            });
                                    });
                                }
                            });
                        });
                });
            });

        let resp = ui.interact(
            inner.response.rect,
            ui.scope_id().with(&path),
            Sense::click(),
        );
        if resp.hovered() || selected {
            let thumb_h = card_w * 9.0 / 16.0;
            let overlay =
                egui::Rect::from_min_size(inner.response.rect.min, Vec2::new(card_w, thumb_h));
            ui.painter().rect_filled(
                overlay,
                CornerRadius {
                    nw: 12,
                    ne: 12,
                    sw: 0,
                    se: 0,
                },
                Color32::from_rgba_unmultiplied(9, 9, 11, 64),
            );
            let c = overlay.center();
            ui.painter().circle_filled(
                c,
                21.0,
                Color32::from_rgba_unmultiplied(244, 244, 245, 235),
            );
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    c + Vec2::new(-5.0, -8.0),
                    c + Vec2::new(-5.0, 8.0),
                    c + Vec2::new(9.0, 0.0),
                ],
                BG,
                Stroke::NONE,
            ));
            let play_rect = egui::Rect::from_center_size(c, Vec2::splat(42.0));
            if ui
                .interact(
                    play_rect,
                    ui.scope_id().with("play").with(&path),
                    Sense::click(),
                )
                .clicked()
            {
                *action = Some(UiAction::Play(path.clone()));
            }
        }
        if resp.double_clicked() {
            *action = Some(UiAction::Play(path));
        } else if resp.clicked() {
            *action = Some(UiAction::Select(path));
        }
        if selected {
            ui.painter().rect_stroke(
                inner.response.rect,
                CornerRadius::same(12),
                Stroke::new(1.0, ACCENT_BORDER),
                egui::StrokeKind::Outside,
            );
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        let Some(i) = self.selected_index() else {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                ui.label(RichText::new("Select a clip").size(16.0).color(TEXT));
                ui.label(
                    RichText::new("Play, rename, trim, or delete it from here.")
                        .size(13.0)
                        .color(TEXT_DIM),
                );
            });
            return;
        };
        let path = self.clips[i].path.clone();
        let thumb = self.clips[i].thumb.clone();
        let duration = self.clips[i].duration;
        let size = self.clips[i].size;
        let width = ui.available_width();
        let height = width * 9.0 / 16.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        ui.painter().rect(
            rect,
            CornerRadius::same(12),
            THUMB_BG,
            hairline(),
            egui::StrokeKind::Inside,
        );
        if let Some(tex) = &thumb {
            ui.put(
                rect,
                egui::Image::new(tex)
                    .fit_to_exact_size(rect.size())
                    .corner_radius(12),
            );
        } else {
            paint_placeholder(ui, rect);
        }
        ui.painter().rect_filled(
            egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 56.0), rect.max),
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 12,
                se: 12,
            },
            Color32::from_rgba_unmultiplied(9, 9, 11, 180),
        );
        let play_pos = rect.left_bottom() + Vec2::new(12.0, -12.0);
        let play_rect = Align2::LEFT_BOTTOM.anchor_size(play_pos, Vec2::new(148.0, 36.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(play_rect), |ui| {
            if primary_button(
                ui,
                RichText::new("Play in Explorer")
                    .size(13.0)
                    .color(Color32::WHITE),
            )
            .clicked()
            {
                *action = Some(UiAction::Play(path.clone()));
            }
        });
        let stats = match duration {
            Some(d) => format!("{} · {}", format_clock(d), format_size(size)),
            None => format_size(size),
        };
        ui.painter().text(
            rect.right_bottom() + Vec2::new(-12.0, -22.0),
            Align2::RIGHT_CENTER,
            stats,
            FontId::monospace(12.0),
            TEXT_MUTED,
        );

        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Clip name").size(13.0).color(TEXT_MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(".mp4 added automatically")
                        .size(12.0)
                        .color(TEXT_DIM),
                );
            });
        });
        ui.horizontal(|ui| {
            ui.add(field(&mut self.rename_draft).desired_width(ui.available_width() - 92.0));
            if subtle_button(ui, "Rename").clicked() {
                *action = Some(UiAction::Rename);
            }
        });

        ui.add_space(8.0);
        Frame::new()
            .fill(BG)
            .stroke(hairline())
            .corner_radius(12)
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                let start = parse_time(&self.trim_start);
                let end = parse_time(&self.trim_end);
                let summary = match (start, end) {
                    (Some(s), Some(e)) if e > s => format!("{:.1}s selected", e - s),
                    _ => "Enter valid start & end".into(),
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Lossless trim").size(14.0).strong().color(TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(summary).monospace().size(12.0).color(TEXT_MUTED));
                    });
                });
                ui.add_space(6.0);
                self.trim_timeline(ui, duration.unwrap_or(0.0));
                ui.add_space(8.0);
                ui.columns(2, |cols| {
                    cols[0].label(RichText::new("Start (s or m:ss)").size(12.0).color(TEXT_DIM));
                    cols[0].add(field(&mut self.trim_start).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
                    cols[1].label(RichText::new("End (s or m:ss)").size(12.0).color(TEXT_DIM));
                    cols[1].add(field(&mut self.trim_end).desired_width(f32::INFINITY).hint_text("s or m:ss").font(egui::TextStyle::Monospace));
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Copies packets directly without re-encoding. Cuts align to 1s keyframes and save as a new _trim.mp4 file.")
                        .size(12.0)
                        .color(TEXT_DIM),
                );
                ui.add_space(6.0);
                if ui.add(egui::Button::new(RichText::new("Save trimmed copy").size(13.0).color(TEXT)).fill(SURFACE_2).stroke(hairline()).corner_radius(8).min_size(Vec2::new(ui.available_width(), 36.0))).clicked() {
                    *action = Some(UiAction::Trim);
                }
            });

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Moves the MP4 file to Windows Recycle Bin.")
                    .size(12.0)
                    .color(TEXT_DIM),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if danger_button(ui, "Delete").clicked() {
                    *action = Some(UiAction::AskDelete);
                }
            });
        });
    }

    fn trim_timeline(&mut self, ui: &mut egui::Ui, duration: f64) {
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::click_and_drag());
        ui.painter().rect(
            rect,
            CornerRadius::same(8),
            SURFACE_2,
            hairline(),
            egui::StrokeKind::Inside,
        );
        for i in 0..42 {
            let x = rect.left() + 6.0 + (rect.width() - 12.0) * (i as f32 / 41.0);
            let h = 8.0 + ((i * 37) % 64) as f32 / 64.0 * 16.0;
            ui.painter().rect_filled(
                egui::Rect::from_center_size(egui::pos2(x, rect.center().y), Vec2::new(2.0, h)),
                CornerRadius::same(2),
                Color32::from_rgba_unmultiplied(161, 161, 170, 90),
            );
        }
        let dur = duration.max(0.001);
        let s = parse_time(&self.trim_start).unwrap_or(0.0).clamp(0.0, dur);
        let e = parse_time(&self.trim_end).unwrap_or(dur).clamp(0.0, dur);
        if e > s {
            let left = rect.left() + rect.width() * (s / dur) as f32;
            let right = rect.left() + rect.width() * (e / dur) as f32;
            let range = egui::Rect::from_min_max(
                egui::pos2(left, rect.top()),
                egui::pos2(right.max(left + 4.0), rect.bottom()),
            );
            ui.painter().rect_filled(
                range,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(239, 68, 68, 51),
            );
            ui.painter()
                .vline(left, rect.y_range(), Stroke::new(3.0, ACCENT));
            ui.painter()
                .vline(right, rect.y_range(), Stroke::new(3.0, ACCENT));
        }
        if let Some(pos) = resp
            .interact_pointer_pos()
            .filter(|_| duration > 0.0 && (resp.dragged() || resp.clicked()))
        {
            let t = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64 * duration;
            let ds = (t - s).abs();
            let de = (t - e).abs();
            if ds <= de {
                self.trim_start = format_clock(t.min(e - 0.1).max(0.0));
            } else {
                self.trim_end = format_clock(t.max(s + 0.1).min(duration));
            }
        }
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(24, 28)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.set_max_width(780.0);
                    ui.vertical_centered(|ui| {
                        ui.set_max_width(780.0);
                        ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                            ui.label(RichText::new("Recorder settings").size(20.0).strong().color(TEXT));
                            ui.label(RichText::new("Stored in %APPDATA%\\clipr\\config.toml").size(13.0).color(TEXT_MUTED));
                            ui.add_space(12.0);
                            let buf = self.buffer_draft.parse().unwrap_or(self.settings.buffer_seconds);
                            let br = self.bitrate_draft.parse().unwrap_or(self.settings.bitrate_mbps);
                            Frame::new()
                                .fill(SURFACE_2)
                                .stroke(hairline())
                                .corner_radius(12)
                                .inner_margin(Margin::symmetric(18, 14))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.label(RichText::new("Estimated RAM ring buffer").size(14.0).color(TEXT));
                                            ui.label(RichText::new("Encoded packets stay in RAM until you hit the hotkey.").size(12.0).color(TEXT_DIM));
                                        });
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(RichText::new(format!("~{} MB", ram_estimate_mb(buf, br))).monospace().size(18.0).strong().color(TEXT));
                                        });
                                    });
                                });
                            ui.add_space(12.0);
                            Frame::new().fill(SURFACE).stroke(hairline()).corner_radius(12).show(ui, |ui| {
                                setting_row(ui, "Save hotkey", "Global shortcut to dump the buffer to MP4", |ui| {
                                    ui.add(field(&mut self.settings.hotkey).desired_width(210.0));
                                });
                                setting_row(ui, "Buffer length (seconds)", "How many seconds of replay stay in RAM", |ui| {
                                    ui.add(field(&mut self.buffer_draft).desired_width(210.0));
                                });
                                setting_row(ui, "Frame rate (FPS)", "GPU capture rate via ddagrab", |ui| {
                                    egui::ComboBox::from_id_salt("fps")
                                        .width(210.0)
                                        .selected_text(format!("{} fps", self.settings.fps))
                                        .show_ui(ui, |ui| {
                                            for fps in [30, 60, 120] {
                                                ui.selectable_value(&mut self.settings.fps, fps, format!("{fps} fps"));
                                            }
                                        });
                                });
                                setting_row(ui, "Bitrate (Mbit/s)", "NVENC target video bitrate", |ui| {
                                    ui.add(field(&mut self.bitrate_draft).desired_width(210.0));
                                });
                                setting_row(ui, "Video encoder", "Hardware NVENC encoder (H.264 or HEVC)", |ui| {
                                    egui::ComboBox::from_id_salt("encoder")
                                        .width(210.0)
                                        .selected_text(self.settings.encoder.clone())
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(&mut self.settings.encoder, "h264_nvenc".into(), "h264_nvenc");
                                            ui.selectable_value(&mut self.settings.encoder, "hevc_nvenc".into(), "hevc_nvenc");
                                        });
                                });
                                setting_row(ui, "Monitor index", "DXGI output index (0 = primary monitor)", |ui| {
                                    ui.add(field(&mut self.monitor_draft).desired_width(210.0));
                                });
                                setting_row(ui, "System audio", "Capture desktop audio via WASAPI loopback", |ui| {
                                    toggle(ui, &mut self.settings.audio);
                                });
                                setting_row(ui, "Clips folder", "Where saved and trimmed MP4 files are written", |ui| {
                                    ui.add(field(&mut self.clips_dir_draft).desired_width(210.0));
                                });
                                setting_row(ui, "ffmpeg path", "ffmpeg.exe on PATH, or a full path", |ui| {
                                    ui.add(field(&mut self.ffmpeg_draft).desired_width(210.0));
                                });
                            });
                            ui.add_space(16.0);
                            ui.horizontal(|ui| {
                                if primary_button(ui, RichText::new("Save settings").size(13.0).color(Color32::WHITE)).clicked() {
                                    *action = Some(UiAction::SaveSettings);
                                }
                                ui.label(RichText::new("Recorder changes apply after restarting clipr.").size(12.0).color(TEXT_DIM));
                            });
                        });
                    });
                });
            });
    }
}

fn setting_row(ui: &mut egui::Ui, name: &str, desc: &str, control: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_space(18.0);
        ui.vertical(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new(name).size(14.0).color(TEXT));
            ui.label(RichText::new(desc).size(12.0).color(TEXT_DIM));
            ui.add_space(10.0);
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(18.0);
            control(ui);
        });
    });
    ui.painter()
        .hline(ui.max_rect().x_range(), ui.cursor().top(), hairline());
}

pub fn run(cfg: Config) -> anyhow::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([960.0, 640.0])
            .with_title("clipr"),
        ..Default::default()
    };
    eframe::run_native(
        "clipr",
        opts,
        Box::new(move |cc| {
            apply_theme(&cc.egui_ctx);
            let (_tx, rx) = channel();
            let mut app = App {
                settings: cfg.clone(),
                cfg,
                clips: vec![],
                loads: rx,
                tab: Tab::Clips,
                filter: String::new(),
                selected: None,
                rename_draft: String::new(),
                trim_start: "0".into(),
                trim_end: String::new(),
                confirm_delete: false,
                toast: None,
                pending_save: None,
                clips_stamp: None,
                ffmpeg_draft: String::new(),
                buffer_draft: String::new(),
                bitrate_draft: String::new(),
                monitor_draft: String::new(),
                clips_dir_draft: String::new(),
            };
            app.sync_drafts_from_settings();
            app.reload(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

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
}
