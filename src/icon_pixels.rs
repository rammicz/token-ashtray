//! Tray icon pixels built from the official pre-exported application icons
//! with a compact quota-status badge in the bottom-right corner.
use std::sync::OnceLock;

const PNG_16: &[u8] = include_bytes!("../assets/application/token-ashtray-16.png");
const PNG_24: &[u8] = include_bytes!("../assets/application/token-ashtray-24.png");
const PNG_32: &[u8] = include_bytes!("../assets/application/token-ashtray-32.png");
const PNG_48: &[u8] = include_bytes!("../assets/application/token-ashtray-48.png");
const PNG_64: &[u8] = include_bytes!("../assets/application/token-ashtray-64.png");
const PNG_256: &[u8] = include_bytes!("../assets/application/token-ashtray-256.png");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuotaBadge {
    Healthy,
    Warning,
    Critical,
    Exhausted,
}

impl QuotaBadge {
    fn from_remaining(remaining: Option<f32>) -> Option<Self> {
        let value = remaining
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 100.0))?;
        if value > 50.0 {
            Some(Self::Healthy)
        } else if value > 20.0 {
            Some(Self::Warning)
        } else if value > 0.0 {
            Some(Self::Critical)
        } else {
            Some(Self::Exhausted)
        }
    }

    fn fill_color(self) -> [u8; 3] {
        match self {
            Self::Healthy => [56, 183, 115],
            Self::Warning => [241, 168, 46],
            Self::Critical | Self::Exhausted => [230, 88, 59],
        }
    }
}

fn decode_png(bytes: &'static [u8]) -> Vec<u8> {
    eframe::icon_data::from_png_bytes(bytes)
        .expect("embedded application icon PNG is valid")
        .rgba
}

fn resize_rgba(src: &[u8], src_size: u32, dst_size: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dst_size * dst_size * 4) as usize];
    if dst_size == 0 {
        return out;
    }
    let scale = src_size as f32 / dst_size as f32;
    for y in 0..dst_size {
        let sy = ((y as f32 + 0.5) * scale - 0.5).clamp(0.0, (src_size - 1) as f32);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(src_size - 1);
        let fy = sy - y0 as f32;
        for x in 0..dst_size {
            let sx = ((x as f32 + 0.5) * scale - 0.5).clamp(0.0, (src_size - 1) as f32);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(src_size - 1);
            let fx = sx - x0 as f32;

            let weights = [
                (x0, y0, (1.0 - fx) * (1.0 - fy)),
                (x1, y0, fx * (1.0 - fy)),
                (x0, y1, (1.0 - fx) * fy),
                (x1, y1, fx * fy),
            ];
            let mut sum = [0.0f32; 4];
            for (px, py, w) in weights {
                let idx = ((py * src_size + px) * 4) as usize;
                let a = src[idx + 3] as f32;
                for c in 0..3 {
                    sum[c] += src[idx + c] as f32 * a * w;
                }
                sum[3] += a * w;
            }
            let dst_idx = ((y * dst_size + x) * 4) as usize;
            if sum[3] > 0.0 {
                for c in 0..3 {
                    out[dst_idx + c] = (sum[c] / sum[3]).round().clamp(0.0, 255.0) as u8;
                }
            }
            out[dst_idx + 3] = sum[3].round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

fn base_icon_rgba(size: u32) -> Vec<u8> {
    static ICON_16: OnceLock<Vec<u8>> = OnceLock::new();
    static ICON_24: OnceLock<Vec<u8>> = OnceLock::new();
    static ICON_32: OnceLock<Vec<u8>> = OnceLock::new();
    static ICON_48: OnceLock<Vec<u8>> = OnceLock::new();
    static ICON_64: OnceLock<Vec<u8>> = OnceLock::new();
    static ICON_256: OnceLock<Vec<u8>> = OnceLock::new();

    match size {
        16 => ICON_16.get_or_init(|| decode_png(PNG_16)).clone(),
        24 => ICON_24.get_or_init(|| decode_png(PNG_24)).clone(),
        32 => ICON_32.get_or_init(|| decode_png(PNG_32)).clone(),
        48 => ICON_48.get_or_init(|| decode_png(PNG_48)).clone(),
        64 => ICON_64.get_or_init(|| decode_png(PNG_64)).clone(),
        256 => ICON_256.get_or_init(|| decode_png(PNG_256)).clone(),
        other => {
            let base = ICON_256.get_or_init(|| decode_png(PNG_256));
            resize_rgba(base, 256, other)
        }
    }
}

fn blend_over(dst: &mut [u8], src: [u8; 4]) {
    let sa = src[3] as u32;
    if sa == 0 {
        return;
    }
    if sa == 255 {
        dst.copy_from_slice(&src);
        return;
    }
    let da = dst[3] as u32;
    let inv_sa = 255 - sa;
    let out_a = sa + (da * inv_sa + 127) / 255;
    if out_a == 0 {
        dst.copy_from_slice(&[0, 0, 0, 0]);
        return;
    }
    for c in 0..3 {
        let num = src[c] as u32 * sa + (dst[c] as u32 * da * inv_sa + 127) / 255;
        dst[c] = ((num + out_a / 2) / out_a).min(255) as u8;
    }
    dst[3] = out_a.min(255) as u8;
}

fn draw_badge(pixels: &mut [u8], size: u32, badge: QuotaBadge) {
    const OUTLINE: [u8; 3] = [20, 26, 34];
    const SAMPLES: u32 = 4;

    let scale = size as f32 / 16.0;
    let cx = 12.6 * scale;
    let cy = 12.6 * scale;
    let r_outer = 3.3 * scale;
    let r_fill = 2.35 * scale;
    let r_hollow = 1.05 * scale;
    let fill = badge.fill_color();

    let min_x = (cx - r_outer - 1.0).floor().max(0.0) as u32;
    let max_x = (cx + r_outer + 1.0).ceil().min((size - 1) as f32) as u32;
    let min_y = (cy - r_outer - 1.0).floor().max(0.0) as u32;
    let max_y = (cy + r_outer + 1.0).ceil().min((size - 1) as f32) as u32;

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let mut sum = [0u32; 4];
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
                    let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                    let sample = if d <= r_hollow && badge == QuotaBadge::Exhausted {
                        [OUTLINE[0], OUTLINE[1], OUTLINE[2], 255]
                    } else if d <= r_fill {
                        [fill[0], fill[1], fill[2], 255]
                    } else if d <= r_outer {
                        [OUTLINE[0], OUTLINE[1], OUTLINE[2], 255]
                    } else {
                        [0, 0, 0, 0]
                    };
                    for c in 0..3 {
                        sum[c] += sample[c] as u32 * sample[3] as u32;
                    }
                    sum[3] += sample[3] as u32;
                }
            }
            if let Some(r) = sum[0].checked_div(sum[3]) {
                let src = [
                    r as u8,
                    sum[1].checked_div(sum[3]).unwrap_or(0) as u8,
                    sum[2].checked_div(sum[3]).unwrap_or(0) as u8,
                    (sum[3] / (SAMPLES * SAMPLES)) as u8,
                ];
                let offset = ((y * size + x) * 4) as usize;
                blend_over(&mut pixels[offset..offset + 4], src);
            }
        }
    }
}

