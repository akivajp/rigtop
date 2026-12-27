//! Other colors than those drawn: 24-bit ones as the nearest of the 256-color
//! palette, for terminals that show no others (`[tui] colors = "256"`,
//! `--colors 256`), and those of `[appearance] palette = "colorblind"`.
//!
//! Everything is drawn in 24-bit colors, and the finished frame is converted
//! in one place, so that drawing code needs to know nothing about it.

use ratatui::buffer::Buffer;
use ratatui::style::Color;

/// Levels of red, green and blue in the palette's 6x6x6 color cube.
const CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
/// The palette's first cube color and first gray. The 16 colors before them
/// are left alone: every terminal theme sets its own.
const CUBE_START: u8 = 16;
const GRAY_START: u8 = 232;

/// Exchanges the colors of states and meters in `buffer` (before
/// [`to_256`], which would hide them).
pub fn to_colorblind_safe(buffer: &mut Buffer) {
    for cell in &mut buffer.content {
        for color in [&mut cell.fg, &mut cell.bg] {
            if let Color::Rgb(r, g, b) = *color {
                let [r, g, b] = rigtop_core::palette::colorblind_safe([r, g, b]);
                *color = Color::Rgb(r, g, b);
            }
        }
    }
}

/// Replaces the 24-bit colors of `buffer`.
pub fn to_256(buffer: &mut Buffer) {
    for cell in &mut buffer.content {
        let background = reduce(cell.bg, None);
        // Text must not vanish because its color and the one behind it
        // became the same.
        let avoid = match background {
            Color::Indexed(index) if cell.fg != cell.bg => Some(index),
            _ => None,
        };
        cell.fg = reduce(cell.fg, avoid);
        cell.bg = background;
    }
}

/// `color` from the palette, but not the one at `avoid`. Colors that are
/// not 24-bit ones stay as they are.
fn reduce(color: Color, avoid: Option<u8>) -> Color {
    let Color::Rgb(r, g, b) = color else {
        return color;
    };
    let index = nearest([r, g, b]);
    if Some(index) != avoid {
        return Color::Indexed(index);
    }
    let next = (CUBE_START..=u8::MAX)
        .filter(|i| Some(*i) != avoid)
        .min_by_key(|i| distance(rgb_of(*i), [r, g, b]))
        .unwrap_or(index);
    Color::Indexed(next)
}

/// The palette's color closest to `rgb`: the closest of the cube or of the
/// grays, without searching all of them for every cell.
fn nearest(rgb: [u8; 3]) -> u8 {
    let level = |value: u8| {
        (0..6u8)
            .min_by_key(|i| CUBE_LEVELS[*i as usize].abs_diff(value))
            .unwrap_or(0)
    };
    let [r, g, b] = rgb.map(level);
    let cube = CUBE_START + 36 * r + 6 * g + b;
    // Grays are 8, 18, ... 238.
    let mean = rgb.iter().map(|v| *v as u16).sum::<u16>() / 3;
    let gray = GRAY_START + (mean.saturating_sub(3) / 10).min(23) as u8;
    if distance(rgb_of(gray), rgb) < distance(rgb_of(cube), rgb) {
        gray
    } else {
        cube
    }
}

/// Red, green and blue of a palette color from [`CUBE_START`] on.
fn rgb_of(index: u8) -> [u8; 3] {
    if index >= GRAY_START {
        return [8 + 10 * (index - GRAY_START); 3];
    }
    let i = index - CUBE_START;
    [i / 36, i / 6 % 6, i % 6].map(|level| CUBE_LEVELS[level as usize])
}

