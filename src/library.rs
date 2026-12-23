//! Clip library: list, thumbnail, play, rename, delete (recycle bin), lossless trim.
use crate::config::{Config, app_dir, ram_estimate_mb, save_request_path, validate};
use crate::icon;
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

const BG: Color32 = Color32::from_rgb(6, 7, 11);
const TEXT: Color32 = Color32::from_rgb(244, 245, 248);
const TEXT_MUTED: Color32 = Color32::from_rgb(164, 169, 184);
const TEXT_DIM: Color32 = Color32::from_rgb(112, 117, 135);
const ACCENT: Color32 = Color32::from_rgb(239, 68, 68);
const ACCENT_SOFT_FG: Color32 = Color32::from_rgb(248, 113, 113);
const DANGER_FG: Color32 = Color32::from_rgb(252, 165, 165);
const TRIM_FG: Color32 = Color32::from_rgb(96, 165, 250);
const SIDEBAR: Color32 = Color32::from_rgba_unmultiplied_const(16, 18, 26, 163);
const PANEL: Color32 = Color32::from_rgba_unmultiplied_const(18, 20, 29, 148);
const CARD: Color32 = Color32::from_rgba_unmultiplied_const(22, 25, 36, 143);
const CARD_HOVER: Color32 = Color32::from_rgba_unmultiplied_const(30, 34, 49, 184);
const PILL: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 18);
const PILL_ACTIVE: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 36);
const BORDER: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 26);
const BORDER_STRONG: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 46);
const RIM: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 40);
const ACCENT_SOFT: Color32 = Color32::from_rgba_unmultiplied_const(239, 68, 68, 46);
const ACCENT_BORDER: Color32 = Color32::from_rgba_unmultiplied_const(239, 68, 68, 117);
const DANGER_BG: Color32 = Color32::from_rgba_unmultiplied_const(239, 68, 68, 28);
const DANGER_BORDER: Color32 = Color32::from_rgba_unmultiplied_const(239, 68, 68, 77);
const TRIM_BG: Color32 = Color32::from_rgba_unmultiplied_const(96, 165, 250, 61);
const THUMB_BG: Color32 = Color32::from_rgb(10, 11, 16);
const INPUT_BG: Color32 = Color32::from_rgb(12, 13, 18);
const CONTROL_H: f32 = 36.0;
const PILL_H: f32 = 32.0;
const FONT_INTER_MEDIUM: &str = "Inter-Medium";
const FONT_INTER_SEMIBOLD: &str = "Inter-SemiBold";
const FONT_JB_MONO_MEDIUM: &str = "JetBrainsMono-Medium";
const FONT_SEMIBOLD: &str = "semibold";

fn semibold_family() -> egui::FontFamily {
    egui::FontFamily::Name(FONT_SEMIBOLD.into())
}

fn ui_fonts() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        FONT_INTER_MEDIUM.into(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/Inter-Medium.ttf"
        ))),
    );
    fonts.font_data.insert(
        FONT_INTER_SEMIBOLD.into(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/Inter-SemiBold.ttf"
        ))),
    );
    fonts.font_data.insert(
        FONT_JB_MONO_MEDIUM.into(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/JetBrainsMono-Medium.ttf"
        ))),
    );

    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        family.insert(0, FONT_INTER_MEDIUM.into());
    }
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
        family.insert(0, FONT_JB_MONO_MEDIUM.into());
    }

    let mut semibold = vec![FONT_INTER_SEMIBOLD.into(), FONT_INTER_MEDIUM.into()];
    if let Some(proportional) = fonts.families.get(&egui::FontFamily::Proportional) {
        for name in proportional {
            if !semibold.iter().any(|existing| existing == name) {
                semibold.push(name.clone());
            }
        }
    }
    fonts.families.insert(semibold_family(), semibold);
    fonts
}

fn apply_fonts(ctx: &egui::Context) {
    ctx.set_fonts(ui_fonts());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Clips,
    Customize,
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
    clips_stamp: Option<SystemTime>,
    ffmpeg_draft: String,
    buffer_draft: String,
    bitrate_draft: String,
    fps_draft: String,
    monitor_draft: String,
    clips_dir_draft: String,
    listening_hotkey: bool,
    icon_tex: Option<egui::TextureHandle>,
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

fn apply_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut visuals = egui::Visuals::dark();
    visuals.dark_mode = true;
    visuals.override_text_color = Some(TEXT);
    visuals.weak_text_color = Some(TEXT_MUTED);
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.extreme_bg_color = INPUT_BG;
    visuals.text_edit_bg_color = Some(INPUT_BG);
    visuals.faint_bg_color = CARD;
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.noninteractive.bg_fill = CARD;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.bg_fill = CARD;
    visuals.widgets.inactive.weak_bg_fill = CARD;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.hovered.bg_fill = CARD_HOVER;
    visuals.widgets.hovered.weak_bg_fill = CARD_HOVER;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.active.bg_fill = PILL_ACTIVE;
    visuals.widgets.active.weak_bg_fill = PILL_ACTIVE;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_BORDER);
    visuals.widgets.open.bg_fill = CARD_HOVER;
    visuals.window_corner_radius = CornerRadius::same(20);
    visuals.menu_corner_radius = CornerRadius::same(10);
    for w in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(10);
    }
    ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, visuals);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(12.0, 0.0);
        style.spacing.interact_size = Vec2::new(40.0, CONTROL_H);
        style.spacing.combo_width = 210.0;
        style.spacing.window_margin = Margin::same(16);
        style.visuals.text_edit_bg_color = Some(INPUT_BG);
        style.visuals.extreme_bg_color = INPUT_BG;
        style.text_styles.insert(
            egui::TextStyle::Heading,
            FontId::new(18.0, semibold_family()),
        );
    });
}

