//! Look of the library window: colors for both themes, fonts and the painted backgrounds.
use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, FontFamily, FontId, Margin, Stroke, TextureHandle,
    TextureOptions, Vec2,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
};

pub const CONTROL_H: f32 = 40.0;
/// Shared width of the control column in Settings.
pub const CONTROL_W: f32 = 320.0;
pub const WHITE: Color32 = Color32::WHITE;

pub struct Palette {
    /// Window color. The backdrop fades into it.
    pub bg: Color32,
    /// Tint at the top of the backdrop, and the caption bar.
    pub veil: Color32,
    glow: Color32,
    /// Cards on the backdrop. See-through, so the glow stays visible.
    pub panel: Color32,
    pub panel_hot: Color32,
    /// Buttons, tracks and other controls, also see-through.
    pub control: Color32,
    pub control_hot: Color32,
    pub control_down: Color32,
    /// Solid surface for things that float above others.
    pub pop: Color32,
    pub line: Color32,
    pub field: Color32,
    pub field_line: Color32,
    /// The one active choice in a group, and the text on it.
    pub pick: Color32,
    pub pick_text: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub dim: Color32,
    pub off: Color32,
    /// Signal red for marks. `red` is darker so white text on it stays readable.
    pub accent: Color32,
    pub red: Color32,
    pub red_hot: Color32,
    pub red_down: Color32,
    pub selection: Color32,
    pub danger: Color32,
    pub danger_hot: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const fn see_through(hex: u32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied_const((hex >> 16) as u8, (hex >> 8) as u8, hex as u8, alpha)
}

static DARK: Palette = Palette {
    bg: rgb(0x141012),
    veil: rgb(0x291a1e),
    glow: rgb(0x6b3339),
    panel: see_through(0xffd6d0, 15),
    panel_hot: see_through(0xffd6d0, 26),
    control: see_through(0xffd6d0, 27),
    control_hot: see_through(0xffd6d0, 44),
    control_down: see_through(0xffd6d0, 60),
    pop: rgb(0x261c1f),
    line: see_through(0xffd6d0, 34),
    field: see_through(0x0d0407, 150),
    field_line: rgb(0x85696c),
    pick: rgb(0xd9bcb7),
    pick_text: rgb(0x33161b),
    text: rgb(0xf0e6e4),
    muted: rgb(0xcbb7b5),
    dim: rgb(0xb09a99),
    off: rgb(0x7d6a6b),
    accent: rgb(0xcf6468),
    red: rgb(0xa13c44),
    red_hot: rgb(0x8d333b),
    red_down: rgb(0x782a31),
    selection: rgb(0x5c343a),
    danger: rgb(0xe6a197),
    danger_hot: see_through(0xcf6468, 40),
};

static LIGHT: Palette = Palette {
    bg: rgb(0xeee7e6),
    veil: rgb(0xe0cfcc),
    glow: rgb(0xefe4e2),
    panel: see_through(0xffffff, 120),
    panel_hot: see_through(0xffffff, 190),
    control: see_through(0x5a1824, 22),
    control_hot: see_through(0x5a1824, 38),
    control_down: see_through(0x5a1824, 54),
    pop: rgb(0xf8f4f3),
    line: see_through(0x5a1824, 36),
    field: see_through(0xffffff, 150),
    field_line: rgb(0x94767a),
    pick: rgb(0x6e323a),
    pick_text: rgb(0xffffff),
    text: rgb(0x2e1a1e),
    muted: rgb(0x5c444a),
    dim: rgb(0x664d53),
    off: rgb(0x9c888c),
    accent: rgb(0xad444c),
    red: rgb(0xa13c44),
    red_hot: rgb(0x8d333b),
    red_down: rgb(0x782a31),
    selection: rgb(0xdbb3b1),
    danger: rgb(0x8f2a33),
    danger_hot: see_through(0xa13c44, 28),
};

static IS_LIGHT: AtomicBool = AtomicBool::new(false);

pub fn is_light() -> bool {
    IS_LIGHT.load(Ordering::Relaxed)
}

/// The colors of the current theme.
pub fn pal() -> &'static Palette {
    if is_light() { &LIGHT } else { &DARK }
}

const FONT_TEXT: &str = "Onest-Medium";
const FONT_TEXT_BOLD: &str = "Onest-SemiBold";
const FONT_DISPLAY: &str = "Gabarito-Bold";
const FONT_INTER_MEDIUM: &str = "Inter-Medium";
const FONT_INTER_SEMIBOLD: &str = "Inter-SemiBold";
const FONT_JB_MONO_MEDIUM: &str = "JetBrainsMono-Medium";

fn semibold_family() -> FontFamily {
    FontFamily::Name("semibold".into())
}

fn display_family() -> FontFamily {
    FontFamily::Name("display".into())
}

pub fn text_font(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, semibold_family())
}

/// Rounder face for headings and big labels.
pub fn display_font(size: f32) -> FontId {
    FontId::new(size, display_family())
}

