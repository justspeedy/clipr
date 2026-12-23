// Icon B rasterizer and multi-size ICO writer.

const VIEW: f32 = 256.0;

/// Unmultiplied RGBA pixels for Icon B at `size`×`size`.
pub fn rgba(size: u32) -> Vec<u8> {
    let size = size.max(1);
    let ss = if size <= 64 { 4 } else { 2 };
    let hi = size * ss;
    let mut acc = vec![0u32; (size * size * 4) as usize];
    for y in 0..hi {
        for x in 0..hi {
            let px = (x as f32 + 0.5) / hi as f32 * VIEW;
            let py = (y as f32 + 0.5) / hi as f32 * VIEW;
            let c = sample(px, py);
            let dx = (x / ss) as usize;
            let dy = (y / ss) as usize;
            let i = (dy * size as usize + dx) * 4;
            acc[i] += c[0] as u32;
            acc[i + 1] += c[1] as u32;
            acc[i + 2] += c[2] as u32;
            acc[i + 3] += c[3] as u32;
        }
    }
    let n = ss * ss;
    acc.into_iter().map(|v| (v / n) as u8).collect()
}

/// Windows ICO containing the given square sizes.
#[cfg_attr(not(test), allow(dead_code))]
pub fn ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<(u32, Vec<u8>)> = sizes
        .iter()
        .copied()
        .map(|s| (s, bmp32(&rgba(s), s)))
        .collect();
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, bmp) in &images {
        out.push(if *size >= 256 { 0 } else { *size as u8 });
        out.push(if *size >= 256 { 0 } else { *size as u8 });
        out.push(0);
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(bmp.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += bmp.len() as u32;
    }
    for (_, bmp) in images {
        out.extend_from_slice(&bmp);
    }
    out
}

fn sample(x: f32, y: f32) -> [u8; 4] {
    if !in_round_rect(x, y, 8.0, 8.0, 240.0, 240.0, 48.0) {
        return [0, 0, 0, 0];
    }
    let t = ((x + y) / (VIEW * 2.0)).clamp(0.0, 1.0);
    let mut rgb = [
        lerp(0x18, 0x0d, t),
        lerp(0x1a, 0x0e, t),
        lerp(0x20, 0x12, t),
    ];
    if on_round_rect_stroke(x, y, (12.0, 12.0, 232.0, 232.0, 44.0), 8.0) {
        rgb = blend(rgb, [255, 255, 255], 0.14);
    }
    if near_bracket_tl(x, y) || near_bracket_br(x, y) || near_bracket_bl(x, y) {
        rgb = [0xf4, 0xf4, 0xf5];
    }
    if dist_polyline(x, y, &[(118.0, 96.0), (78.0, 128.0), (118.0, 160.0)]) <= 11.0 {
        rgb = [0xf4, 0xf4, 0xf5];
    }
    if dist_polyline(x, y, &[(164.0, 96.0), (124.0, 128.0), (164.0, 160.0)]) <= 11.0 {
        rgb = [0xa1, 0xa1, 0xaa];
    }
    let dx = x - 192.0;
    let dy = y - 76.0;
    if dx * dx + dy * dy <= 28.0 * 28.0 {
        rgb = [0xef, 0x44, 0x44];
    }
    [rgb[0], rgb[1], rgb[2], 255]
}

fn near_bracket_tl(x: f32, y: f32) -> bool {
    dist_polyline(x, y, &[(44.0, 96.0), (44.0, 68.0)]) <= 10.0
        || dist_polyline(x, y, &[(56.0, 56.0), (92.0, 56.0)]) <= 10.0
        || in_quarter(x, y, 56.0, 68.0, 12.0, true, true)
}

fn near_bracket_br(x: f32, y: f32) -> bool {
    dist_polyline(x, y, &[(212.0, 160.0), (212.0, 188.0)]) <= 10.0
        || dist_polyline(x, y, &[(200.0, 200.0), (164.0, 200.0)]) <= 10.0
        || in_quarter(x, y, 200.0, 188.0, 12.0, false, false)
}

