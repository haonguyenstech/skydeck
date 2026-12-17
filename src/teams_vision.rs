use crate::capture::TeamsSurface;
use anyhow::{Result, bail};
use image::{Rgb, RgbImage};

#[derive(Clone, Copy, Debug)]
pub struct CalendarTarget {
    pub x: f64,
    pub y: f64,
    pub active: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct View {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy)]
struct BoxPx {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

/// Find the calendar glyph's outer square, top divider, and disconnected date
/// dots in the Teams navigation rail. The glyph may be either light or dark.
pub fn find(image: &RgbImage, view: View, surface: TeamsSurface) -> Result<CalendarTarget> {
    let w = image.width() as usize;
    let h = image.height() as usize;
    let sx = w as f64 / view.width;
    let sy = h as f64 / view.height;
    if !sx.is_finite() || !sy.is_finite() || sx <= 0.0 || sy <= 0.0 {
        bail!("Couldn't read the Teams image scale.");
    }
    let x0 = ((surface.x - view.x) * sx).round() as isize;
    let y0 = ((surface.y - view.y) * sy).round() as isize;
    let rail_width = (69.0 * sx).ceil() as usize;
    let top = (52.0 * sy).round() as usize;
    let rail_height = ((surface.height.min(650.0) - 52.0) * sy).ceil() as usize;
    if x0 < 0 || y0 < 0 || x0 as usize + rail_width > w || y0 as usize + top + rail_height > h {
        bail!("The Teams app bar is outside the shared screen.");
    }
    let (x0, y0) = (x0 as usize, y0 as usize + top);
    if rail_width < 20 || rail_height < 24 {
        bail!("The Teams image is too small to recognize the Calendar icon.");
    }
    let pixel = |x: usize, y: usize| *image.get_pixel((x0 + x) as u32, (y0 + y) as u32);
    let mut mask = vec![false; rail_width * rail_height];
    for y in 0..rail_height {
        // Use the blank gutter near the right edge as the local background.
        let background = pixel(rail_width * 9 / 10, y);
        for x in rail_width / 5..rail_width * 4 / 5 {
            let value = pixel(x, y);
            mask[y * rail_width + x] = luma(value).abs_diff(luma(background)) >= 43;
        }
    }
    let mut analyzed = vec![false; mask.len()];
    let mut hits = Vec::new();
    for i in 0..mask.len() {
        if !mask[i] || analyzed[i] {
            continue;
        }
        let mut stack = vec![i];
        analyzed[i] = true;
        let (mut min_x, mut min_y) = (i % rail_width, i / rail_width);
        let (mut max_x, mut max_y) = (min_x, min_y);
        while let Some(next) = stack.pop() {
            let (x, y) = (next % rail_width, next / rail_width);
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            for ny in y.saturating_sub(1)..=(y + 1).min(rail_height - 1) {
                for nx in x.saturating_sub(1)..=(x + 1).min(rail_width - 1) {
                    let at = ny * rail_width + nx;
                    if mask[at] && !analyzed[at] {
                        analyzed[at] = true;
                        stack.push(at);
                    }
                }
            }
        }
        let area = BoxPx {
            x: min_x,
            y: min_y,
            w: max_x - min_x + 1,
            h: max_y - min_y + 1,
        };
        let width = area.w as f64 / sx;
        let height = area.h as f64 / sy;
        if (14.0..=27.0).contains(&width)
            && (14.0..=27.0).contains(&height)
            && (0.82..=1.22).contains(&(width / height))
            && calendar_shape(&mask, rail_width, area)
        {
            hits.push(area);
        }
    }
    let [icon] = hits.as_slice() else {
        bail!("Couldn't find exactly one Calendar icon on the Teams bar.");
    };
    let y = icon.y + icon.h / 2;
    let marker_width = (8.0 * sx).ceil() as usize;
    let marker_height = (14.0 * sy).ceil() as usize;
    let active = (0..marker_width.min(rail_width)).any(|x| {
        (y.saturating_sub(marker_height)..(y + marker_height).min(rail_height))
            .filter(|&at| selected_marker(pixel(x, at)))
            .count()
            >= (17.0 * sy) as usize
    });
    Ok(CalendarTarget {
        x: view.x + (x0 as f64 + icon.x as f64 + icon.w as f64 / 2.0) / sx,
        y: view.y + (y0 as f64 + icon.y as f64 + icon.h as f64 / 2.0) / sy,
        active,
    })
}

fn luma(Rgb([r, g, b]): Rgb<u8>) -> u16 {
    (77 * u16::from(r) + 150 * u16::from(g) + 29 * u16::from(b)) / 256
}

fn selected_marker(Rgb([r, g, b]): Rgb<u8>) -> bool {
    b.saturating_sub(g) >= 22 && b.saturating_sub(r) >= 12
}

fn calendar_shape(mask: &[bool], stride: usize, area: BoxPx) -> bool {
    if area.w < 9 || area.h < 9 {
        return false;
    }
    let ink = |x: usize, y: usize| mask[(area.y + y) * stride + area.x + x];
    let px = |n: usize| (area.w * n / 100).min(area.w - 1);
    let py = |n: usize| (area.h * n / 100).min(area.h - 1);
    let xs = px(16)..=px(84);
    let ys = py(12)..=py(85);
    let hline = |from: usize, to: usize, actual: f32| {
        (py(from)..=py(to)).any(|y| {
            xs.clone().filter(|&x| ink(x, y)).count() as f32 / xs.clone().count() as f32 >= actual
        })
    };
    let vline = |from: usize, to: usize| {
        (px(from)..=px(to)).any(|x| {
            ys.clone().filter(|&y| ink(x, y)).count() as f32 / ys.clone().count() as f32 >= 0.65
        })
    };
    if !hline(0, 15, 0.72)
        || !hline(19, 37, 0.72)
        || !hline(84, 100, 0.68)
        || !vline(0, 12)
        || !vline(88, 100)
    {
        return false;
    }
    let interior = (py(39)..=py(79)).flat_map(|y| (px(16)..=px(82)).map(move |x| (x, y)));
    let count = interior.clone().count();
    let dots = interior.filter(|&(x, y)| ink(x, y)).count();
    let density = dots as f32 / count as f32;
    (0.045..=0.40).contains(&density)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw_calendar(image: &mut RgbImage, x: u32, y: u32, active: bool) {
        let ink = Rgb([170, 170, 170]);
        for row in 0..18 {
            for col in 0..18 {
                if (row < 2 || row >= 16 || col < 2 || col >= 16 || (5..=6).contains(&row))
                    && !((row == 0 || row == 17) && (col == 0 || col == 17))
                {
                    image.put_pixel(x + col, y + row, ink);
                }
            }
        }
        for (dx, dy) in [(5, 9), (9, 9), (13, 9), (5, 13), (9, 13)] {
            image.put_pixel(x + dx, y + dy, ink);
            image.put_pixel(x + dx + 1, y + dy, ink);
        }
        if active {
            for row in y.saturating_sub(8)..y + 26 {
                image.put_pixel(2, row, Rgb([134, 125, 249]));
                image.put_pixel(3, row, Rgb([134, 125, 249]));
            }
        }
    }

    fn fixture() -> (RgbImage, View, TeamsSurface) {
        (
            RgbImage::from_pixel(640, 500, Rgb([36, 36, 36])),
            View {
                x: -640.0,
                y: 90.0,
                width: 640.0,
                height: 500.0,
            },
            TeamsSurface {
                id: 3,
                x: -640.0,
                y: 90.0,
                width: 640.0,
                height: 500.0,
                front: true,
            },
        )
    }

    #[test]
    fn locates_a_moved_calendar_icon_and_checks_its_selection() {
        let (mut image, view, surface) = fixture();
        draw_calendar(&mut image, 25, 238, true);
        let target = find(&image, view, surface).unwrap();
        assert_eq!((target.x, target.y), (-606.0, 337.0));
        assert!(target.active);
    }

    #[test]
    fn selection_on_a_different_row_does_not_count_as_calendar() {
        let (mut image, view, surface) = fixture();
        draw_calendar(&mut image, 25, 162, false);
        for row in 107..130 {
            image.put_pixel(2, row, Rgb([134, 125, 249]));
        }
        let target = find(&image, view, surface).unwrap();
        assert!(!target.active);
    }

    #[test]
    fn refuses_to_click_when_calendar_glyph_is_ambiguous() {
        let (mut image, view, surface) = fixture();
        draw_calendar(&mut image, 25, 162, false);
        draw_calendar(&mut image, 25, 238, false);
        assert!(find(&image, view, surface).is_err());
    }
}