pub fn ui_fonts() -> egui::FontDefinitions {
    static ONEST: &[u8] = include_bytes!("../assets/fonts/Onest.ttf");
    static GABARITO: &[u8] = include_bytes!("../assets/fonts/Gabarito.ttf");
    let weight = |bytes: &'static [u8], w: f32| {
        egui::FontData::from_static(bytes).tweak(egui::FontTweak {
            coords: egui::epaint::text::VariationCoords::new([(b"wght", w)]),
            ..Default::default()
        })
    };
    let mut fonts = egui::FontDefinitions::default();
    for (name, data) in [
        (FONT_TEXT, weight(ONEST, 450.0)),
        (FONT_TEXT_BOLD, weight(ONEST, 620.0)),
        (FONT_DISPLAY, weight(GABARITO, 680.0)),
        (
            FONT_INTER_MEDIUM,
            egui::FontData::from_static(include_bytes!("../assets/fonts/Inter-Medium.ttf")),
        ),
        (
            FONT_INTER_SEMIBOLD,
            egui::FontData::from_static(include_bytes!("../assets/fonts/Inter-SemiBold.ttf")),
        ),
        (
            FONT_JB_MONO_MEDIUM,
            egui::FontData::from_static(include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf")),
        ),
    ] {
        fonts.font_data.insert(name.into(), Arc::new(data));
    }
    let defaults = fonts.families[&FontFamily::Proportional].clone();
    for (key, first) in [
        (FontFamily::Proportional, vec![FONT_TEXT, FONT_INTER_MEDIUM]),
        (
            semibold_family(),
            vec![FONT_TEXT_BOLD, FONT_INTER_SEMIBOLD, FONT_INTER_MEDIUM],
        ),
        (
            display_family(),
            vec![FONT_DISPLAY, FONT_TEXT_BOLD, FONT_INTER_SEMIBOLD],
        ),
    ] {
        let own = first.into_iter().map(Into::into);
        let names = own.chain(defaults.iter().cloned()).collect();
        fonts.families.insert(key, names);
    }
    if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
        mono.insert(0, FONT_JB_MONO_MEDIUM.into());
    }
    fonts
}

/// Windows setting "Animation effects". Off means state changes are instant.
fn animations_on() -> bool {
    let mut on: i32 = 1;
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut on).cast(), 0) };
    on != 0
}

pub fn apply(ctx: &egui::Context, light: bool) {
    IS_LIGHT.store(light, Ordering::Relaxed);
    let p = pal();
    let (theme, mut v) = if light {
        (egui::Theme::Light, egui::Visuals::light())
    } else {
        (egui::Theme::Dark, egui::Visuals::dark())
    };
    ctx.set_theme(theme);
    v.override_text_color = Some(p.text);
    v.weak_text_color = Some(p.dim);
    v.panel_fill = p.bg;
    v.window_fill = p.pop;
    v.window_stroke = Stroke::new(1.0, p.line);
    v.extreme_bg_color = p.field;
    v.text_edit_bg_color = Some(p.field);
    v.faint_bg_color = p.panel;
    v.selection.bg_fill = p.selection;
    v.selection.stroke = Stroke::new(1.5, p.accent);
    v.slider_trailing_fill = true;
    v.widgets.noninteractive.bg_fill = p.panel;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
    for (w, fill, stroke) in [
        (&mut v.widgets.inactive, p.control, p.field_line),
        (&mut v.widgets.hovered, p.control_hot, p.dim),
        (&mut v.widgets.active, p.control_down, p.accent),
        (&mut v.widgets.open, p.control_hot, p.dim),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.fg_stroke = Stroke::new(1.0, p.text);
        w.bg_stroke = Stroke::new(1.0, stroke);
        w.corner_radius = CornerRadius::same(14);
        w.expansion = 0.0;
    }
    v.widgets.noninteractive.corner_radius = CornerRadius::same(14);
    v.window_corner_radius = CornerRadius::same(28);
    v.menu_corner_radius = CornerRadius::same(18);
    ctx.set_visuals_of(theme, v);
    let animation_time = if animations_on() { 0.16 } else { 0.0 };
    ctx.all_styles_mut(|style| {
        style.animation_time = animation_time;
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(14.0, 0.0);
        style.spacing.interact_size = Vec2::new(40.0, CONTROL_H);
        style.spacing.slider_rail_height = 8.0;
        style.spacing.window_margin = Margin::same(26);
        for (key, font) in [
            (egui::TextStyle::Body, text_font(14.0)),
            (egui::TextStyle::Button, text_font(14.0)),
            (egui::TextStyle::Heading, display_font(20.0)),
        ] {
            style.text_styles.insert(key, font);
        }
    });
}

/// Gives the caption bar of this window the color of the backdrop (Windows 11).
pub fn color_caption() {
    unsafe extern "system" fn one(window: HWND, _: LPARAM) -> i32 {
        let bgr = |c: Color32| u32::from_le_bytes([c.r(), c.g(), c.b(), 0]);
        for (what, value) in [
            (DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(!is_light())),
            (DWMWA_CAPTION_COLOR, bgr(pal().veil)),
            (DWMWA_TEXT_COLOR, bgr(pal().text)),
        ] {
            unsafe { DwmSetWindowAttribute(window, what as u32, (&raw const value).cast(), 4) };
        }
        1
    }
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(one), 0) };
}

