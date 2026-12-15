//! Screen capture through `xcap`. Never decides *when*; reachable only with a
//! `CaptureGuard` supplied by the core.

use openclicky_core::error::{Error, Permission, Result};
use openclicky_core::ports::{DisplayInfo, DisplayShot, ScreenSource};

/// This adapter supplies JPEG bytes through the legacy `DisplayShot.png` field.
pub struct XcapScreen;

impl XcapScreen {
    pub fn new() -> Self {
        Self
    }
}

impl Default for XcapScreen {
    fn default() -> Self {
        Self
    }
}

fn map_err(e: impl std::fmt::Display) -> Error {
    Error::Internal(format!("capture: {e}"))
}

fn permission_error() -> Error {
    if cfg!(target_os = "macos") {
        Error::NoPermission(Permission::ScreenRecording)
    } else {
        Error::Internal("capture failed".into())
    }
}

impl ScreenSource for XcapScreen {
    fn displays(&self) -> Result<Vec<DisplayInfo>> {
        let monitors = xcap::Monitor::all().map_err(|e| {
            if cfg!(target_os = "macos") {
                permission_error()
            } else {
                map_err(e)
            }
        })?;
        let mut displays = monitors
            .iter()
            .enumerate()
            .map(|(i, m)| DisplayInfo {
                index: i,
                id: m.id().unwrap_or(i as u32),
                name: m.name().unwrap_or_else(|_| format!("display {i}")),
                origin_x: m.x().unwrap_or(0) as f64,
                origin_y: m.y().unwrap_or(0) as f64,
                width: m.width().unwrap_or(0) as f64,
                height: m.height().unwrap_or(0) as f64,
                scale: m.scale_factor().unwrap_or(1.0) as f64,
                is_primary: m.is_primary().unwrap_or(i == 0),
                // Filled in below: a display is the cursor's because the cursor is
                // inside it, not because it happens to be index zero. That was the
                // lie here, and on two screens it pointed every capture at the
                // primary one while the person was looking at the other.
                is_cursor_display: false,
            })
            .collect::<Vec<_>>();
        mark_cursor_display(&mut displays, cursor_position());
        Ok(displays)
    }

    fn capture_all(
        &self,
        guard: &openclicky_core::privacy::CaptureGuard<'_>,
    ) -> Result<Vec<DisplayShot>> {
        let _reason = guard.reason();
        let monitors = xcap::Monitor::all().map_err(map_err)?;
        let cursor = cursor_position();
        let mut shots: Vec<DisplayShot> = Vec::default();
        for (i, m) in monitors.iter().enumerate() {
            let image = match m.capture_image() {
                Ok(img) => img,
                Err(e) => {
                    if cfg!(target_os = "macos") {
                        return Err(permission_error());
                    }
                    return Err(map_err(e));
                }
            };
            let (w, h) = (image.width(), image.height());
            let dynimg = image::DynamicImage::ImageRgba8(image);
            let scaled = downscale(&dynimg, 1280);
            let jpeg = encode_jpeg(&scaled)?;

            let origin_x = m.x().unwrap_or(0) as f64;
            let origin_y = m.y().unwrap_or(0) as f64;
            let width = m.width().unwrap_or(w) as f64;
            let height = m.height().unwrap_or(h) as f64;
            let is_cursor = false;
            shots.push(DisplayShot {
                display: DisplayInfo {
                    index: i,
                    id: m.id().unwrap_or(i as u32),
                    name: m.name().unwrap_or_else(|_| format!("display {i}")),
                    origin_x,
                    origin_y,
                    width,
                    height,
                    scale: m.scale_factor().unwrap_or(1.0) as f64,
                    is_primary: m.is_primary().unwrap_or(i == 0),
                    is_cursor_display: is_cursor,
                },
                width_px: w,
                height_px: h,
                png: jpeg,
            });
        }
        if shots.is_empty() {
            return Err(Error::Internal("没有找到显示器".into()));
        }
        // The same judgement as `displays()`, rather than a second copy of the
        // containment test: two copies drift, and this is the one nobody re-reads.
        let mut marked: Vec<DisplayInfo> = shots.iter().map(|s| s.display.clone()).collect();
        mark_cursor_display(&mut marked, cursor);
        for (shot, m) in shots.iter_mut().zip(marked) {
            shot.display.is_cursor_display = m.is_cursor_display;
        }
        Ok(shots)
    }
}

fn encode_jpeg(img: &image::DynamicImage) -> Result<Vec<u8>> {
    let mut out = std::io::Cursor::default();
    img.write_to(&mut out, image::ImageFormat::Jpeg)
        .map_err(map_err)?;
    Ok(out.into_inner())
}

/// Synthetic blue tile for the opt-in online check, encoded like a real question.
pub fn vision_probe_jpeg() -> Result<Vec<u8>> {
    let square = image::RgbImage::from_pixel(32, 32, image::Rgb([0, 0, 255]));
    encode_jpeg(&image::DynamicImage::ImageRgb8(square))
}

