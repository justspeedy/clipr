//! Draws the window into JPEG files without opening it, to check the look:
//! `CLIPR_SHOTS=<folder> cargo test shots -- --ignored`
//! Pictures in `<folder>\thumbs` are used as thumbnails.
use super::tests::{monitor, test_ctx};
use super::*;
use eframe::egui::{TextureId, epaint};
use std::collections::HashMap;

#[derive(Default)]
struct Canvas {
    textures: HashMap<TextureId, egui::ColorImage>,
}

impl Canvas {
    fn update(&mut self, delta: &egui::TexturesDelta) {
        for (id, change) in delta
            .set
            .iter()
            .flat_map(|(id, c)| c.iter().map(move |c| (id, c)))
        {
            let egui::ImageData::Color(new) = &change.image;
            let Some([x0, y0]) = change.pos else {
                self.textures.insert(*id, egui::ColorImage::clone(new));
                continue;
            };
            let old = self.textures.get_mut(id).unwrap();
            let (width, w) = (old.width(), new.width());
            for (y, row) in new.pixels().chunks(w).enumerate() {
                let at = (y0 + y) * width + x0;
                old.pixels_mut()[at..at + w].copy_from_slice(row);
            }
        }
    }

    fn paint(&self, w: usize, h: usize, shapes: &[epaint::ClippedPrimitive]) -> image::RgbImage {
        let mut out = vec![[0.0f32; 3]; w * h];
        for shape in shapes {
            let epaint::Primitive::Mesh(mesh) = &shape.primitive else {
                continue;
            };
            let tex = &self.textures[&mesh.texture_id];
            for t in mesh.indices.as_chunks::<3>().0 {
                let corners = [0, 1, 2].map(|i| mesh.vertices[t[i] as usize]);
                triangle(&mut out, w, h, shape.clip_rect, corners, tex);
            }
        }
        image::RgbImage::from_fn(w as u32, h as u32, |x, y| {
            let c = out[y as usize * w + x as usize];
            image::Rgb(c.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8))
        })
    }
}

fn floats(c: Color32) -> [f32; 4] {
    c.to_array().map(|v| f32::from(v) / 255.0)
}

fn sample(tex: &egui::ColorImage, u: f32, v: f32) -> [f32; 4] {
    let [w, h] = tex.resolution();
    let axis = |t: f32, n: usize| {
        let p = (t * n as f32 - 0.5).clamp(0.0, (n - 1) as f32);
        (p as usize, (p as usize + 1).min(n - 1), p.fract())
    };
    let ((x0, x1, fx), (y0, y1, fy)) = (axis(u, w), axis(v, h));
    let at = |x, y| floats(tex.pixels()[y * w + x]);
    let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
    std::array::from_fn(|i| {
        egui::lerp(
            egui::lerp(a[i]..=b[i], fx)..=egui::lerp(c[i]..=d[i], fx),
            fy,
        )
    })
}

fn triangle(
    out: &mut [[f32; 3]],
    w: usize,
    h: usize,
    clip: egui::Rect,
    mut c: [epaint::Vertex; 3],
    tex: &egui::ColorImage,
) {
    // Twice the area on the right of the line from a to b.
    let side = |a: egui::Pos2, b: egui::Pos2, x: f64, y: f64| {
        let (ax, ay) = (f64::from(a.x), f64::from(a.y));
        (f64::from(b.x) - ax) * (y - ay) - (f64::from(b.y) - ay) * (x - ax)
    };
    let mut area = side(c[0].pos, c[1].pos, c[2].pos.x.into(), c[2].pos.y.into());
    if area < 0.0 {
        c.swap(1, 2);
        area = -area;
    }
    if area < 1e-9 {
        return;
    }
    let mut bounds = egui::Rect::NOTHING;
    c.iter().for_each(|v| bounds.extend_with(v.pos));
    let clip = clip.intersect(egui::Rect::from_min_max(
        egui::Pos2::ZERO,
        egui::pos2(w as f32, h as f32),
    ));
    let (x0, x1) = (clip.left().round() as usize, clip.right().round() as usize);
    let (y0, y1) = (clip.top().round() as usize, clip.bottom().round() as usize);
    let columns =
        x0.max(bounds.left().max(0.0) as usize)..x1.min(bounds.right().max(0.0) as usize + 1);
    let rows =
        y0.max(bounds.top().max(0.0) as usize)..y1.min(bounds.bottom().max(0.0) as usize + 1);
    let edges = [(1, 2), (2, 0), (0, 1)].map(|(a, b)| (c[a].pos, c[b].pos));
    let colors = c.map(|v| floats(v.color));
    for y in rows {
        for x in columns.clone() {
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            let s = edges.map(|(a, b)| side(a, b, px, py));
            // A pixel on a shared edge belongs to one side only, so nothing blends twice.
            let inside = (0..3).all(|i| {
                let (a, b) = edges[i];
                s[i] > 0.0 || (s[i] == 0.0 && (b.y < a.y || (b.y == a.y && b.x > a.x)))
            });
            if !inside {
                continue;
            }
            let k = s.map(|v| (v / area) as f32);
            let u = k[0] * c[0].uv.x + k[1] * c[1].uv.x + k[2] * c[2].uv.x;
            let v = k[0] * c[0].uv.y + k[1] * c[1].uv.y + k[2] * c[2].uv.y;
            let texel = sample(tex, u, v);
            let src: [f32; 4] = std::array::from_fn(|i| {
                texel[i] * (k[0] * colors[0][i] + k[1] * colors[1][i] + k[2] * colors[2][i])
            });
            let dst = &mut out[y * w + x];
            for i in 0..3 {
                dst[i] = src[i] + dst[i] * (1.0 - src[3]);
            }
        }
    }
}