/// The two painted pictures of a theme, made once and then only drawn.
#[derive(Clone)]
pub struct Art {
    light: bool,
    pub backdrop: TextureHandle,
    /// Red picture with beams of light, behind white text.
    pub hero: TextureHandle,
}

impl Art {
    pub fn is_current(&self) -> bool {
        self.light == is_light()
    }

    pub fn new(ctx: &egui::Context) -> Self {
        let p = pal();
        let load = |name: &str, image| ctx.load_texture(name, image, TextureOptions::LINEAR);
        let strength = if is_light() { 0.6 } else { 0.3 };
        let backdrop = picture(480, 300, |x, y| {
            let base = mix(floats(p.veil), floats(p.bg), smooth(y / 0.62));
            let fade = 1.0 - smooth(y / 0.8);
            mix(base, floats(p.glow), beams(x, y) * fade * strength)
        });
        let hero = picture(480, 120, |x, y| {
            let base = mix([72.0, 32.0, 39.0], [112.0, 46.0, 54.0], smooth(x * 1.1));
            let lit = beams(x * 1.25 - 0.35, y * 0.45 + 0.1) * smooth((x - 0.3) / 0.5);
            mix(base, [186.0, 112.0, 104.0], lit * 0.3)
        });
        Art {
            light: is_light(),
            backdrop: load("backdrop", backdrop),
            hero: load("hero", hero),
        }
    }
}

fn floats(c: Color32) -> [f32; 3] {
    [c.r(), c.g(), c.b()].map(f32::from)
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t.clamp(0.0, 1.0))
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Soft diagonal light, 0 to 1. `x` and `y` run from 0 to 1.
fn beams(x: f32, y: f32) -> f32 {
    const BEAMS: [(f32, f32, f32); 5] = [
        (0.16, 0.030, 0.55),
        (0.30, 0.075, 0.45),
        (0.62, 0.050, 0.80),
        (0.74, 0.022, 0.70),
        (0.97, 0.090, 0.60),
    ];
    let across = x + y * 0.42;
    BEAMS
        .iter()
        .map(|(at, width, power)| power * (-((across - at) / width).powi(2)).exp())
        .sum::<f32>()
        .min(1.0)
}

/// Fine noise hides the steps between neighbouring shades.
fn picture(w: usize, h: usize, color: impl Fn(f32, f32) -> [f32; 3]) -> ColorImage {
    let mut seed = 0x9e37_79b9_u32;
    let mut pixels = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = (seed % 1000) as f32 / 1000.0;
            let c = color(x as f32 / (w - 1) as f32, y as f32 / (h - 1) as f32);
            let [r, g, b] = c.map(|v| (v + noise).clamp(0.0, 255.0) as u8);
            pixels.push(Color32::from_rgb(r, g, b));
        }
    }
    ColorImage::new([w, h], pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_fonts_register() {
        let fonts = ui_fonts();
        for (family, first) in [
            (FontFamily::Proportional, FONT_TEXT),
            (FontFamily::Monospace, FONT_JB_MONO_MEDIUM),
            (semibold_family(), FONT_TEXT_BOLD),
            (display_family(), FONT_DISPLAY),
        ] {
            let names = &fonts.families[&family];
            assert_eq!(names[0], first);
            assert!(names.len() > 2, "{first} keeps the fallback fonts");
            assert!(names.iter().all(|n| fonts.font_data.contains_key(n)));
        }
        for name in [FONT_TEXT, FONT_TEXT_BOLD, FONT_DISPLAY] {
            let axes = fonts.font_data[name].variation_axes();
            assert!(axes.iter().any(|a| a.tag == *b"wght"), "{name}");
        }
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let light = |c: Color32| {
            let [r, g, b] = floats(c).map(|v| match v / 255.0 {
                v if v <= 0.04045 => v / 12.92,
                v => ((v + 0.055) / 1.055).powf(2.4),
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn text_is_readable_in_both_themes() {
        for p in [&DARK, &LIGHT] {
            let card = p.bg.blend(p.panel);
            for back in [p.bg, p.pop, card, card.blend(p.control)] {
                for text in [p.text, p.muted, p.dim, p.danger] {
                    let c = contrast(text, back);
                    assert!(c >= 4.5, "{text:?} on {back:?}: {c}");
                }
            }
            for (text, back) in [
                (WHITE, p.red),
                (WHITE, p.red_hot),
                (p.pick_text, p.pick),
                (p.text, p.veil),
                (p.muted, p.veil),
            ] {
                assert!(contrast(text, back) >= 4.5, "{text:?} on {back:?}");
            }
            assert!(contrast(p.field_line, p.bg) >= 3.0);
        }
    }
}