fn downscale(img: &image::DynamicImage, max_edge: u32) -> image::DynamicImage {
    let (w, h) = (img.width(), img.height());
    let longest = w.max(h);
    if longest <= max_edge {
        return img.clone();
    }
    let scale = max_edge as f32 / longest as f32;
    let nw = (w as f32 * scale).max(1.0) as u32;
    let nh = (h as f32 * scale).max(1.0) as u32;
    img.resize_exact(nw, nh, image::imageops::FilterType::Triangle)
}

/// Whether a point is inside a display, in the display server's own coordinates.
fn contains(d: &DisplayInfo, x: f64, y: f64) -> bool {
    x >= d.origin_x && x < d.origin_x + d.width && y >= d.origin_y && y < d.origin_y + d.height
}

/// Point `is_cursor_display` at the display the cursor is in.
///
/// Falls back to the primary display when the cursor cannot be read or sits outside
/// every reported display — a virtual desktop can report bounds that do not tile, and
/// guessing nothing is worse than guessing the primary one.
fn mark_cursor_display(displays: &mut [DisplayInfo], cursor: Option<(f64, f64)>) {
    let found = cursor.and_then(|(x, y)| displays.iter().position(|d| contains(d, x, y)));
    // Two fallbacks, because "exactly one display is the cursor's" is what every
    // caller relies on: the primary one when the platform names one, else the first,
    // which is what the old `i == 0` always did.
    let chosen = found
        .or_else(|| displays.iter().position(|d| d.is_primary))
        .or(if displays.is_empty() { None } else { Some(0) });
    for (i, d) in displays.iter_mut().enumerate() {
        d.is_cursor_display = Some(i) == chosen;
    }
}

pub fn cursor_position() -> Option<(f64, f64)> {
    use enigo::{Enigo, Mouse, Settings};
    let enigo = Enigo::new(&Settings::default()).ok()?;
    enigo.location().ok().map(|(x, y)| (x as f64, y as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_probe_decodes_as_a_blue_jpeg() {
        let bytes = vision_probe_jpeg().unwrap();
        let square = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        assert_eq!(square.dimensions(), (32, 32));
        assert!(square.pixels().all(|p| p[0] < 8 && p[1] < 8 && p[2] > 245));
    }

    fn display(index: usize, x: f64, y: f64, w: f64, h: f64, primary: bool) -> DisplayInfo {
        DisplayInfo {
            index,
            id: index as u32,
            name: format!("display {index}"),
            origin_x: x,
            origin_y: y,
            width: w,
            height: h,
            scale: 1.0,
            is_primary: primary,
            is_cursor_display: false,
        }
    }

    /// The laptop screen on the left, an external one to its right.
    fn two_screens() -> Vec<DisplayInfo> {
        vec![
            display(0, 0.0, 0.0, 1440.0, 900.0, true),
            display(1, 1440.0, 0.0, 2560.0, 1440.0, false),
        ]
    }

    #[test]
    fn the_cursor_marks_the_second_screen_when_it_is_there() {
        let mut d = two_screens();
        mark_cursor_display(&mut d, Some((2000.0, 400.0)));
        assert_eq!(d.iter().filter(|d| d.is_cursor_display).count(), 1);
        assert!(d[1].is_cursor_display, "the cursor is inside display 1");
        assert!(!d[0].is_cursor_display);
    }

    #[test]
    fn the_cursor_marks_the_first_screen_when_it_is_there() {
        let mut d = two_screens();
        mark_cursor_display(&mut d, Some((10.0, 10.0)));
        assert!(d[0].is_cursor_display);
        assert!(!d[1].is_cursor_display);
    }

    #[test]
    fn an_unknown_cursor_falls_back_to_the_primary_display() {
        let mut d = two_screens();
        mark_cursor_display(&mut d, None);
        assert!(
            d[0].is_cursor_display,
            "the primary screen is the safe guess"
        );
        assert!(!d[1].is_cursor_display);
    }

    #[test]
    fn a_cursor_outside_every_display_falls_back_to_the_primary() {
        let mut d = two_screens();
        mark_cursor_display(&mut d, Some((-500.0, -500.0)));
        assert!(d[0].is_cursor_display);
        assert_eq!(d.iter().filter(|d| d.is_cursor_display).count(), 1);
    }

    #[test]
    fn a_desktop_without_a_primary_still_marks_one() {
        let mut d = vec![
            display(0, 0.0, 0.0, 800.0, 600.0, false),
            display(1, 800.0, 0.0, 800.0, 600.0, false),
        ];
        mark_cursor_display(&mut d, None);
        assert_eq!(
            d.iter().filter(|d| d.is_cursor_display).count(),
            1,
            "no display claims to be primary, and a capture still needs one target"
        );
    }

    #[test]
    fn exactly_one_display_is_ever_the_cursors() {
        let mut d = two_screens();
        for point in [(0.0, 0.0), (1439.0, 899.0), (1440.0, 0.0), (3999.0, 1439.0)] {
            mark_cursor_display(&mut d, Some(point));
            assert_eq!(
                d.iter().filter(|d| d.is_cursor_display).count(),
                1,
                "point {point:?} must land on exactly one display"
            );
        }
    }
}
