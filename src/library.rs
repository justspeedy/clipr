//! Clip library: list, thumbnail, play, rename, delete (recycle bin), lossless trim.
use crate::config::{app_dir, Config};
use crate::recorder::NO_WINDOW;
use eframe::egui;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver};

struct Clip {
    path: PathBuf,
    name: String,
    start: String,
    end: String,
    thumb: Option<egui::TextureHandle>,
}

struct App {
    cfg: Config,
    clips: Vec<Clip>,
    thumbs: Receiver<(PathBuf, egui::ColorImage)>,
    status: String,
}

/// Rejects empty names and path tricks; appends .mp4.
pub fn clean_name(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches(".mp4");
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

fn ffmpeg(cfg: &Config, args: &[&std::ffi::OsStr]) -> bool {
    Command::new(&cfg.ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .creation_flags(NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success())
}

fn list(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("mp4")))
        .map(|e| (e.metadata().and_then(|m| m.modified()).ok(), e.path()))
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|x| x.1).collect()
}

fn spawn_thumbs(cfg: Config, paths: Vec<PathBuf>, ctx: egui::Context) -> Receiver<(PathBuf, egui::ColorImage)> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let dir = app_dir().join("thumbs");
        let _ = std::fs::create_dir_all(&dir);
        for p in paths {
            let jpg = dir.join(format!("{}.jpg", p.file_name().unwrap().to_string_lossy()));
            if !jpg.exists() {
                ffmpeg(&cfg, &["-ss".as_ref(), "1".as_ref(), "-i".as_ref(), p.as_os_str(), "-frames:v".as_ref(), "1".as_ref(), "-vf".as_ref(), "scale=192:-2".as_ref(), jpg.as_os_str()]);
            }
            if let Ok(img) = image::open(&jpg) {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let _ = tx.send((p, egui::ColorImage::from_rgba_unmultiplied(size, &rgba)));
                ctx.request_repaint();
            }
        }
    });
    rx
}

impl App {
    fn reload(&mut self, ctx: &egui::Context) {
        let paths = list(&self.cfg.clips_dir);
        self.clips = paths
            .iter()
            .map(|p| Clip {
                path: p.clone(),
                name: p.file_stem().unwrap().to_string_lossy().into(),
                start: "0".into(),
                end: String::new(),
                thumb: None,
            })
            .collect();
        self.thumbs = spawn_thumbs(self.cfg.clone(), paths, ctx.clone());
    }

    fn act(&mut self, i: usize, action: &str) -> Result<String, String> {
        let c = &self.clips[i];
        match action {
            "play" => Command::new("explorer").arg(&c.path).spawn().map(|_| String::new()).map_err(|e| e.to_string()),
            "rename" => {
                let n = clean_name(&c.name).ok_or("invalid name")?;
                let to = c.path.with_file_name(n);
                if to.exists() {
                    return Err("name already taken".into());
                }
                std::fs::rename(&c.path, &to).map_err(|e| e.to_string())?;
                Ok(format!("renamed to {}", to.display()))
            }
            "delete" => trash::delete(&c.path).map(|_| "moved to recycle bin".into()).map_err(|e| e.to_string()),
            "trim" => {
                let s = parse_time(&c.start).ok_or("bad start")?;
                let e = parse_time(&c.end).ok_or("bad end")?;
                if e <= s {
                    return Err("end must be after start".into());
                }
                let out = c.path.with_file_name(format!("{}_trim.mp4", c.path.file_stem().unwrap().to_string_lossy()));
                let (ss, to) = (s.to_string(), e.to_string());
                let ok = ffmpeg(&self.cfg, &["-ss".as_ref(), ss.as_ref(), "-to".as_ref(), to.as_ref(), "-i".as_ref(), c.path.as_os_str(), "-c".as_ref(), "copy".as_ref(), "-movflags".as_ref(), "+faststart".as_ref(), out.as_os_str()]);
                ok.then(|| format!("trimmed to {}", out.display())).ok_or("ffmpeg trim failed".into())
            }
            _ => unreachable!(),
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        while let Ok((p, img)) = self.thumbs.try_recv() {
            if let Some(c) = self.clips.iter_mut().find(|c| c.path == p) {
                c.thumb = Some(ctx.load_texture(p.to_string_lossy(), img, egui::TextureOptions::LINEAR));
            }
        }
        let mut todo = None;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading(format!("{} clips", self.clips.len()));
                if ui.button("Refresh").clicked() {
                    todo = Some((usize::MAX, "reload"));
                }
                if ui.button("Open folder").clicked() {
                    let _ = Command::new("explorer").arg(&self.cfg.clips_dir).spawn();
                }
                ui.label(&self.status);
            });
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (i, c) in self.clips.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        let size = egui::vec2(192.0, 108.0);
                        match &c.thumb {
                            Some(t) => ui.add(egui::Image::new(t).fit_to_exact_size(size)),
                            None => ui.add_sized(size, egui::Label::new("...")),
                        };
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.text_edit_singleline(&mut c.name);
                                for a in ["play", "rename", "delete"] {
                                    if ui.button(a).clicked() {
                                        todo = Some((i, a));
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label("trim from");
                                ui.add(egui::TextEdit::singleline(&mut c.start).desired_width(50.0));
                                ui.label("to");
                                ui.add(egui::TextEdit::singleline(&mut c.end).desired_width(50.0).hint_text("s or m:ss"));
                                if ui.button("trim (copy)").clicked() {
                                    todo = Some((i, "trim"));
                                }
                            });
                        });
                    });
                    ui.separator();
                }
            });
        });
        if let Some((i, a)) = todo {
            if a != "reload" {
                self.status = match self.act(i, a) {
                    Ok(s) => s,
                    Err(e) => format!("error: {e}"),
                };
            }
            if a != "play" {
                self.reload(&ctx);
            }
        }
    }
}

pub fn run(cfg: Config) -> anyhow::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([760.0, 560.0]).with_title("clipr library"),
        ..Default::default()
    };
    eframe::run_native(
        "clipr library",
        opts,
        Box::new(move |cc| {
            let (_tx, rx) = channel();
            let mut app = App { cfg, clips: vec![], thumbs: rx, status: String::new() };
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
}
