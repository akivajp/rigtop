//! Colors for people who cannot tell red from green (or blue from yellow).
//!
//! Both front-ends draw states and meters from green over yellow to red. With
//! `[appearance] palette = "colorblind"` they exchange those colors in the
//! finished frame, in one place: blue for fine, yellow for a warning and a
//! pinkish red for a problem, which differ in brightness as well. Colors that
//! only decorate (box titles, network graphs) stay.

/// Red, green and blue.
pub type Rgb = [u8; 3];

/// The status colors of the front-ends: fine, warning, problem.
const STATUS: [Rgb; 3] = [[110, 200, 110], [230, 200, 70], [235, 80, 80]];
/// The colors their meters and graphs run through, from low to high.
const HEAT: [Rgb; 3] = [[80, 200, 80], [220, 200, 60], [230, 70, 70]];
/// What takes their place, for both.
const SAFE: [Rgb; 3] = [[90, 140, 245], [240, 220, 50], [240, 75, 110]];
/// Memory that could be freed: blue, next to what used to be green.
const SPARE: Rgb = [80, 145, 175];
const SAFE_SPARE: Rgb = [120, 120, 135];
/// How far a channel may be off, for colors that went through transparency.
const TOLERANCE: u8 = 4;

/// The color to show instead of `color`, itself if it says nothing.
pub fn colorblind_safe(color: Rgb) -> Rgb {
    if let Some(level) = STATUS.iter().position(|status| near(color, *status)) {
        return SAFE[level];
    }
    if near(color, SPARE) {
        return SAFE_SPARE;
    }
    match heat_position(color) {
        Some(position) => along(SAFE, position),
        None => color,
    }
}

/// Where on [`HEAT`] a color lies (0 to 2), if it does.
fn heat_position(color: Rgb) -> Option<f32> {
    // Red changes most in the first half, green in the second.
    let part = |channel: usize, from: usize| {
        let (a, b) = (HEAT[from][channel] as f32, HEAT[from + 1][channel] as f32);
        from as f32 + ((color[channel] as f32 - a) / (b - a)).clamp(0.0, 1.0)
    };
    let off = |position: &f32| {
        let expected = along(HEAT, *position);
        (0..3).map(|i| color[i].abs_diff(expected[i])).max()
    };
    [part(0, 0), part(1, 1)]
        .into_iter()
        .min_by_key(off)
        .filter(|position| near(color, along(HEAT, *position)))
}

/// The color at `position` (0 to 2) between three.
fn along(colors: [Rgb; 3], position: f32) -> Rgb {
    let from = usize::from(position >= 1.0);
    let t = position - from as f32;
    std::array::from_fn(|i| {
        let (a, b) = (colors[from][i] as f32, colors[from + 1][i] as f32);
        (a + (b - a) * t).round() as u8
    })
}

fn near(a: Rgb, b: Rgb) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= TOLERANCE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What people who lack one kind of cone see of a color, in linear light
    /// (Machado, Oliveira and Fernandes 2009, severity 1).
    const DEFICIENCIES: [(&str, [[f32; 3]; 3]); 3] = [
        (
            "protanopia",
            [
                [0.152286, 1.052583, -0.204868],
                [0.114503, 0.786281, 0.099216],
                [-0.003882, -0.048116, 1.051998],
            ],
        ),
        (
            "deuteranopia",
            [
                [0.367322, 0.860646, -0.227968],
                [0.280085, 0.672501, 0.047413],
                [-0.011820, 0.042940, 0.968881],
            ],
        ),
        (
            "tritanopia",
            [
                [1.255528, -0.076749, -0.178779],
                [-0.078411, 0.930809, 0.147602],
                [0.004733, 0.691367, 0.303900],
            ],
        ),
    ];

    /// How different two colors look with a deficiency (distance in CIELAB).
    fn difference(a: Rgb, b: Rgb, seen_as: &[[f32; 3]; 3]) -> f32 {
        let lab = |color: Rgb| {
            let linear = color.map(|c| {
                let c = c as f32 / 255.0;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            });
            let times = |m: &[[f32; 3]; 3], v: [f32; 3]| -> [f32; 3] {
                std::array::from_fn(|i| (0..3).map(|j| m[i][j] * v[j]).sum::<f32>())
            };
            let seen = times(seen_as, linear).map(|c| c.clamp(0.0, 1.0));
            let xyz = times(
                &[
                    [0.4339, 0.3762, 0.1899],
                    [0.2126, 0.7152, 0.0722],
                    [0.0177, 0.1095, 0.8728],
                ],
                seen,
            );
            let [x, y, z] = xyz.map(|c| {
                if c > 0.008856 {
                    c.cbrt()
                } else {
                    7.787 * c + 16.0 / 116.0
                }
            });
            [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
        };
        let (a, b) = (lab(a), lab(b));
        (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
    }

    /// The least difference between any two of three colors.
    fn weakest(colors: [Rgb; 3], seen_as: &[[f32; 3]; 3]) -> f32 {
        [(0, 1), (1, 2), (0, 2)]
            .map(|(a, b)| difference(colors[a], colors[b], seen_as))
            .into_iter()
            .fold(f32::MAX, f32::min)
    }

    #[test]
    fn states_stay_apart_for_every_deficiency() {
        for (name, seen_as) in &DEFICIENCIES {
            let (before, after) = (weakest(STATUS, seen_as), weakest(SAFE, seen_as));
            println!("{name}: {before:.0} -> {after:.0}");
            assert!(after > 50.0, "{name}: {before} -> {after}");
        }
        // The reason for all this: green and yellow, or red.
        assert!(weakest(STATUS, &DEFICIENCIES[1].1) < 25.0);
    }

    #[test]
    fn exchanges_states_and_meters_only() {
        for (from, to) in STATUS
            .into_iter()
            .zip(SAFE)
            .chain(HEAT.into_iter().zip(SAFE))
        {
            assert_eq!(colorblind_safe(from), to);
        }
        // Every step of a meter, in order.
        for step in 0..=200 {
            let position = step as f32 / 100.0;
            let found = heat_position(along(HEAT, position)).expect("on the scale");
            assert!((found - position).abs() < 0.02, "{position}: {found}");
        }
        // Titles, text, network graphs, borders.
        for color in [
            [120, 210, 120],
            [230, 200, 90],
            [200, 130, 230],
            [90, 200, 220],
            [110, 150, 240],
            [240, 150, 90],
            [225, 140, 185],
            [215, 215, 225],
            [125, 125, 140],
            [52, 52, 64],
            [90, 160, 230],
            [230, 110, 200],
            [0, 0, 0],
            [255, 255, 255],
        ] {
            assert_eq!(colorblind_safe(color), color);
        }
    }
}