fn distance(a: [u8; 3], b: [u8; 3]) -> u32 {
    a.iter()
        .zip(b)
        .map(|(a, b)| (a.abs_diff(b) as u32).pow(2))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::super::app::App;
    use super::super::{graph, ui};
    use super::*;

    #[test]
    fn exchanges_the_colors_of_states() {
        // The colors drawn here are the ones rigtop_core::palette looks for.
        let drawn = [ui::OK, ui::WARN, ui::BAD, ui::SPARE];
        let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 60, 1));
        for (i, color) in drawn.into_iter().enumerate() {
            buffer[(i as u16, 0)].fg = color;
        }
        for step in 0..=50u16 {
            buffer[(9 + step, 0)].bg = graph::heat_color(step as f64 / 50.0);
        }
        buffer[(5, 0)].fg = ui::CPU_TITLE;
        let before = buffer.clone();
        to_colorblind_safe(&mut buffer);
        for (i, (old, new)) in before.content.iter().zip(&buffer.content).enumerate() {
            let drawn = !(4..9).contains(&i);
            assert_eq!((old.fg, old.bg) != (new.fg, new.bg), drawn, "cell {i}");
        }
    }
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use rigtop_core::demo::{DemoHost, DemoSource};
    use rigtop_core::worker::Event;
    use rigtop_core::{Config, DataSource};
    use std::time::Duration;

    #[test]
    fn nearest_is_the_closest_of_the_palette() {
        // Exact colors stay what they are.
        for index in CUBE_START..=u8::MAX {
            assert_eq!(rgb_of(nearest(rgb_of(index))), rgb_of(index), "{index}");
        }
        for r in (0..=255u8).step_by(15) {
            for g in (0..=255u8).step_by(15) {
                for b in (0..=255u8).step_by(15) {
                    let rgb = [r, g, b];
                    let best = (CUBE_START..=u8::MAX)
                        .map(|i| distance(rgb_of(i), rgb))
                        .min();
                    assert_eq!(Some(distance(rgb_of(nearest(rgb)), rgb)), best, "{rgb:?}");
                }
            }
        }
    }

    #[test]
    fn text_never_takes_the_color_behind_it() {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 3, 1));
        // Close enough to become the same gray.
        buffer[(0, 0)].fg = Color::Rgb(55, 55, 65);
        buffer[(0, 0)].bg = Color::Rgb(45, 55, 80);
        // The same on purpose: stays invisible.
        buffer[(1, 0)].fg = Color::Rgb(45, 55, 80);
        buffer[(1, 0)].bg = Color::Rgb(45, 55, 80);
        buffer[(2, 0)].fg = Color::White;
        to_256(&mut buffer);
        assert_ne!(buffer[(0, 0)].fg, buffer[(0, 0)].bg);
        assert_eq!(buffer[(1, 0)].fg, buffer[(1, 0)].bg);
        assert_eq!(buffer[(2, 0)].fg, Color::White);
        assert_eq!(buffer[(2, 0)].bg, Color::Reset, "the terminal's own");
    }

    #[test]
    fn colors_with_a_meaning_stay_apart() {
        let colors = [
            ui::OK,
            ui::WARN,
            ui::BAD,
            ui::DIM,
            ui::BORDER,
            ui::METER_EMPTY,
        ]
        .map(|color| reduce(color, None));
        for (i, a) in colors.iter().enumerate() {
            assert!(!colors[..i].contains(a), "{colors:?}");
        }
        // Meters still go from green to red.
        let heat: Vec<Color> = (0..=10)
            .map(|i| reduce(graph::heat_color(i as f64 / 10.0), None))
            .collect();
        assert!(heat[0] != heat[5] && heat[5] != heat[10], "{heat:?}");
    }

    /// Contrast ratio as in WCAG 2.
    fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
        let luminance = |rgb: [u8; 3]| {
            let [r, g, b] = rgb.map(|v| {
                let v = v as f64 / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn whole_screens_stay_readable() {
        let rgb = |color| match color {
            Color::Rgb(r, g, b) => Some([r, g, b]),
            Color::Indexed(index) if index >= CUBE_START => Some(rgb_of(index)),
            _ => None,
        };
        for host in DemoHost::ALL {
            let mut app = App::new(Config::default(), Duration::from_secs(1));
            let mut source = DemoSource::new(host);
            for _ in 0..30 {
                app.apply(Event::Snapshot(Box::new(source.poll().unwrap())));
            }
            let mut on_a_color = 0;
            // The selection's background goes over every kind of row.
            for row in 0..30 {
                app.tree = row % 2 == 0;
                app.table_state.select(Some(row));
                app.selected_pid = app.process_rows().get(row).map(|r| r.info.pid);
                let mut terminal = Terminal::new(TestBackend::new(180, 50)).unwrap();
                terminal
                    .draw(|f| ui::draw_in(f, &mut app, f.area()))
                    .unwrap();
                let before = terminal.backend().buffer().clone();
                let mut after = before.clone();
                to_256(&mut after);
                for (old, new) in before.content.iter().zip(&after.content) {
                    assert!(!matches!(new.fg, Color::Rgb(..)), "{new:?}");
                    assert!(!matches!(new.bg, Color::Rgb(..)), "{new:?}");
                    let (Some(old_fg), Some(old_bg)) = (rgb(old.fg), rgb(old.bg)) else {
                        continue;
                    };
                    let (new_fg, new_bg) = (rgb(new.fg).unwrap(), rgb(new.bg).unwrap());
                    on_a_color += 1;
                    let (old_contrast, new_contrast) =
                        (contrast(old_fg, old_bg), contrast(new_fg, new_bg));
                    assert!(
                        new_contrast > 0.75 * old_contrast,
                        "{old:?} {old_contrast:.1} -> {new:?} {new_contrast:.1}"
                    );
                }
            }
            assert!(on_a_color > 0, "the selection was drawn");
        }
    }
}