fn field(text: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text)
        .background_color(INPUT_BG)
        .margin(Margin::symmetric(10, 8))
        .min_size(Vec2::new(0.0, CONTROL_H))
        .align(Align2::LEFT_CENTER)
}

fn hairline() -> Stroke {
    Stroke::new(1.0, BORDER)
}

fn glass_frame(fill: Color32, radius: u8) -> Frame {
    Frame::new()
        .fill(fill)
        .stroke(hairline())
        .corner_radius(radius)
        .inner_margin(Margin::same(14))
}

fn ghost_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(13.0).color(TEXT))
            .fill(PILL)
            .stroke(hairline())
            .corner_radius(10)
            .min_size(Vec2::new(0.0, CONTROL_H)),
    )
}

fn sized_ghost_button(ui: &mut egui::Ui, label: &str, size: Vec2) -> egui::Response {
    ui.add_sized(
        size,
        egui::Button::new(RichText::new(label).size(13.0).color(TEXT))
            .fill(PILL)
            .stroke(hairline())
            .corner_radius(10)
            .min_size(size),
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
            .corner_radius(10)
            .min_size(Vec2::new(0.0, CONTROL_H)),
    )
}

fn sized_primary_button(
    ui: &mut egui::Ui,
    label: impl Into<egui::WidgetText>,
    size: Vec2,
) -> egui::Response {
    ui.add_sized(
        size,
        egui::Button::new(label)
            .fill(ACCENT)
            .stroke(Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(255, 255, 255, 30),
            ))
            .corner_radius(10)
            .min_size(size),
    )
}

fn danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(13.0).color(DANGER_FG))
            .fill(DANGER_BG)
            .stroke(Stroke::new(1.0, DANGER_BORDER))
            .corner_radius(10)
            .min_size(Vec2::new(0.0, CONTROL_H)),
    )
}

fn sized_danger_button(ui: &mut egui::Ui, label: &str, size: Vec2) -> egui::Response {
    ui.add_sized(
        size,
        egui::Button::new(RichText::new(label).size(13.0).color(DANGER_FG))
            .fill(DANGER_BG)
            .stroke(Stroke::new(1.0, DANGER_BORDER))
            .corner_radius(10)
            .min_size(size),
    )
}

fn pill(ui: &mut egui::Ui, text: &str, active: bool) -> egui::Response {
    pill_h(ui, text, active, CONTROL_H)
}

fn compact_pill(ui: &mut egui::Ui, text: &str, active: bool) -> egui::Response {
    pill_h(ui, text, active, PILL_H)
}

fn pill_h(ui: &mut egui::Ui, text: &str, active: bool, height: f32) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(12.0).color(if active {
            TEXT
        } else {
            TEXT_MUTED
        }))
        .fill(if active { PILL_ACTIVE } else { PILL })
        .stroke(hairline())
        .corner_radius(99)
        .min_size(Vec2::new(0.0, height)),
    )
}

fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = Vec2::new(44.0, 24.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let fill = if *on { ACCENT } else { CARD_HOVER };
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

fn paint_placeholder(ui: &mut egui::Ui, rect: egui::Rect, play_overlay: bool) {
    ui.painter()
        .rect_filled(rect, CornerRadius::same(0), THUMB_BG);
    let label_pos = if play_overlay {
        rect.center() + Vec2::new(0.0, 34.0)
    } else {
        rect.center()
    };
    ui.painter().text(
        label_pos,
        Align2::CENTER_CENTER,
        "No preview",
        FontId::proportional(12.0),
        TEXT_DIM,
    );
}

fn paint_play_icon(ui: &egui::Ui, center: egui::Pos2, radius: f32) {
    ui.painter().circle_filled(
        center,
        radius,
        Color32::from_rgba_unmultiplied(244, 245, 248, 235),
    );
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            center + Vec2::new(-5.0, -8.0),
            center + Vec2::new(-5.0, 8.0),
            center + Vec2::new(9.0, 0.0),
        ],
        BG,
        Stroke::NONE,
    ));
}

fn half_width(ui: &egui::Ui) -> f32 {
    ((ui.available_width() - ui.spacing().item_spacing.x) / 2.0).max(0.0)
}

/// Center children on one midline without consuming leftover panel height.
/// egui's `horizontal_centered` allocates the full remaining height, which stretches cards.
fn center_row<R>(
    ui: &mut egui::Ui,
    height: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), height),
        Layout::left_to_right(Align::Center),
        add_contents,
    )
    .inner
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
        Color32::from_rgba_unmultiplied(6, 7, 11, 200),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(rect.min + pad, galley, TEXT);
}