fn near_bracket_bl(x: f32, y: f32) -> bool {
    dist_polyline(x, y, &[(44.0, 160.0), (44.0, 188.0)]) <= 10.0
        || dist_polyline(x, y, &[(56.0, 200.0), (92.0, 200.0)]) <= 10.0
        || in_quarter(x, y, 56.0, 188.0, 12.0, true, false)
}

fn in_quarter(x: f32, y: f32, cx: f32, cy: f32, r: f32, left: bool, top: bool) -> bool {
    let dx = x - cx;
    let dy = y - cy;
    let d = (dx * dx + dy * dy).sqrt();
    let in_quad = if left { x <= cx } else { x >= cx } && if top { y <= cy } else { y >= cy };
    in_quad && (d - r).abs() <= 10.0
}

fn in_round_rect(x: f32, y: f32, rx: f32, ry: f32, w: f32, h: f32, r: f32) -> bool {
    round_rect_sdf(x, y, rx, ry, w, h, r) <= 0.0
}

fn on_round_rect_stroke(x: f32, y: f32, rect: (f32, f32, f32, f32, f32), sw: f32) -> bool {
    let (rx, ry, w, h, r) = rect;
    round_rect_sdf(x, y, rx, ry, w, h, r).abs() <= sw * 0.5
}

fn round_rect_sdf(x: f32, y: f32, rx: f32, ry: f32, w: f32, h: f32, r: f32) -> f32 {
    let cx = rx + w * 0.5;
    let cy = ry + h * 0.5;
    let dx = (x - cx).abs() - (w * 0.5 - r);
    let dy = (y - cy).abs() - (h * 0.5 - r);
    let ox = dx.max(0.0);
    let oy = dy.max(0.0);
    (ox * ox + oy * oy).sqrt() + dx.max(dy).min(0.0) - r
}

fn dist_polyline(x: f32, y: f32, pts: &[(f32, f32)]) -> f32 {
    pts.windows(2)
        .map(|w| dist_segment(x, y, w[0], w[1]))
        .fold(f32::MAX, f32::min)
}

fn dist_segment(x: f32, y: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let vx = b.0 - a.0;
    let vy = b.1 - a.1;
    let len2 = vx * vx + vy * vy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((x - a.0) * vx + (y - a.1) * vy) / len2).clamp(0.0, 1.0)
    };
    let px = a.0 + t * vx - x;
    let py = a.1 + t * vy - y;
    (px * px + py * py).sqrt()
}

fn lerp(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t).round() as u8
}

fn blend(dst: [u8; 3], src: [u8; 3], a: f32) -> [u8; 3] {
    [
        lerp(dst[0], src[0], a),
        lerp(dst[1], src[1], a),
        lerp(dst[2], src[2], a),
    ]
}

#[cfg_attr(not(test), allow(dead_code))]
fn bmp32(rgba: &[u8], size: u32) -> Vec<u8> {
    let xor = size * size * 4;
    let mask_row = size.div_ceil(32) * 4;
    let and = mask_row * size;
    let mut out = Vec::with_capacity(40 + (xor + and) as usize);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(size as i32).to_le_bytes());
    out.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(xor + and).to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    for y in (0..size).rev() {
        for x in 0..size {
            let i = ((y * size + x) * 4) as usize;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    out.resize(out.len() + and as usize, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_has_crimson_dot_and_clear_corners() {
        let px = rgba(32);
        assert_eq!(px.len(), 32 * 32 * 4);
        assert_eq!(px[3], 0);
        let i = ((8 * 32 + 24) * 4) as usize;
        assert!(px[i] > 180 && px[i + 1] < 120 && px[i + 3] == 255);
    }

    #[test]
    fn ico_contains_requested_sizes() {
        let bytes = ico(&[16, 32, 48, 64, 256]);
        assert_eq!(&bytes[0..4], &[0, 0, 1, 0]);
        assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), 5);
        assert_eq!(bytes[6], 16);
        assert_eq!(bytes[6 + 16 * 4], 0); // 256 stored as 0
    }
}
