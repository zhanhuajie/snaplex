//! Generates anti-aliased vector SDF brand icons for Snaplex in `src-tauri/icons/`.
//! Run with: `cargo run -p snaplex-core --example generate_icons`

use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder, Rgba, RgbaImage};
use std::fs;
use std::path::Path;

fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let outside = (qx.max(0.0).hypot(qy.max(0.0))) - r;
    let inside = qx.max(qy).min(0.0);
    outside + inside
}

fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    (pax - bax * h).hypot(pay - bay * h)
}

/// Smooth 4-point astroid / prism star SDF in normalized [-1, 1] coords
fn sd_sparkle(px: f32, py: f32, radius: f32) -> f32 {
    let ax = px.abs();
    let ay = py.abs();
    // Superellipse |x|^p + |y|^p = r^p with p = 0.56 gives crisp concave 4-point star
    let p = 0.56f32;
    let v = ax.powf(p) + ay.powf(p);
    let r_p = radius.powf(p);
    // Approximate Euclidean distance via gradient scaling
    let grad = (p * (ax.max(1e-4).powf(p - 1.0)).hypot(ay.max(1e-4).powf(p - 1.0))).max(0.4);
    (v - r_p) / grad
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn blend_over(dst: [f32; 4], src: [f32; 4]) -> [f32; 4] {
    let sa = src[3].clamp(0.0, 1.0);
    let da = dst[3].clamp(0.0, 1.0);
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-6 {
        return [0.0; 4];
    }
    [
        (src[0] * sa + dst[0] * da * (1.0 - sa)) / out_a,
        (src[1] * sa + dst[1] * da * (1.0 - sa)) / out_a,
        (src[2] * sa + dst[2] * da * (1.0 - sa)) / out_a,
        out_a,
    ]
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Sample Snaplex brand emblem at normalized coordinates (u, v) in [-1, 1]
fn sample_logo(u: f32, v: f32, aa: f32, small_icon: bool) -> [f32; 4] {
    let mut col = [0.0f32; 4];

    // 1. Rounded squircle base container
    let box_d = sd_rounded_box(u, v, 0.90, 0.90, 0.25);
    let box_alpha = 1.0 - smoothstep(-aa, aa, box_d);
    if box_alpha > 0.0 {
        // Deep modern slate-indigo gradient (#0C1324 -> #172554 -> #0F172A)
        let diag = ((u + v) * 0.5 + 0.5).clamp(0.0, 1.0);
        let radial = (1.0 - ((u + 0.25).hypot(v + 0.30) * 0.72)).clamp(0.0, 1.0);
        let r = mix(12.0 / 255.0, 24.0 / 255.0, diag) + radial * 0.05;
        let g = mix(20.0 / 255.0, 44.0 / 255.0, diag) + radial * 0.14;
        let b = mix(38.0 / 255.0, 88.0 / 255.0, diag) + radial * 0.22;
        col = blend_over(col, [r.min(1.0), g.min(1.0), b.min(1.0), box_alpha]);

        // Subtle luminous inner rim
        let rim_d = (box_d + 0.032).abs() - 0.016;
        let rim_alpha = (1.0 - smoothstep(-aa, aa, rim_d)) * box_alpha * 0.32;
        col = blend_over(col, [56.0 / 255.0, 189.0 / 255.0, 248.0 / 255.0, rim_alpha]);
    }

    // 2. Four crisp viewfinder crop brackets (sky-cyan gradient)
    let c = 0.56f32;
    let arm = if small_icon { 0.28 } else { 0.25 };
    let stroke = if small_icon { 0.088 } else { 0.068 };

    let mut bracket_d = f32::MAX;
    for &(sx, sy) in &[(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        let cx = sx * c;
        let cy = sy * c;
        let d_h = sd_segment(u, v, cx, cy, cx - sx * arm, cy);
        let d_v = sd_segment(u, v, cx, cy, cx, cy - sy * arm);
        bracket_d = bracket_d.min(d_h.min(d_v) - stroke);
    }
    let bracket_alpha = 1.0 - smoothstep(-aa, aa, bracket_d);
    if bracket_alpha > 0.0 {
        let t = ((u - v) * 0.5 + 0.5).clamp(0.0, 1.0);
        let br = mix(14.0 / 255.0, 125.0 / 255.0, t);
        let bg = mix(165.0 / 255.0, 211.0 / 255.0, t);
        let bb = mix(233.0 / 255.0, 252.0 / 255.0, t);
        col = blend_over(col, [br, bg, bb, bracket_alpha]);
    }

    // 3. Soft sky glow behind center prism star
    let glow_dist = u.hypot(v);
    let glow = (1.0 - smoothstep(0.0, 0.52, glow_dist)) * 0.38 * box_alpha;
    if glow > 0.0 {
        col = blend_over(col, [56.0 / 255.0, 189.0 / 255.0, 248.0 / 255.0, glow]);
    }

    // 4. Center 4-point AI prism star (pure crisp white -> ice sky tint)
    let star_r = if small_icon { 0.42 } else { 0.39 };
    let star_d = sd_sparkle(u, v, star_r);
    let star_alpha = 1.0 - smoothstep(-aa * 1.2, aa * 1.2, star_d);
    if star_alpha > 0.0 {
        let t = (glow_dist / star_r).clamp(0.0, 1.0);
        let sr = mix(1.0, 200.0 / 255.0, t * 0.65);
        let sg = mix(1.0, 236.0 / 255.0, t * 0.65);
        let sb = 1.0;
        col = blend_over(col, [sr, sg, sb, star_alpha]);
    }

    col
}

fn render_icon(size: u32) -> RgbaImage {
    let mut img = RgbaImage::new(size, size);
    let small_icon = size <= 32;
    let samples = 4u32; // 4x4 MSAA per pixel
    let aa = 1.5 / (size as f32);

    for y in 0..size {
        for x in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..samples {
                for sx in 0..samples {
                    let fx = (x as f32 + (sx as f32 + 0.5) / samples as f32) / size as f32;
                    let fy = (y as f32 + (sy as f32 + 0.5) / samples as f32) / size as f32;
                    let u = fx * 2.0 - 1.0;
                    let v = fy * 2.0 - 1.0;
                    let c = sample_logo(u, v, aa, small_icon);
                    // Premultiplied accumulation for accurate subpixel filtering
                    acc[0] += c[0] * c[3];
                    acc[1] += c[1] * c[3];
                    acc[2] += c[2] * c[3];
                    acc[3] += c[3];
                }
            }
            let inv = 1.0 / ((samples * samples) as f32);
            let a = (acc[3] * inv).clamp(0.0, 1.0);
            let (r, g, b) = if a > 1e-5 {
                (
                    (acc[0] * inv / a).clamp(0.0, 1.0),
                    (acc[1] * inv / a).clamp(0.0, 1.0),
                    (acc[2] * inv / a).clamp(0.0, 1.0),
                )
            } else {
                (0.0, 0.0, 0.0)
            };
            img.put_pixel(
                x,
                y,
                Rgba([
                    (r * 255.0).round() as u8,
                    (g * 255.0).round() as u8,
                    (b * 255.0).round() as u8,
                    (a * 255.0).round() as u8,
                ]),
            );
        }
    }
    img
}

fn encode_png(img: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    let enc = PngEncoder::new(&mut out);
    enc.write_image(img.as_raw(), img.width(), img.height(), ColorType::Rgba8.into())
        .expect("encode png");
    out
}

/// Write a modern multi-resolution Windows ICO container embedding crisp PNG frames.
fn write_multi_ico(path: &Path, sizes: &[u32]) {
    let frames: Vec<(u32, Vec<u8>)> = sizes
        .iter()
        .map(|&s| (s, encode_png(&render_icon(s))))
        .collect();

    let count = frames.len() as u16;
    let mut ico = Vec::new();
    // ICONDIR header (6 bytes)
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (ICO)
    ico.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6u32 + (frames.len() as u32) * 16u32;
    for (size, png) in &frames {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        ico.push(dim); // width
        ico.push(dim); // height
        ico.push(0); // color palette
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // color planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in &frames {
        ico.extend_from_slice(png);
    }
    fs::write(path, ico).expect("write icon.ico");
}

fn main() {
    let icons_dir = Path::new("src-tauri/icons");
    fs::create_dir_all(icons_dir).expect("create icons dir");

    for (name, size) in [
        ("32x32.png", 32),
        ("128x128.png", 128),
        ("128x128@2x.png", 256),
    ] {
        let img = render_icon(size);
        let bytes = encode_png(&img);
        fs::write(icons_dir.join(name), bytes).expect("write png");
        println!("generated {} ({}x{})", name, size, size);
    }

    write_multi_ico(&icons_dir.join("icon.ico"), &[16, 24, 32, 48, 64, 256]);
    println!("generated icon.ico (16/24/32/48/64/256)");
}