/// Official application icon RGBA pixels for the tray, with a compact
/// bottom-right status badge reflecting remaining primary quota.
pub fn ashtray_rgba(size: u32, remaining: Option<f32>) -> Vec<u8> {
    let mut pixels = base_icon_rgba(size);
    if let Some(badge) = QuotaBadge::from_remaining(remaining) {
        draw_badge(&mut pixels, size, badge);
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::ashtray_rgba;

    #[test]
    fn quota_states_produce_distinct_tray_icons_at_every_size() {
        let states = [Some(100.0), Some(50.0), Some(10.0), Some(0.0), None];
        for size in [16, 24, 32, 48] {
            for (index, state) in states.iter().enumerate() {
                for other in &states[index + 1..] {
                    assert_ne!(
                        ashtray_rgba(size, *state),
                        ashtray_rgba(size, *other),
                        "{size}px: {state:?} and {other:?} must remain visually distinct"
                    );
                }
            }
        }
    }

    #[test]
    fn non_finite_measurements_are_unknown_and_finite_values_are_clamped() {
        for size in [16, 24, 32, 48, 64, 256] {
            for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert_eq!(ashtray_rgba(size, Some(invalid)), ashtray_rgba(size, None));
            }
            assert_eq!(
                ashtray_rgba(size, Some(-1.0)),
                ashtray_rgba(size, Some(0.0))
            );
            assert_eq!(
                ashtray_rgba(size, Some(101.0)),
                ashtray_rgba(size, Some(100.0))
            );
        }
    }

    #[test]
    fn a_positive_fraction_stays_distinct_from_exhausted() {
        for size in [16, 24, 32, 48] {
            assert_ne!(
                ashtray_rgba(size, Some(0.4)),
                ashtray_rgba(size, Some(0.0)),
                "{size}px: a positive fraction must not appear exhausted"
            );
        }
    }
}