fn paint_washes(ui: &egui::Ui) {
    let r = ui.max_rect();
    let p = ui.painter();
    p.circle_filled(
        r.left_top() + Vec2::new(80.0, 40.0),
        220.0,
        Color32::from_rgba_unmultiplied(59, 130, 246, 28),
    );
    p.circle_filled(
        r.right_top() + Vec2::new(-60.0, 30.0),
        200.0,
        Color32::from_rgba_unmultiplied(34, 211, 238, 22),
    );
    p.circle_filled(
        r.left_bottom() + Vec2::new(40.0, -20.0),
        240.0,
        Color32::from_rgba_unmultiplied(239, 68, 68, 24),
    );
    p.circle_filled(
        r.right_bottom() + Vec2::new(-40.0, -10.0),
        220.0,
        Color32::from_rgba_unmultiplied(239, 68, 68, 20),
    );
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
            self.trim_start = "0:00".into();
            self.trim_end = c.duration.map(format_clock).unwrap_or_default();
        }
    }

    fn sync_drafts_from_settings(&mut self) {
        self.ffmpeg_draft = self.settings.ffmpeg.clone();
        self.buffer_draft = self.settings.buffer_seconds.to_string();
        self.bitrate_draft = self.settings.bitrate_mbps.to_string();
        self.fps_draft = self.settings.fps.to_string();
        self.monitor_draft = self.settings.monitor.to_string();
        self.clips_dir_draft = self.settings.clips_dir.display().to_string();
    }

    fn library_bytes(&self) -> u64 {
        self.clips.iter().map(|c| c.size).sum()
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
            .map_err(|_| "Clip duration must be a number")?;
        self.settings.bitrate_mbps = self
            .bitrate_draft
            .trim()
            .parse()
            .map_err(|_| "Bitrate must be a number")?;
        self.settings.fps = self
            .fps_draft
            .trim()
            .parse()
            .map_err(|_| "Frame rate must be a number")?;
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
        Ok("Settings saved to %APPDATA%\\clipr\\config.toml. Restart clipr to apply capture changes.".into())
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
    Play(PathBuf),
    Reveal(PathBuf),
    Select(PathBuf),
    Rename,
    Trim,
    AskDelete,
    Delete,
    SaveSettings,
    Customize,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        apply_theme(&ctx);
        paint_washes(ui);
        if self.icon_tex.is_none() {
            let px = icon::rgba(64);
            self.icon_tex = Some(ctx.load_texture(
                "icon-b",
                egui::ColorImage::from_rgba_unmultiplied([64, 64], &px),
                egui::TextureOptions::LINEAR,
            ));
        }
        self.capture_hotkey(&ctx);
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
        self.sidebar(ui, &mut action);
        self.topbar(ui, &mut action);
        match self.tab {
            Tab::Clips => self.clips_tab(ui, &mut action),
            Tab::Customize => self.customize_tab(ui, &mut action),
        }

        if let Some((msg, until)) = &self.toast {
            if Instant::now() < *until {
                egui::Area::new(egui::Id::unique("toast"))
                    .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -22.0))
                    .order(egui::Order::Foreground)
                    .show(&ctx, |ui| {
                        Frame::new()
                            .fill(CARD_HOVER)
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
                        .family(semibold_family())
                        .strong(),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "{name} will be sent to the Windows Recycle Bin so you can restore it later."
                    ))
                    .size(13.0)
                    .color(TEXT_MUTED),
                );
                ui.add_space(12.0);
                center_row(ui, CONTROL_H, |ui| {
                    if ghost_button(ui, "Cancel").clicked() {
                        self.confirm_delete = false;
                    }
                    if danger_button(ui, "Move to Recycle Bin").clicked() {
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
            UiAction::Reveal(path) => match self.reveal(&path) {
                Ok(s) => self.toast(s),
                Err(_) => self.toast("Could not reveal clip"),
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
                    self.sync_drafts_from_settings();
                    self.toast(s);
                    self.reload(ctx);
                }
                Err(e) => self.toast(e),
            },
            UiAction::Customize => self.tab = Tab::Customize,
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        egui::Panel::left("sidebar")
            .exact_size(248.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(SIDEBAR)
                    .inner_margin(Margin::same(16))
                    .stroke(Stroke::NONE),
            )
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 34.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        if let Some(tex) = &self.icon_tex {
                            ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(34.0)));
                        }
                        ui.add_space(8.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(ui.available_width(), 34.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(
                                    RichText::new("clipr")
                                        .size(16.0)
                                        .family(semibold_family())
                                        .strong()
                                        .color(TEXT),
                                );
                                center_row(ui, 16.0, |ui| {
                                    let (dot, _) =
                                        ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                    ui.painter().circle_filled(dot.center(), 4.0, ACCENT);
                                    ui.label(
                                        RichText::new(format!(
                                            "Buffering {}s",
                                            self.settings.buffer_seconds
                                        ))
                                        .size(12.0)
                                        .color(TEXT_MUTED),
                                    );
                                });
                            },
                        );
                    },
                );
                ui.add_space(14.0);
                if nav_button(
                    ui,
                    "Clips",
                    &self.clips.len().to_string(),
                    self.tab == Tab::Clips,
                )
                .clicked()
                {
                    self.tab = Tab::Clips;
                }
                if nav_button(
                    ui,
                    "Customize",
                    &format!(
                        "{}s · {}",
                        self.settings.buffer_seconds,
                        self.settings.hotkey.trim()
                    ),
                    self.tab == Tab::Customize,
                )
                .clicked()
                {
                    self.tab = Tab::Customize;
                }
                ui.add_space(12.0);
                glass_frame(CARD, 14).show(ui, |ui| {
                    center_row(ui, CONTROL_H, |ui| {
                        ui.label(
                            RichText::new("Instant replay")
                                .size(13.0)
                                .family(semibold_family())
                                .strong()
                                .color(TEXT),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new("Live").size(12.0).color(ACCENT_SOFT_FG));
                        });
                    });
                    ui.add_space(8.0);
                    let (bar, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 6.0), Sense::hover());
                    ui.painter().rect_filled(bar, CornerRadius::same(3), PILL);
                    ui.painter().rect_filled(bar, CornerRadius::same(3), ACCENT);
                    ui.add_space(8.0);
                    center_row(ui, CONTROL_H, |ui| {
                        ui.label(
                            RichText::new(format!("Last {}s", self.settings.buffer_seconds))
                                .size(12.0)
                                .color(TEXT_DIM),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} MB RAM",
                                    ram_estimate_mb(
                                        self.settings.buffer_seconds,
                                        self.settings.bitrate_mbps
                                    )
                                ))
                                .size(12.0)
                                .color(TEXT_MUTED),
                            );
                        });
                    });
                    ui.add_space(8.0);
                    if save_clip_button(ui, self.settings.hotkey.trim()).clicked() {
                        *action = Some(UiAction::SaveClip);
                    }
                });
                ui.add_space(12.0);
                let rest = ui.available_size();
                ui.allocate_ui_with_layout(rest, Layout::bottom_up(Align::Min), |ui| {
                    center_row(ui, CONTROL_H, |ui| {
                        let w = half_width(ui);
                        if sized_ghost_button(ui, "Open folder", Vec2::new(w, CONTROL_H)).clicked()
                        {
                            *action = Some(UiAction::OpenFolder);
                        }
                        if sized_ghost_button(ui, "Refresh", Vec2::new(w, CONTROL_H)).clicked() {
                            *action = Some(UiAction::Reload);
                        }
                    });
                    ui.add_space(8.0);
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        glass_frame(PANEL, 14).show(ui, |ui| {
                            ui.label(
                                RichText::new("Library storage")
                                    .size(12.0)
                                    .color(TEXT_MUTED),
                            );
                            ui.label(
                                RichText::new(format_size(self.library_bytes()))
                                    .size(16.0)
                                    .family(semibold_family())
                                    .strong()
                                    .color(TEXT),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(self.cfg.clips_dir.display().to_string())
                                        .size(11.0)
                                        .color(TEXT_DIM),
                                )
                                .truncate(),
                            );
                        });
                    });
                });
            });
    }

    fn topbar(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        egui::Panel::top("topbar")
            .exact_size(64.0)
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(18, 12))
                    .stroke(Stroke::NONE),
            )
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), CONTROL_H),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.label(
                            RichText::new(if self.tab == Tab::Clips {
                                "Clips"
                            } else {
                                "Customize"
                            })
                            .size(18.0)
                            .family(semibold_family())
                            .strong()
                            .color(TEXT),
                        );
                        if self.tab == Tab::Clips {
                            ui.add(
                                field(&mut self.filter)
                                    .desired_width(200.0)
                                    .min_size(Vec2::new(200.0, CONTROL_H))
                                    .hint_text("Search clips..."),
                            );
                            if pill(ui, "All", !self.trimmed_only).clicked() {
                                self.trimmed_only = false;
                            }
                            if pill(ui, "Trimmed", self.trimmed_only).clicked() {
                                self.trimmed_only = true;
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if pill(
                                ui,
                                &format!("Hotkey {}", self.settings.hotkey.trim()),
                                false,
                            )
                            .clicked()
                            {
                                *action = Some(UiAction::Customize);
                            }
                            if pill(
                                ui,
                                &format!("Buffer {}s", self.settings.buffer_seconds),
                                false,
                            )
                            .clicked()
                            {
                                *action = Some(UiAction::Customize);
                            }
                        });
                    },
                );
            });
    }

    fn clips_tab(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        let wide = ui.available_width() >= 720.0;
        if wide {
            egui::Panel::right("inspector")
                .exact_size(360.0)
                .resizable(false)
                .frame(
                    Frame::new()
                        .fill(PANEL)
                        .inner_margin(Margin::same(16))
                        .stroke(Stroke::NONE),
                )
                .show(ui, |ui| self.inspector(ui, action));
        }
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(Margin::same(16)),
            )
            .show(ui, |ui| {
                let q = self.filter.trim().to_ascii_lowercase();
                let visible: Vec<usize> = self
                    .clips
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| {
                        (q.is_empty() || c.name.to_ascii_lowercase().contains(&q))
                            && (!self.trimmed_only || is_trimmed_name(&c.name))
                    })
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
                        });
                    } else {
                        let cols = if ui.available_width() >= 520.0 { 2 } else { 1 };
                        let gap = 14.0;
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
                                        |ui| self.clip_card(ui, i, card_w, action),
                                    );
                                }
                            });
                            ui.add_space(gap);
                        }
                    }
                    if !wide {
                        ui.add_space(8.0);
                        glass_frame(PANEL, 14).show(ui, |ui| self.inspector(ui, action));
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
        let dur = clip.duration.map(format_clock);
        let thumb = clip.thumb.clone();
        let stroke = if selected {
            Stroke::new(1.0, ACCENT_BORDER)
        } else {
            hairline()
        };
        let fill = if selected { CARD_HOVER } else { CARD };

        let inner = Frame::new()
            .fill(fill)
            .stroke(stroke)
            .corner_radius(14)
            .inner_margin(Margin::ZERO)
            .show(ui, |ui| {
                ui.set_width(card_w);
                ui.vertical(|ui| {
                    let thumb_h = card_w * 9.0 / 16.0;
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(card_w, thumb_h), Sense::hover());
                    let play_overlay = selected || ui.rect_contains_pointer(rect);
                    if let Some(tex) = &thumb {
                        ui.put(
                            rect,
                            egui::Image::new(tex)
                                .fit_to_exact_size(rect.size())
                                .corner_radius(CornerRadius {
                                    nw: 14,
                                    ne: 14,
                                    sw: 0,
                                    se: 0,
                                }),
                        );
                    } else {
                        paint_placeholder(ui, rect, play_overlay);
                    }
                    if let Some(d) = &dur {
                        paint_badge(
                            ui,
                            rect.right_bottom() + Vec2::new(-8.0, -8.0),
                            Align2::RIGHT_BOTTOM,
                            d,
                        );
                    }
                    if trimmed {
                        let font = FontId::proportional(11.0);
                        let galley = ui.painter().layout_no_wrap("Trimmed".into(), font, TRIM_FG);
                        let pad = Vec2::new(7.0, 3.0);
                        let size = galley.size() + pad * 2.0;
                        let badge = Align2::LEFT_BOTTOM
                            .anchor_size(rect.left_bottom() + Vec2::new(8.0, -8.0), size);
                        ui.painter().rect(
                            badge,
                            CornerRadius::same(99),
                            TRIM_BG,
                            Stroke::new(1.0, TRIM_FG),
                            egui::StrokeKind::Inside,
                        );
                        ui.painter().galley(badge.min + pad, galley, TRIM_FG);
                    }
                    Frame::new()
                        .inner_margin(Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&name).size(14.0).color(TEXT))
                                    .truncate(),
                            );
                            ui.label(RichText::new(&info).size(12.0).color(TEXT_DIM));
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
            let c = overlay.center();
            paint_play_icon(ui, c, 21.0);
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
                CornerRadius::same(14),
                Stroke::new(1.0, ACCENT_BORDER),
                egui::StrokeKind::Outside,
            );
        }
        let _ = RIM;
    }

    fn inspector(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        let Some(i) = self.selected_index() else {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                ui.label(RichText::new("Select a clip").size(16.0).color(TEXT));
            });
            return;
        };
        let path = self.clips[i].path.clone();
        let name = self.clips[i].name.clone();
        let thumb = self.clips[i].thumb.clone();
        let duration = self.clips[i].duration;
        let size = self.clips[i].size;
        let fps = self.clips[i].fps.unwrap_or(self.cfg.fps);
        let when = format_when(self.clips[i].modified);
        let width = ui.available_width();
        let height = width * 9.0 / 16.0;
        let (rect, preview) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
        ui.painter().rect(
            rect,
            CornerRadius::same(14),
            THUMB_BG,
            hairline(),
            egui::StrokeKind::Inside,
        );
        if let Some(tex) = &thumb {
            ui.put(
                rect,
                egui::Image::new(tex)
                    .fit_to_exact_size(rect.size())
                    .corner_radius(14),
            );
        } else {
            paint_placeholder(ui, rect, true);
        }
        paint_play_icon(ui, rect.center(), 22.0);
        if preview.clicked() {
            *action = Some(UiAction::Play(path.clone()));
        }

        ui.add_space(10.0);
        ui.label(
            RichText::new(&name)
                .size(15.0)
                .family(semibold_family())
                .strong()
                .color(TEXT),
        );
        let stats = match duration {
            Some(d) => format!(
                "{} · {} · {} fps · {}",
                format_clock(d),
                format_size(size),
                fps,
                when
            ),
            None => format!("{} · {} fps · {}", format_size(size), fps, when),
        };
        ui.label(RichText::new(stats).size(12.0).color(TEXT_MUTED));
        ui.add_space(8.0);
        center_row(ui, CONTROL_H, |ui| {
            let w = half_width(ui);
            if sized_primary_button(
                ui,
                RichText::new("Play clip")
                    .size(13.0)
                    .family(semibold_family())
                    .color(Color32::WHITE),
                Vec2::new(w, CONTROL_H),
            )
            .clicked()
            {
                *action = Some(UiAction::Play(path.clone()));
            }
            if sized_ghost_button(ui, "Reveal file", Vec2::new(w, CONTROL_H)).clicked() {
                *action = Some(UiAction::Reveal(path.clone()));
            }
        });

        ui.add_space(12.0);
        ui.label(RichText::new("Rename").size(13.0).color(TEXT_MUTED));
        center_row(ui, CONTROL_H, |ui| {
            let save_w = 96.0;
            let field_w = (ui.available_width() - save_w - ui.spacing().item_spacing.x).max(80.0);
            ui.add(
                field(&mut self.rename_draft)
                    .desired_width(field_w)
                    .min_size(Vec2::new(field_w, CONTROL_H)),
            );
            if sized_ghost_button(ui, "Save name", Vec2::new(save_w, CONTROL_H)).clicked() {
                *action = Some(UiAction::Rename);
            }
        });

        ui.add_space(10.0);
        glass_frame(CARD, 14).show(ui, |ui| {
            let start = parse_time(&self.trim_start);
            let end = parse_time(&self.trim_end);
            let keep = match (start, end) {
                (Some(s), Some(e)) if e > s => format!("Keep {}", format_clock(e - s)),
                _ => "Keep --:--".into(),
            };
            center_row(ui, CONTROL_H, |ui| {
                ui.label(
                    RichText::new("Lossless trim")
                        .size(14.0)
                        .family(semibold_family())
                        .strong()
                        .color(TEXT),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(keep).monospace().size(12.0).color(TEXT_MUTED));
                });
            });
            ui.add_space(6.0);
            self.trim_timeline(ui, duration.unwrap_or(0.0));
            ui.add_space(8.0);
            ui.columns(2, |cols| {
                cols[0].label(RichText::new("Start").size(12.0).color(TEXT_DIM));
                cols[0].add(
                    field(&mut self.trim_start)
                        .desired_width(f32::INFINITY)
                        .min_size(Vec2::new(0.0, CONTROL_H))
                        .font(egui::TextStyle::Monospace),
                );
                cols[1].label(RichText::new("End").size(12.0).color(TEXT_DIM));
                cols[1].add(
                    field(&mut self.trim_end)
                        .desired_width(f32::INFINITY)
                        .min_size(Vec2::new(0.0, CONTROL_H))
                        .hint_text("MM:SS")
                        .font(egui::TextStyle::Monospace),
                );
            });
            ui.add_space(8.0);
            if sized_ghost_button(
                ui,
                "Save lossless trim",
                Vec2::new(ui.available_width(), CONTROL_H),
            )
            .clicked()
            {
                *action = Some(UiAction::Trim);
            }
        });

        ui.add_space(12.0);
        if sized_danger_button(
            ui,
            "Move to Recycle Bin",
            Vec2::new(ui.available_width(), CONTROL_H),
        )
        .clicked()
        {
            *action = Some(UiAction::AskDelete);
        }
        ui.label(
            RichText::new("Sent to Windows Recycle Bin so you can restore it later.")
                .size(12.0)
                .color(TEXT_DIM),
        );
    }

    fn trim_timeline(&mut self, ui: &mut egui::Ui, duration: f64) {
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click_and_drag());
        ui.painter().rect(
            rect,
            CornerRadius::same(8),
            CARD_HOVER,
            hairline(),
            egui::StrokeKind::Inside,
        );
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
            ui.painter()
                .rect_filled(range, CornerRadius::ZERO, ACCENT_SOFT);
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
            if (t - s).abs() <= (t - e).abs() {
                self.trim_start = format_clock(t.min(e - 0.1).max(0.0));
            } else {
                self.trim_end = format_clock(t.max(s + 0.1).min(duration));
            }
        }
    }

    fn customize_tab(&mut self, ui: &mut egui::Ui, action: &mut Option<UiAction>) {
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(Margin::same(18)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.set_max_width(780.0);
                    let gap = 12.0;
                    let col_w = ((ui.available_width() - gap) / 2.0).max(280.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(col_w * 2.0 + gap, 0.0),
                        Layout::left_to_right(Align::Min),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            ui.allocate_ui_with_layout(
                                Vec2::new(col_w, 0.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_min_width(col_w);
                                    ui.set_max_width(col_w);
                                    glass_frame(PANEL, 20).show(ui, |ui| {
                                        ui.set_min_height(214.0);
                                        ui.label(
                                            RichText::new("Clip duration")
                                                .size(16.0)
                                                .family(semibold_family())
                                                .strong()
                                                .color(TEXT),
                                        );
                                        ui.label(
                                            RichText::new(
                                                "How many seconds of instant replay stay in RAM.",
                                            )
                                            .size(12.0)
                                            .color(TEXT_DIM),
                                        );
                                        ui.add_space(8.0);
                                        center_row(ui, CONTROL_H, |ui| {
                                            for secs in [15, 30, 60, 90, 120] {
                                                if compact_pill(
                                                    ui,
                                                    &format!("{secs}s"),
                                                    self.settings.buffer_seconds == secs,
                                                )
                                                .clicked()
                                                {
                                                    self.settings.buffer_seconds = secs;
                                                    self.buffer_draft = secs.to_string();
                                                }
                                            }
                                        });
                                        ui.add_space(8.0);
                                        let mut secs = self.settings.buffer_seconds;
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(ui.available_width(), CONTROL_H),
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                ui.spacing_mut().slider_width =
                                                    (ui.available_width() - 150.0).max(80.0);
                                                if ui
                                                    .add(
                                                        egui::Slider::new(&mut secs, 10..=300)
                                                            .step_by(5.0)
                                                            .show_value(false),
                                                    )
                                                    .changed()
                                                {
                                                    self.settings.buffer_seconds = secs;
                                                    self.buffer_draft = secs.to_string();
                                                }
                                                if ui
                                                    .add(
                                                        field(&mut self.buffer_draft)
                                                            .desired_width(56.0)
                                                            .min_size(Vec2::new(56.0, CONTROL_H)),
                                                    )
                                                    .changed()
                                                    && let Ok(v) =
                                                        self.buffer_draft.trim().parse::<u32>()
                                                {
                                                    self.settings.buffer_seconds = v.clamp(10, 300);
                                                }
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} MB RAM",
                                                        ram_estimate_mb(
                                                            self.settings.buffer_seconds,
                                                            self.settings.bitrate_mbps
                                                        )
                                                    ))
                                                    .size(13.0)
                                                    .color(TEXT_MUTED),
                                                );
                                            },
                                        );
                                    });
                                },
                            );
                            ui.allocate_ui_with_layout(
                                Vec2::new(col_w, 0.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_min_width(col_w);
                                    ui.set_max_width(col_w);
                                    glass_frame(PANEL, 20).show(ui, |ui| {
                                        ui.set_min_height(214.0);
                                        center_row(ui, CONTROL_H, |ui| {
                                            ui.label(
                                                RichText::new("Clip hotkey")
                                                    .size(16.0)
                                                    .family(semibold_family())
                                                    .strong()
                                                    .color(TEXT),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if ghost_button(ui, "Reset to F8").clicked() {
                                                        self.settings.hotkey = "F8".into();
                                                        self.listening_hotkey = false;
                                                    }
                                                },
                                            );
                                        });
                                        ui.add_space(8.0);
                                        let label = if self.listening_hotkey {
                                            "Listening… press a shortcut, Esc to cancel"
                                        } else {
                                            "Click to record hotkey"
                                        };
                                        if ui
                                            .add_sized(
                                                Vec2::new(ui.available_width(), CONTROL_H),
                                                egui::Button::new(
                                                    RichText::new(label).size(13.0).color(TEXT),
                                                )
                                                .fill(if self.listening_hotkey {
                                                    ACCENT_SOFT
                                                } else {
                                                    CARD
                                                })
                                                .stroke(Stroke::new(
                                                    1.0,
                                                    if self.listening_hotkey {
                                                        ACCENT_BORDER
                                                    } else {
                                                        BORDER
                                                    },
                                                ))
                                                .corner_radius(10)
                                                .min_size(Vec2::new(
                                                    ui.available_width(),
                                                    CONTROL_H,
                                                )),
                                            )
                                            .clicked()
                                        {
                                            self.listening_hotkey = true;
                                        }
                                        ui.label(
                                            RichText::new(format!(
                                                "Current: {}",
                                                self.settings.hotkey
                                            ))
                                            .size(12.0)
                                            .color(TEXT_MUTED),
                                        );
                                        ui.add_space(6.0);
                                        center_row(ui, CONTROL_H, |ui| {
                                            for preset in ["F8", "F9", "Alt+F10", "Ctrl+Shift+S"] {
                                                if compact_pill(
                                                    ui,
                                                    preset,
                                                    self.settings.hotkey == preset,
                                                )
                                                .clicked()
                                                {
                                                    self.settings.hotkey = preset.into();
                                                    self.listening_hotkey = false;
                                                }
                                            }
                                        });
                                    });
                                },
                            );
                        },
                    );
                    ui.add_space(12.0);
                    glass_frame(PANEL, 20).show(ui, |ui| {
                        ui.label(
                            RichText::new("Recording & storage")
                                .size(16.0)
                                .family(semibold_family())
                                .strong()
                                .color(TEXT),
                        );
                        ui.label(
                            RichText::new("Saved to %APPDATA%\\clipr\\config.toml")
                                .size(12.0)
                                .color(TEXT_DIM),
                        );
                        ui.add_space(8.0);
                        setting_row(
                            ui,
                            "Frame rate (FPS)",
                            "GPU capture rate via ddagrab",
                            |ui| {
                                ui.add(
                                    field(&mut self.fps_draft)
                                        .desired_width(210.0)
                                        .min_size(Vec2::new(210.0, CONTROL_H)),
                                );
                            },
                        );
                        setting_row(ui, "Bitrate (Mbit/s)", "NVENC target video bitrate", |ui| {
                            ui.add(
                                field(&mut self.bitrate_draft)
                                    .desired_width(210.0)
                                    .min_size(Vec2::new(210.0, CONTROL_H)),
                            );
                        });
                        setting_row(ui, "Video encoder", "Hardware NVENC encoder", |ui| {
                            ui.allocate_ui_with_layout(
                                Vec2::new(210.0, CONTROL_H),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.spacing_mut().interact_size.y = CONTROL_H;
                                    egui::ComboBox::from_id_salt("encoder")
                                        .width(210.0)
                                        .selected_text(self.settings.encoder.clone())
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut self.settings.encoder,
                                                "h264_nvenc".into(),
                                                "h264_nvenc",
                                            );
                                            ui.selectable_value(
                                                &mut self.settings.encoder,
                                                "hevc_nvenc".into(),
                                                "hevc_nvenc",
                                            );
                                        });
                                },
                            );
                        });
                        setting_row(
                            ui,
                            "Monitor index",
                            "DXGI output index (0 = primary)",
                            |ui| {
                                ui.add(
                                    field(&mut self.monitor_draft)
                                        .desired_width(210.0)
                                        .min_size(Vec2::new(210.0, CONTROL_H)),
                                );
                            },
                        );
                        setting_row(
                            ui,
                            "System audio",
                            "Capture desktop audio via WASAPI",
                            |ui| {
                                toggle(ui, &mut self.settings.audio);
                            },
                        );
                        setting_row(
                            ui,
                            "Clips folder",
                            "Where saved MP4 files are written",
                            |ui| {
                                ui.add(
                                    field(&mut self.clips_dir_draft)
                                        .desired_width(210.0)
                                        .min_size(Vec2::new(210.0, CONTROL_H)),
                                );
                            },
                        );
                        setting_row(
                            ui,
                            "FFmpeg binary",
                            "ffmpeg.exe on PATH, or a full path",
                            |ui| {
                                ui.add(
                                    field(&mut self.ffmpeg_draft)
                                        .desired_width(210.0)
                                        .min_size(Vec2::new(210.0, CONTROL_H)),
                                );
                            },
                        );
                        ui.add_space(10.0);
                        center_row(ui, CONTROL_H, |ui| {
                            if primary_button(
                                ui,
                                RichText::new("Save settings")
                                    .size(13.0)
                                    .family(semibold_family())
                                    .color(Color32::WHITE),
                            )
                            .clicked()
                            {
                                *action = Some(UiAction::SaveSettings);
                            }
                            ui.label(
                                RichText::new("Restart clipr for capture-pipeline changes.")
                                    .size(12.0)
                                    .color(TEXT_DIM),
                            );
                        });
                    });
                });
            });
    }
}

