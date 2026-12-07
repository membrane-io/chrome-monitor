//! The Chrome logo for the menu bar icon.

use std::f32::consts::TAU;

/// The menu bar icon is 18 points high. The image has 2 pixels for each point.
const SIZE: u32 = 36;
/// The number of samples on each axis of a pixel, for anti-aliasing.
const SAMPLES: u32 = 4;

/// The radius of the white ring and of the blue center, as a fraction of the outer radius.
const RING_RADIUS: f32 = 0.4545;
const CENTER_RADIUS: f32 = 0.3637;

const RED: [f32; 3] = [234.0, 67.0, 53.0];
const YELLOW: [f32; 3] = [251.0, 188.0, 4.0];
const GREEN: [f32; 3] = [52.0, 168.0, 83.0];
const BLUE: [f32; 3] = [26.0, 115.0, 232.0];
const WHITE: [f32; 3] = [255.0, 255.0, 255.0];

/// The Chrome logo in color, or in gray tones when `color` is false.
pub fn chrome_logo(color: bool) -> tray_icon::Icon {
    tray_icon::Icon::from_rgba(logo_rgba(color), SIZE, SIZE).expect("The logo image has the correct size")
}

fn logo_rgba(color: bool) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let mut sum = [0.0; 3];
            let mut coverage = 0.0;
            for sample_y in 0..SAMPLES {
                for sample_x in 0..SAMPLES {
                    let px = x as f32 + (sample_x as f32 + 0.5) / SAMPLES as f32;
                    let py = y as f32 + (sample_y as f32 + 0.5) / SAMPLES as f32;
                    // Coordinates with the origin at the center, y up, and an outer radius of 1.
                    let half = SIZE as f32 / 2.0;
                    let point = ((px - half) / half, (half - py) / half);
                    if let Some(rgb) = logo_color(point) {
                        let rgb = if color { rgb } else { gray(rgb) };
                        for channel in 0..3 {
                            sum[channel] += rgb[channel];
                        }
                        coverage += 1.0;
                    }
                }
            }
            let total = (SAMPLES * SAMPLES) as f32;
            if coverage == 0.0 {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                // Straight alpha: the color is the mean of the covered samples.
                let [r, g, b] = sum.map(|channel| (channel / coverage) as u8);
                rgba.extend_from_slice(&[r, g, b, (coverage / total * 255.0) as u8]);
            }
        }
    }
    rgba
}

/// The color of the logo at `point`, or `None` outside the logo.
///
/// Each edge between two colors is a ray along a tangent of the white ring. The ray starts at the
/// tangent point and goes clockwise. The red/yellow edge starts at the top of the ring and goes to
/// the right. The other two edges are the same edge, turned by 120 and 240 degrees.
fn logo_color((x, y): (f32, f32)) -> Option<[f32; 3]> {
    let radius = x.hypot(y);
    if radius > 1.0 {
        return None;
    }
    if radius <= CENTER_RADIUS {
        return Some(BLUE);
    }
    if radius <= RING_RADIUS {
        return Some(WHITE);
    }
    // The point is on the ray from the tangent point at the angle `tangent`.
    let tangent = (y.atan2(x) + (RING_RADIUS / radius).acos()).rem_euclid(TAU).to_degrees();
    Some(match tangent {
        90.0..210.0 => RED,
        210.0..330.0 => GREEN,
        _ => YELLOW,
    })
}

/// The luminance of the color, as a gray tone.
fn gray([r, g, b]: [f32; 3]) -> [f32; 3] {
    let luminance = 0.299 * r + 0.587 * g + 0.114 * b;
    [luminance; 3]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paints_each_color_at_its_place() {
        assert_eq!(logo_color((0.0, 0.0)), Some(BLUE));
        assert_eq!(logo_color((0.0, 0.41)), Some(WHITE));
        assert_eq!(logo_color((0.0, 0.9)), Some(RED));
        // The red area goes down on the right to the tangent at the top of the ring.
        assert_eq!(logo_color((0.8, 0.5)), Some(RED));
        assert_eq!(logo_color((0.8, 0.4)), Some(YELLOW));
        assert_eq!(logo_color((0.6, -0.6)), Some(YELLOW));
        assert_eq!(logo_color((-0.6, -0.6)), Some(GREEN));
        assert_eq!(logo_color((0.9, 0.9)), None);
    }
}
