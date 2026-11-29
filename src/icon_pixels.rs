//! Full-bleed official application icon pixels for the native system tray.
//!
//! Trims transparent margins from the high-resolution application artwork so
//! the icon fills the entire tray slot cleanly with no extra status overlays.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const PNG_256: &[u8] = include_bytes!("../assets/application/token-ashtray-256.png");
const VISIBLE_ALPHA_THRESHOLD: u8 = 32;

struct SourceIcon {
    rgba: Vec<u8>,
    size: u32,
    crop_x: f32,
    crop_y: f32,
    crop_side: f32,
}

fn source_icon() -> &'static SourceIcon {
    static SOURCE: OnceLock<SourceIcon> = OnceLock::new();
    SOURCE.get_or_init(|| {
        let icon = eframe::icon_data::from_png_bytes(PNG_256)
            .expect("embedded application icon PNG is valid");
        let size = icon.width;
        debug_assert_eq!(icon.width, icon.height);

        let mut min_x = size;
        let mut min_y = size;
        let mut max_x = 0u32;
        let mut max_y = 0u32;
        for y in 0..size {
            for x in 0..size {
                let alpha = icon.rgba[((y * size + x) * 4 + 3) as usize];
                if alpha >= VISIBLE_ALPHA_THRESHOLD {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x + 1);
                    max_y = max_y.max(y + 1);
                }
            }
        }

        let (crop_x, crop_y, crop_side) = if min_x < max_x && min_y < max_y {
            let bw = (max_x - min_x) as f32;
            let bh = (max_y - min_y) as f32;
            let side = bw.max(bh);
            let cx = (min_x + max_x) as f32 * 0.5;
            let cy = (min_y + max_y) as f32 * 0.5;
            let max_origin = (size as f32 - side).max(0.0);
            (
                (cx - side * 0.5).clamp(0.0, max_origin),
                (cy - side * 0.5).clamp(0.0, max_origin),
                side,
            )
        } else {
            (0.0, 0.0, size as f32)
        };

        SourceIcon {
            rgba: icon.rgba,
            size,
            crop_x,
            crop_y,
            crop_side,
        }
    })
}

/// Premultiplied area-box downsampling from the tightly cropped 256px artwork.
fn render_full_bleed(dst_size: u32) -> Vec<u8> {
    if dst_size == 0 {
        return Vec::new();
    }
    let src = source_icon();
    let mut out = vec![0u8; (dst_size * dst_size * 4) as usize];
    let step = src.crop_side / dst_size as f32;
    let max_coord = (src.size - 1) as i32;

    for y in 0..dst_size {
        let sy0 = src.crop_y + y as f32 * step;
        let sy1 = sy0 + step;
        let iy0 = (sy0.floor() as i32).clamp(0, max_coord);
        let iy1 = ((sy1.ceil() as i32) - 1).clamp(iy0, max_coord);

        for x in 0..dst_size {
            let sx0 = src.crop_x + x as f32 * step;
            let sx1 = sx0 + step;
            let ix0 = (sx0.floor() as i32).clamp(0, max_coord);
            let ix1 = ((sx1.ceil() as i32) - 1).clamp(ix0, max_coord);

            let mut sum_r = 0.0f32;
            let mut sum_g = 0.0f32;
            let mut sum_b = 0.0f32;
            let mut sum_a = 0.0f32;
            let mut total_w = 0.0f32;

            for py in iy0..=iy1 {
                let oy = (sy1.min((py + 1) as f32) - sy0.max(py as f32)).max(0.0);
                if oy == 0.0 {
                    continue;
                }
                for px in ix0..=ix1 {
                    let ox = (sx1.min((px + 1) as f32) - sx0.max(px as f32)).max(0.0);
                    let w = ox * oy;
                    if w == 0.0 {
                        continue;
                    }
                    let idx = ((py as u32 * src.size + px as u32) * 4) as usize;
                    let a = src.rgba[idx + 3] as f32;
                    sum_r += src.rgba[idx] as f32 * a * w;
                    sum_g += src.rgba[idx + 1] as f32 * a * w;
                    sum_b += src.rgba[idx + 2] as f32 * a * w;
                    sum_a += a * w;
                    total_w += w;
                }
            }

            let dst_idx = ((y * dst_size + x) * 4) as usize;
            if sum_a > 0.0 && total_w > 0.0 {
                out[dst_idx] = (sum_r / sum_a).round().clamp(0.0, 255.0) as u8;
                out[dst_idx + 1] = (sum_g / sum_a).round().clamp(0.0, 255.0) as u8;
                out[dst_idx + 2] = (sum_b / sum_a).round().clamp(0.0, 255.0) as u8;
                out[dst_idx + 3] = (sum_a / total_w).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Official full-bleed application icon RGBA pixels for the tray with no extra
/// status indicator overlay.
pub fn ashtray_rgba(size: u32, _remaining: Option<f32>) -> Vec<u8> {
    static CACHE: OnceLock<Mutex<HashMap<u32, Vec<u8>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(size)
        .or_insert_with(|| render_full_bleed(size))
        .clone()
}

#[cfg(test)]
mod tests {
    use super::ashtray_rgba;

    #[test]
    fn tray_icon_is_pure_official_icon_without_extra_indicators() {
        for size in [16, 20, 24, 32, 48, 64, 256] {
            let base = ashtray_rgba(size, None);
            assert_eq!(base.len(), (size * size * 4) as usize);
            for state in [
                Some(100.0),
                Some(50.0),
                Some(10.0),
                Some(0.4),
                Some(0.0),
                Some(-1.0),
                Some(101.0),
                Some(f32::NAN),
                Some(f32::INFINITY),
            ] {
                assert_eq!(
                    ashtray_rgba(size, state),
                    base,
                    "{size}px: tray icon must stay the pure official icon for {state:?}"
                );
            }
        }
    }

    #[test]
    fn tray_icon_fills_vertical_canvas_tightly_at_every_tray_size() {
        for size in [16, 24, 32, 48] {
            let rgba = ashtray_rgba(size, None);
            let mut min_y = size;
            let mut max_y = 0u32;
            for y in 0..size {
                for x in 0..size {
                    if rgba[((y * size + x) * 4 + 3) as usize] >= 128 {
                        min_y = min_y.min(y);
                        max_y = max_y.max(y);
                    }
                }
            }
            assert!(
                min_y <= 1 && max_y >= size - 2,
                "{size}px: icon should fill tray height tightly (got rows {min_y}..={max_y})"
            );
        }
    }
}
