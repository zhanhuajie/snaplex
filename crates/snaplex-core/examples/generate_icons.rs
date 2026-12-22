//! Generates anti-aliased transparent-background Snap-Prism brand icons for Snaplex
//! in `src-tauri/icons/`.
//!
//! Run with:
//!   cargo run -p snaplex-core --example generate_icons
//! Optional visual QA contact sheet:
//!   cargo run -p snaplex-core --example generate_icons -- --preview path/to/preview.png

use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder, Rgba, RgbaImage};
use std::env;
use std::fs;
use std::path::Path;

const CANVAS: f32 = 64.0;
const CENTER: f32 = 32.0;

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn mix_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [mix(a[0], b[0], t), mix(a[1], b[1], t), mix(a[2], b[2], t)]
}

fn rgb_u8(r: u8, g: u8, b: u8) -> [f32; 3] {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() <= 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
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

fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    (pax - bax * h).hypot(pay - bay * h)
}

/// Distance to the top-left quarter-circle arc centered at (cx, cy) with radius r.
/// Adjacent straight segments cover outside the quadrant, so return MAX elsewhere.
fn sd_quarter_arc_tl(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    if px <= cx && py <= cy {
        ((px - cx).hypot(py - cy) - r).abs()
    } else {
        f32::MAX
    }
}

/// Signed distance to the rounded-elbow top-left viewfinder L-bracket.
fn sd_rounded_bracket_tl(px: f32, py: f32, c: f32, rc: f32, end: f32, half_w: f32) -> f32 {
    let d_vert = sd_segment(px, py, c, end, c, c + rc);
    let d_horiz = sd_segment(px, py, c + rc, c, end, c);
    let d_arc = sd_quarter_arc_tl(px, py, c + rc, c + rc, rc);
    d_vert.min(d_horiz).min(d_arc) - half_w
}

/// Gradient-normalized signed distance to a concave 4-point superellipse prism star:
/// |dx|^p + |dy|^p = radius^p
fn sd_prism_star(dx: f32, dy: f32, radius: f32, p: f32) -> f32 {
    let ax = dx.abs();
    let ay = dy.abs();
    let v = ax.powf(p) + ay.powf(p);
    let r_p = radius.powf(p);
    let gx = p * ax.max(1e-4).powf(p - 1.0);
    let gy = p * ay.max(1e-4).powf(p - 1.0);
    let grad = gx.hypot(gy).max(0.4);
    (v - r_p) / grad
}

/// Sample the unified diagonal gradient across the brackets along (5, 5) -> (59, 59).
fn bracket_gradient(px: f32, py: f32) -> [f32; 3] {
    let sky_500 = rgb_u8(0x0E, 0xA5, 0xE9); // #0EA5E9
    let sky_600 = rgb_u8(0x02, 0x84, 0xC7); // #0284C7
    let blue_600 = rgb_u8(0x25, 0x63, 0xEB); // #2563EB

    let t = (((px - 5.0) + (py - 5.0)) / (2.0 * 54.0)).clamp(0.0, 1.0);
    if t <= 0.5 {
        mix_rgb(sky_500, sky_600, t * 2.0)
    } else {
        mix_rgb(sky_600, blue_600, (t - 0.5) * 2.0)
    }
}