fn demo_app(ctx: &egui::Context, thumbs: &Path) -> App {
    let mut app = App::new(Config {
        clips_dir: PathBuf::from("D:\\Clips"),
        ..Config::default()
    });
    let names = [
        ("Bridge hold, last two", 58, 214),
        ("Long shot over the ridge", 60, 187),
        ("Bridge hold, last two_trim", 14, 52),
        ("Snow map comeback", 60, 203),
        ("Three in the tunnel", 42, 149),
        ("Lucky bounce", 30, 96),
        ("Tower defense with 3 seconds left on the clock", 60, 221),
        ("Final round", 60, 198),
    ];
    let now = SystemTime::now();
    for (i, (name, secs, mb)) in names.into_iter().enumerate() {
        let thumb = image::open(thumbs.join(format!("{i}.jpg"))).ok().map(|p| {
            let p = p.to_rgba8();
            let size = [p.width() as usize, p.height() as usize];
            let p = egui::ColorImage::from_rgba_unmultiplied(size, &p);
            ctx.load_texture(name, p, egui::TextureOptions::LINEAR)
        });
        app.clips.push(Clip {
            path: PathBuf::from(format!("D:\\Clips\\{name}.mp4")),
            name: name.into(),
            size: mb * 1_000_000,
            modified: now - Duration::from_secs(3600 * (1 + 9 * i as u64)),
            duration: Some(f64::from(secs)),
            fps: Some(60),
            thumb,
        });
    }
    app.select_path(app.clips[0].path.clone());
    (app.trim_start, app.trim_end) = ("0:12".into(), "0:41".into());
    app.recording = true;
    app.monitors = vec![
        monitor(0, 0, 0, 2560, 1440),
        monitor(1, 2560, 200, 1920, 1080),
    ];
    app.sound_apps = ["Game", "Music", "Voice chat"]
        .map(|name| SoundApp {
            exe: format!("{name}.exe"),
            name: name.into(),
        })
        .into();
    app
}

#[test]
#[ignore = "writes pictures, only for looking at"]
fn shots() {
    let out = PathBuf::from(std::env::var("CLIPR_SHOTS").expect("set CLIPR_SHOTS"));
    type Setup = fn(&mut App);
    let views: [(&str, [f32; 2], Setup); 8] = [
        ("clips", [1360.0, 860.0], |_| ()),
        ("clips-small", [1040.0, 680.0], |a| {
            a.settings.hotkey = "Ctrl+Shift+S".into();
            a.cfg = a.settings.clone();
        }),
        ("stopped", [1360.0, 860.0], |a| {
            a.recording = false;
            a.toast("Clips refreshed");
        }),
        ("empty", [1040.0, 680.0], |a| a.clips.clear()),
        ("delete", [1360.0, 860.0], |a| a.confirm_delete = true),
        ("settings", [1360.0, 860.0], |a| a.tab = Tab::Settings),
        ("settings-small", [1040.0, 680.0], |a| {
            a.tab = Tab::Settings;
            a.recording = false;
            a.settings.volume = 80;
        }),
        ("settings-all", [1360.0, 1900.0], |a| {
            a.tab = Tab::Settings;
            a.settings.set_app("Music.exe", false);
        }),
    ];
    for light in [false, true] {
        let draw = |(name, size, setup): &(&str, [f32; 2], Setup)| {
            let ctx = test_ctx();
            theme::apply(&ctx, light);
            let mut app = demo_app(&ctx, &out.join("thumbs"));
            setup(&mut app);
            let mut canvas = Canvas::default();
            let mut shapes = vec![];
            for i in 0..4 {
                let mut events = vec![];
                if *name == "clips" {
                    // Over the second card, to see the hover state.
                    events.push(egui::Event::PointerMoved(egui::pos2(480.0, 380.0)));
                }
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::from(*size),
                    )),
                    time: Some(f64::from(i)),
                    events,
                    ..Default::default()
                };
                let mut frame = ctx.run_ui(input, |ui| app.draw(ui, &mut None));
                canvas.update(&frame.textures_delta);
                frame.textures_delta.clear();
                shapes = ctx.tessellate(frame.shapes, frame.pixels_per_point);
            }
            let picture = canvas.paint(size[0] as usize, size[1] as usize, &shapes);
            let mode = if light { "light" } else { "dark" };
            let file = std::fs::File::create(out.join(format!("{name}-{mode}.jpg"))).unwrap();
            image::codecs::jpeg::JpegEncoder::new_with_quality(file, 92)
                .encode_image(&picture)
                .unwrap();
        };
        // The theme is shared by all threads, so dark and light take turns.
        std::thread::scope(|s| {
            for pair in views.chunks(2) {
                s.spawn(|| pair.iter().for_each(draw));
            }
        });
    }
}