fn nav_button(ui: &mut egui::Ui, label: &str, pill_text: &str, active: bool) -> egui::Response {
    let size = Vec2::new(ui.available_width(), CONTROL_H);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let fill = if active || resp.hovered() {
        PILL_ACTIVE
    } else {
        PILL
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(10),
        fill,
        hairline(),
        egui::StrokeKind::Inside,
    );
    let cy = rect.center().y;
    let icon_c = egui::pos2(rect.left() + 18.0, cy);
    let icon_color = if active { TEXT } else { TEXT_MUTED };
    if label == "Clips" {
        ui.painter().rect_stroke(
            egui::Rect::from_center_size(icon_c, Vec2::new(12.0, 10.0)),
            CornerRadius::same(2),
            Stroke::new(1.4, icon_color),
            egui::StrokeKind::Inside,
        );
        ui.painter()
            .circle_filled(icon_c + Vec2::new(-2.0, -1.0), 1.4, icon_color);
    } else {
        ui.painter().hline(
            icon_c.x - 6.0..=icon_c.x + 6.0,
            cy - 3.0,
            Stroke::new(1.4, icon_color),
        );
        ui.painter().hline(
            icon_c.x - 6.0..=icon_c.x + 6.0,
            cy + 3.0,
            Stroke::new(1.4, icon_color),
        );
        ui.painter()
            .circle_filled(egui::pos2(icon_c.x - 2.0, cy - 3.0), 2.0, icon_color);
        ui.painter()
            .circle_filled(egui::pos2(icon_c.x + 2.0, cy + 3.0), 2.0, icon_color);
    }
    ui.painter().text(
        egui::pos2(rect.left() + 32.0, cy),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        icon_color,
    );
    let badge_font = FontId::proportional(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(pill_text.to_owned(), badge_font, TEXT_MUTED);
    let pad = Vec2::new(7.0, 3.0);
    let badge_size = galley.size() + pad * 2.0;
    let badge = Align2::RIGHT_CENTER.anchor_size(egui::pos2(rect.right() - 8.0, cy), badge_size);
    ui.painter().rect(
        badge,
        CornerRadius::same(99),
        PILL,
        hairline(),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(badge.min + pad, galley, TEXT_MUTED);
    resp
}

fn save_clip_button(ui: &mut egui::Ui, hotkey: &str) -> egui::Response {
    let size = Vec2::new(ui.available_width(), CONTROL_H);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    ui.painter().rect(
        rect,
        CornerRadius::same(10),
        ACCENT,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 30)),
        egui::StrokeKind::Inside,
    );
    let cy = rect.center().y;
    ui.painter()
        .circle_filled(egui::pos2(rect.left() + 18.0, cy), 5.0, Color32::WHITE);
    ui.painter().text(
        egui::pos2(rect.left() + 30.0, cy),
        Align2::LEFT_CENTER,
        "Save clip",
        FontId::new(13.0, semibold_family()),
        Color32::WHITE,
    );
    let key_font = FontId::proportional(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(hotkey.to_owned(), key_font, Color32::WHITE);
    let pad = Vec2::new(7.0, 3.0);
    let key_size = galley.size() + pad * 2.0;
    let key = Align2::RIGHT_CENTER.anchor_size(egui::pos2(rect.right() - 8.0, cy), key_size);
    ui.painter().rect(
        key,
        CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(255, 255, 255, 36),
        Stroke::NONE,
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(key.min + pad, galley, Color32::WHITE);
    resp
}

fn setting_row(ui: &mut egui::Ui, name: &str, desc: &str, control: impl FnOnce(&mut egui::Ui)) {
    center_row(ui, 48.0, |ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(name).size(14.0).color(TEXT));
            ui.label(RichText::new(desc).size(12.0).color(TEXT_DIM));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.set_min_height(CONTROL_H);
            control(ui);
        });
    });
    ui.add_space(6.0);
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
            apply_fonts(&cc.egui_ctx);
            apply_theme(&cc.egui_ctx);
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
                clips_stamp: None,
                ffmpeg_draft: String::new(),
                buffer_draft: String::new(),
                bitrate_draft: String::new(),
                fps_draft: String::new(),
                monitor_draft: String::new(),
                clips_dir_draft: String::new(),
                listening_hotkey: false,
                icon_tex: None,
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
    fn custom_fonts_register() {
        let fonts = ui_fonts();
        for name in ["Inter-Medium", "Inter-SemiBold", "JetBrainsMono-Medium"] {
            assert!(
                fonts.font_data.contains_key(name),
                "missing embedded font data {name}"
            );
        }

        let proportional = fonts
            .families
            .get(&egui::FontFamily::Proportional)
            .expect("proportional family");
        assert_eq!(
            proportional.first().map(String::as_str),
            Some("Inter-Medium")
        );
        assert!(
            proportional.len() > 1,
            "proportional family should keep egui fallbacks"
        );

        let monospace = fonts
            .families
            .get(&egui::FontFamily::Monospace)
            .expect("monospace family");
        assert_eq!(
            monospace.first().map(String::as_str),
            Some("JetBrainsMono-Medium")
        );
        assert!(
            monospace.len() > 1,
            "monospace family should keep egui fallbacks"
        );

        let semibold = fonts
            .families
            .get(&semibold_family())
            .expect("semibold family");
        assert_eq!(semibold.first().map(String::as_str), Some("Inter-SemiBold"));
        assert!(
            semibold.iter().any(|name| name == "Inter-Medium"),
            "semibold family should fall back to Inter-Medium"
        );
    }
}