/// Sample the Snap-Prism brand mark at canonical 64x64 coordinates (x, y).
/// Background is strictly transparent: rgba(0, 0, 0, 0).
fn sample_logo(x: f32, y: f32, aa_units: f32, crease_aa: f32, small_icon: bool) -> [f32; 4] {
    let mut col = [0.0f32; 4];

    // 1. Two 180°-symmetric interlocking rounded-elbow viewfinder brackets
    let (c, rc, end, half_w) = if small_icon {
        (9.2, 7.2, 34.8, 5.2)
    } else {
        (9.5, 7.5, 35.5, 4.5)
    };

    let d_tl = sd_rounded_bracket_tl(x, y, c, rc, end, half_w);
    let d_br = sd_rounded_bracket_tl(CANVAS - x, CANVAS - y, c, rc, end, half_w);
    let d_brackets = d_tl.min(d_br);

    let bracket_alpha = 1.0 - smoothstep(-aa_units, aa_units, d_brackets);
    if bracket_alpha > 0.0 {
        let rgb = bracket_gradient(x, y);
        col = blend_over(col, [rgb[0], rgb[1], rgb[2], bracket_alpha]);
    }

    // 2. Central faceted 4-point AI prism star
    let (star_r, star_p) = if small_icon {
        (12.6, 0.74)
    } else {
        (13.0, 0.68)
    };
    let dx = x - CENTER;
    let dy = y - CENTER;
    let d_star = sd_prism_star(dx, dy, star_r, star_p);
    let star_alpha = 1.0 - smoothstep(-aa_units, aa_units, d_star);
    if star_alpha > 0.0 {
        // Upper-left facet (dx + dy <= 0): bright luminous cyan-azure (#14B8F5 -> #0284C7)
        // Lower-right facet (dx + dy > 0): rich azure-cobalt (#1D6FE8 -> #2563EB)
        let grad_t = (((dx + dy) / (2.0 * star_r)) + 0.5).clamp(0.0, 1.0);
        let ul_col = mix_rgb(rgb_u8(0x14, 0xB8, 0xF5), rgb_u8(0x02, 0x84, 0xC7), grad_t);
        let lr_col = mix_rgb(rgb_u8(0x1D, 0x6F, 0xE8), rgb_u8(0x25, 0x63, 0xEB), grad_t);

        let facet_t = smoothstep(-crease_aa, crease_aa, dx + dy);
        let rgb = mix_rgb(ul_col, lr_col, facet_t);
        col = blend_over(col, [rgb[0], rgb[1], rgb[2], star_alpha]);
    }

    col
}

