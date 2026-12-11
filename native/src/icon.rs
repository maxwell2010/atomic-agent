//! Original Atomic Agent mark, drawn from the same geometry at every size.
//! No downloaded artwork, platform icon assets or third-party fonts are used.

fn rounded(x: f32, y: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> bool {
    let dx = ((x - cx).abs() - (hx - r)).max(0.0);
    let dy = ((y - cy).abs() - (hy - r)).max(0.0);
    dx * dx + dy * dy <= r * r
}

fn sample(x: f32, y: f32) -> [u8; 4] {
    if !rounded(x, y, 0.5, 0.5, 0.455, 0.455, 0.215) {
        return [0, 0, 0, 0];
    }
    let background = [15, 28, 29, 255];
    let mint = [113, 237, 187, 255];
    let dx = x - 0.5;
    let dy = y - 0.5;
    // Three orbital rings and a nucleus form the Atomic Agent mark.
    let orbit = [0.0_f32, std::f32::consts::FRAC_PI_3, -std::f32::consts::FRAC_PI_3]
        .iter().any(|angle| {
            let xr = dx * angle.cos() + dy * angle.sin();
            let yr = -dx * angle.sin() + dy * angle.cos();
            ((xr / 0.32).powi(2) + (yr / 0.125).powi(2) - 1.0).abs() < 0.22
        });
    let nucleus = dx * dx + dy * dy < 0.09 * 0.09;
    if orbit || nucleus { mint } else { background }
}

/// Return straight-alpha sRGB RGBA pixels for the window and executable icon.
/// Sizes outside the bounded icon range return an empty buffer.
pub fn rgba(size: u32) -> Vec<u8> {
    if size == 0 || size > 1024 {
        return Vec::new();
    }
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    let samples = if size <= 64 { 4 } else { 2 };
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0u32; 4];
            for sy in 0..samples {
                for sx in 0..samples {
                    let p = sample(
                        (x as f32 + (sx as f32 + 0.5) / samples as f32) / size as f32,
                        (y as f32 + (sy as f32 + 0.5) / samples as f32) / size as f32,
                    );
                    for i in 0..3 {
                        sum[i] += p[i] as u32 * p[3] as u32;
                    }
                    sum[3] += p[3] as u32;
                }
            }
            for channel in sum.iter().take(3) {
                pixels.push(if sum[3] == 0 {
                    0
                } else {
                    ((channel + sum[3] / 2) / sum[3]) as u8
                });
            }
            pixels.push(((sum[3] + samples * samples / 2) / (samples * samples)) as u8);
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_and_transparent_with_visible_mint() {
        assert!(rgba(0).is_empty());
        assert!(rgba(1025).is_empty());
        for size in [16, 32, 48, 64, 128, 256] {
            let p = rgba(size);
            assert_eq!(p.len(), (size * size * 4) as usize);
            assert_eq!(&p[..4], &[0, 0, 0, 0]);
            assert!(p.chunks_exact(4).any(|p| p == [113, 237, 187, 255]));
            assert!(p.chunks_exact(4).any(|p| p == [15, 28, 29, 255]));
        }
    }
}