fn render_icon(size: u32) -> RgbaImage {
    let mut img = RgbaImage::new(size, size);
    let small_icon = size <= 32;
    let samples = 8u32; // 8x8 MSAA per pixel
    // Keep analytical AA tight so 8x8 MSAA provides razor-sharp coverage without double-blur
    let px_units = CANVAS / size as f32;
    let aa_units = 0.12 * px_units;
    let crease_aa = 0.35 * px_units;

    for y in 0..size {
        for x in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..samples {
                for sx in 0..samples {
                    let fx = (x as f32 + (sx as f32 + 0.5) / samples as f32) / size as f32;
                    let fy = (y as f32 + (sy as f32 + 0.5) / samples as f32) / size as f32;
                    let c = sample_logo(fx * CANVAS, fy * CANVAS, aa_units, crease_aa, small_icon);
                    // Premultiplied accumulation for clean alpha edges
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
    enc.write_image(
        img.as_raw(),
        img.width(),
        img.height(),
        ColorType::Rgba8.into(),
    )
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

fn composite_scaled(
    canvas: &mut RgbaImage,
    src: &RgbaImage,
    dst_x: u32,
    dst_y: u32,
    scale: u32,
) {
    let sw = src.width();
    let sh = src.height();
    for sy in 0..sh {
        for sx in 0..sw {
            let sp = src.get_pixel(sx, sy).0;
            let sa = sp[3] as f32 / 255.0;
            if sa <= 0.0 {
                continue;
            }
            let sr = sp[0] as f32 / 255.0;
            let sg = sp[1] as f32 / 255.0;
            let sb = sp[2] as f32 / 255.0;

            for ky in 0..scale {
                for kx in 0..scale {
                    let tx = dst_x + sx * scale + kx;
                    let ty = dst_y + sy * scale + ky;
                    if tx >= canvas.width() || ty >= canvas.height() {
                        continue;
                    }
                    let dp = canvas.get_pixel(tx, ty).0;
                    let dst = [
                        dp[0] as f32 / 255.0,
                        dp[1] as f32 / 255.0,
                        dp[2] as f32 / 255.0,
                        dp[3] as f32 / 255.0,
                    ];
                    let out = blend_over(dst, [sr, sg, sb, sa]);
                    canvas.put_pixel(
                        tx,
                        ty,
                        Rgba([
                            (out[0] * 255.0).round() as u8,
                            (out[1] * 255.0).round() as u8,
                            (out[2] * 255.0).round() as u8,
                            (out[3] * 255.0).round() as u8,
                        ]),
                    );
                }
            }
        }
    }
}

/// Generate a visual QA contact sheet showing rendered sizes + zoomed tray icons
/// across dark/light taskbars, app backgrounds, and a transparency checkerboard.
fn write_preview_sheet(path: &Path) {
    let icon_16 = render_icon(16);
    let icon_20 = render_icon(20);
    let icon_24 = render_icon(24);
    let icon_32 = render_icon(32);
    let icon_48 = render_icon(48);
    let icon_128 = render_icon(128);

    // Columns: [16, 20, 24, 32, 48, 128, 16@4x, 24@3x]
    let items: [(&RgbaImage, u32); 8] = [
        (&icon_16, 1),
        (&icon_20, 1),
        (&icon_24, 1),
        (&icon_32, 1),
        (&icon_48, 1),
        (&icon_128, 1),
        (&icon_16, 4), // 64x64 nearest-neighbor zoom of real 16x16 tray pixels
        (&icon_24, 3), // 72x72 nearest-neighbor zoom of real 24x24 tray pixels
    ];

    let pad_x = 28u32;
    let gap_x = 28u32;
    let strip_h = 160u32;
    let width = pad_x * 2
        + items
            .iter()
            .map(|(img, s)| img.width() * s)
            .sum::<u32>()
        + gap_x * (items.len() as u32 - 1);
    let strips: [(&str, Option<[u8; 3]>); 5] = [
        ("Win11 Dark Taskbar #1C1C1C", Some([0x1C, 0x1C, 0x1C])),
        ("Win11 Light Taskbar #F3F3F3", Some([0xF3, 0xF3, 0xF3])),
        ("App Dark #0A0A0A", Some([0x0A, 0x0A, 0x0A])),
        ("App Light #FFFFFF", Some([0xFF, 0xFF, 0xFF])),
        ("Checkerboard", None),
    ];
    let height = strip_h * strips.len() as u32;
    let mut sheet = RgbaImage::new(width, height);

    for (row, (_label, solid)) in strips.iter().enumerate() {
        let y0 = row as u32 * strip_h;
        for y in y0..(y0 + strip_h) {
            for x in 0..width {
                let rgb = match solid {
                    Some(c) => *c,
                    None => {
                        let checker = ((x / 8) + ((y - y0) / 8)).is_multiple_of(2);
                        if checker {
                            [0xCC, 0xCC, 0xCC]
                        } else {
                            [0x99, 0x99, 0x99]
                        }
                    }
                };
                sheet.put_pixel(x, y, Rgba([rgb[0], rgb[1], rgb[2], 255]));
            }
        }

        let mut cursor_x = pad_x;
        for (img, scale) in &items {
            let draw_w = img.width() * *scale;
            let draw_h = img.height() * *scale;
            let dst_y = y0 + (strip_h - draw_h) / 2;
            composite_scaled(&mut sheet, img, cursor_x, dst_y, *scale);
            cursor_x += draw_w + gap_x;
        }
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create preview parent dir");
    }
    fs::write(path, encode_png(&sheet)).expect("write preview sheet");
    println!("generated preview sheet {} ({}x{})", path.display(), width, height);
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut preview_path: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--preview" && i + 1 < args.len() {
            preview_path = Some(args[i + 1].clone());
            i += 2;
        } else {
            i += 1;
        }
    }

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

    let ico_sizes = [16, 20, 24, 32, 48, 64, 128, 256];
    write_multi_ico(&icons_dir.join("icon.ico"), &ico_sizes);
    println!("generated icon.ico (16/20/24/32/48/64/128/256)");

    #[cfg(target_os = "macos")]
    {
        let iconset_dir = std::env::temp_dir().join(format!(
            "snaplex_icon_{}.iconset",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&iconset_dir);
        fs::create_dir_all(&iconset_dir).expect("create iconset dir");

        for (filename, size) in [
            ("icon_16x16.png", 16),
            ("icon_16x16@2x.png", 32),
            ("icon_32x32.png", 32),
            ("icon_32x32@2x.png", 64),
            ("icon_128x128.png", 128),
            ("icon_128x128@2x.png", 256),
            ("icon_256x256.png", 256),
            ("icon_256x256@2x.png", 512),
            ("icon_512x512.png", 512),
            ("icon_512x512@2x.png", 1024),
        ] {
            let img = render_icon(size);
            fs::write(iconset_dir.join(filename), encode_png(&img)).expect("write iconset png");
        }

        let icns_path = icons_dir.join("icon.icns");
        let status = std::process::Command::new("/usr/bin/iconutil")
            .args(["-c", "icns"])
            .arg(&iconset_dir)
            .arg("-o")
            .arg(&icns_path)
            .status()
            .expect("run iconutil");
        let _ = fs::remove_dir_all(&iconset_dir);
        assert!(status.success(), "iconutil failed with status {status}");
        println!("generated icon.icns (16..1024)");
    }

    if let Some(p) = preview_path {
        write_preview_sheet(Path::new(&p));
    }
}
