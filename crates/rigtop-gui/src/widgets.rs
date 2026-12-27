//! Drawing primitives in the style of btop: colors, filled area graphs and
//! segmented meters, painted directly with egui's painter.

use egui::epaint::{Mesh, Vertex, WHITE_UV};
use egui::{Align2, Color32, FontId, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2, pos2, vec2};

/// Window background.
pub const BACKGROUND: Color32 = Color32::from_rgb(22, 22, 30);
/// Panel border.
pub const BORDER: Color32 = Color32::from_rgb(70, 70, 88);
/// Primary text.
pub const TEXT: Color32 = Color32::from_rgb(215, 215, 225);
/// Secondary text (labels, units, commands).
pub const DIM: Color32 = Color32::from_rgb(125, 125, 140);
/// Unfilled meter segments and graph baselines.
pub const EMPTY: Color32 = Color32::from_rgb(52, 52, 64);
/// Meters of memory that is free or can be freed.
pub const SPARE: Color32 = Color32::from_rgb(80, 145, 175);
/// Title colors per panel (same as the TUI).
pub const CPU_TITLE: Color32 = Color32::from_rgb(120, 210, 120);
pub const MEM_TITLE: Color32 = Color32::from_rgb(230, 200, 90);
pub const GPU_TITLE: Color32 = Color32::from_rgb(200, 130, 230);
pub const STORAGE_TITLE: Color32 = Color32::from_rgb(90, 200, 220);
pub const NET_TITLE: Color32 = Color32::from_rgb(110, 150, 240);
pub const PROC_TITLE: Color32 = Color32::from_rgb(240, 150, 90);
pub const WIDGET_TITLE: Color32 = Color32::from_rgb(225, 140, 185);
/// Status colors.
pub const OK: Color32 = Color32::from_rgb(110, 200, 110);
pub const WARN: Color32 = Color32::from_rgb(230, 200, 70);
pub const BAD: Color32 = Color32::from_rgb(235, 80, 80);
/// Selected table row.
pub const SELECTION: Color32 = Color32::from_rgb(45, 55, 80);

/// Exchanges the colors of states and meters in everything drawn, for
/// `[appearance] palette = "colorblind"`.
#[derive(Default)]
pub struct ColorblindColors {
    pub enabled: bool,
}

impl egui::Plugin for ColorblindColors {
    fn debug_name(&self) -> &'static str {
        "colorblind colors"
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        if self.enabled {
            for clipped in &mut output.shapes {
                egui::epaint::shape_transform::adjust_colors(&mut clipped.shape, colorblind_safe);
            }
        }
    }
}

/// `color` as [`rigtop_core::palette`] has it, with its transparency.
fn colorblind_safe(color: &mut Color32) {
    let alpha = color.a();
    if alpha == 0 {
        return;
    }
    // Transparent colors are stored multiplied by their alpha.
    let opaque = |c: u8| (c as f32 * 255.0 / alpha as f32).round().min(255.0) as u8;
    let drawn = [color.r(), color.g(), color.b()].map(opaque);
    let safe = rigtop_core::palette::colorblind_safe(drawn);
    if safe != drawn {
        let [r, g, b] = safe.map(|c| (c as f32 * alpha as f32 / 255.0).round() as u8);
        *color = Color32::from_rgba_premultiplied(r, g, b, alpha);
    }
}

/// Green (low) -> yellow -> red (high), like btop's default gradient.
pub fn heat_color(ratio: f32) -> Color32 {
    let ratio = ratio.clamp(0.0, 1.0);
    let lerp = |a: u8, b: u8, t: f32| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    let (green, yellow, red) = ((80, 200, 80), (220, 200, 60), (230, 70, 70));
    let (from, to, t) = if ratio < 0.5 {
        (green, yellow, ratio * 2.0)
    } else {
        (yellow, red, (ratio - 0.5) * 2.0)
    };
    Color32::from_rgb(
        lerp(from.0, to.0, t),
        lerp(from.1, to.1, t),
        lerp(from.2, to.2, t),
    )
}

/// Light blue to purple, for download graphs.
pub fn rx_color(ratio: f32) -> Color32 {
    let t = ratio.clamp(0.0, 1.0);
    Color32::from_rgb((90.0 + 110.0 * t) as u8, (160.0 - 60.0 * t) as u8, 230)
}

/// Teal to pink, for upload graphs.
pub fn tx_color(ratio: f32) -> Color32 {
    let t = ratio.clamp(0.0, 1.0);
    Color32::from_rgb(
        (90.0 + 140.0 * t) as u8,
        (200.0 - 90.0 * t) as u8,
        (170.0 + 30.0 * t) as u8,
    )
}

/// Color for a percentage (0 green .. 100 red).
pub fn percent_color(percent: f32) -> Color32 {
    heat_color(percent / 100.0)
}

/// Color for a temperature: green below ~40 °C, red from ~85 °C.
pub fn temperature_color(celsius: f32) -> Color32 {
    heat_color((celsius - 40.0) / 45.0)
}

/// Distance between two samples of an area graph, in points: about 2, as a
/// whole number of physical pixels.
///
/// With a step that is not a whole number of pixels (2 points are 2.76
/// pixels at 138% zoom), every sample lands on a different part of a pixel
/// each time the graph moves on, and the mesh is rasterized differently:
/// narrow peaks grow and shrink, and slopes widen and narrow, on every
/// update.
pub fn graph_step(pixels_per_point: f32) -> f32 {
    const STEP: f32 = 2.0;
    (STEP * pixels_per_point).round().max(1.0) / pixels_per_point
}

/// Samples an area graph `width` points wide shows: what to ask
/// [`rigtop_core::view::History::graph`] for, so that a time span covers the
/// whole width.
pub fn graph_columns(width: f32, pixels_per_point: f32) -> usize {
    (width / graph_step(pixels_per_point)) as usize + 1
}

/// Filled area graph of `samples` (oldest first) scaled to `max`, newest at
/// the right edge. The fill is colored by height with `color`.
///
/// `inverted` draws the graph hanging from the top (upload under download).
pub fn area_graph(
    ui: &mut Ui,
    size: Vec2,
    samples: &[f64],
    max: f64,
    color: fn(f32) -> Color32,
    inverted: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    paint_area_graph(ui, rect, samples, max, color, inverted);
    response
}

/// Paints an area graph into `rect` (see [`area_graph`]).
pub fn paint_area_graph(
    ui: &Ui,
    rect: Rect,
    samples: &[f64],
    max: f64,
    color: fn(f32) -> Color32,
    inverted: bool,
) {
    let painter = ui.painter_at(rect);
    // Baseline so an idle graph still reads as a graph.
    let base_y = if inverted { rect.top() } else { rect.bottom() };
    painter.line_segment(
        [pos2(rect.left(), base_y), pos2(rect.right(), base_y)],
        Stroke::new(1.0, EMPTY),
    );
    if samples.len() < 2 || max <= 0.0 || rect.width() < 2.0 {
        return;
    }
    // One sample every `step` points, a whole number of pixels, with the
    // newest on a pixel boundary at the right; only as many as fit.
    let pixels_per_point = ui.pixels_per_point();
    let step = graph_step(pixels_per_point);
    let right = (rect.right() * pixels_per_point).floor() / pixels_per_point;
    let capacity = graph_columns(rect.width(), pixels_per_point);
    let visible = &samples[samples.len().saturating_sub(capacity)..];
    let x_of = |i: usize| right - (visible.len() - 1 - i) as f32 * step;
    let ratio_of = |v: f64| (v / max).clamp(0.0, 1.0) as f32;
    let y_of = |ratio: f32| {
        if inverted {
            rect.top() + ratio * rect.height()
        } else {
            rect.bottom() - ratio * rect.height()
        }
    };

    // A triangle strip between the curve and the base. Vertex colors make
    // the gradient: the base is the "low" color, the curve takes the color
    // of its own height.
    let mut mesh = Mesh::default();
    for (i, &value) in visible.iter().enumerate() {
        let ratio = ratio_of(value);
        let x = x_of(i);
        let base = mesh.vertices.len() as u32;
        mesh.vertices
            .push(vertex(pos2(x, base_y), color(0.0).gamma_multiply(0.6)));
        mesh.vertices
            .push(vertex(pos2(x, y_of(ratio)), color(ratio)));
        if i > 0 {
            mesh.add_triangle(base - 2, base - 1, base);
            mesh.add_triangle(base - 1, base, base + 1);
        }
    }
    painter.add(mesh);
}

fn vertex(pos: Pos2, color: Color32) -> Vertex {
    Vertex {
        pos,
        uv: WHITE_UV,
        color,
    }
}

/// Text on top of a graph, on a shade of the background so that it stays
/// readable where the graph is high.
pub fn text_over_graph(
    ui: &Ui,
    pos: Pos2,
    anchor: Align2,
    text: String,
    font: FontId,
    color: Color32,
) {
    let galley = ui.painter().layout_no_wrap(text, font, color);
    let rect = anchor.anchor_size(pos, galley.size());
    ui.painter()
        .rect_filled(rect, 2.0, BACKGROUND.gamma_multiply(0.7));
    ui.painter().galley(rect.min, galley, color);
}

/// A meter filled in one color (for amounts left, where full is good).
pub fn paint_solid_meter(ui: &Ui, rect: Rect, ratio: f32, color: Color32) {
    let painter = ui.painter_at(rect);
    let bar_height = (rect.height() * 0.6).clamp(3.0, 10.0);
    let bar = Rect::from_center_size(rect.center(), vec2(rect.width(), bar_height));
    let radius = bar_height / 2.0;
    painter.rect_filled(bar, radius, EMPTY);
    let fill_width = bar.width() * ratio.clamp(0.0, 1.0);
    if fill_width >= 0.5 {
        let fill = Rect::from_min_size(bar.min, vec2(fill_width.max(bar_height), bar_height));
        painter.rect_filled(fill, radius, color);
    }
}

/// Paints a horizontal meter: a rounded track with a smooth fill whose
/// color follows btop's gradient along the full length (green at the left,
/// red at the right end), so a fuller meter also reads "hotter".
pub fn paint_meter(ui: &Ui, rect: Rect, ratio: f32) {
    let painter = ui.painter_at(rect);
    let bar_height = (rect.height() * 0.6).clamp(3.0, 10.0);
    let bar = Rect::from_center_size(rect.center(), vec2(rect.width(), bar_height));
    let radius = bar_height / 2.0;
    painter.rect_filled(bar, radius, EMPTY);

    let ratio = ratio.clamp(0.0, 1.0);
    let fill_width = bar.width() * ratio;
    if fill_width < 0.5 {
        return;
    }
    // A strip of quads with per-vertex colors gives a smooth gradient. The
    // fill is drawn as a capsule: half-discs at both ends, gradient between.
    const SLICES: usize = 24;
    let mut mesh = Mesh::default();
    let left = bar.left() + radius.min(fill_width / 2.0);
    let right = (bar.left() + fill_width - radius).max(left);
    for i in 0..=SLICES {
        let t = i as f32 / SLICES as f32;
        let x = left + (right - left) * t;
        // Color by position along the whole meter, not just the filled part.
        let color = heat_color((x - bar.left()) / bar.width());
        let index = mesh.vertices.len() as u32;
        mesh.vertices.push(vertex(pos2(x, bar.top()), color));
        mesh.vertices.push(vertex(pos2(x, bar.bottom()), color));
        if i > 0 {
            mesh.add_triangle(index - 2, index - 1, index);
            mesh.add_triangle(index - 1, index, index + 1);
        }
    }
    painter.add(mesh);
    let cap_radius = radius.min(fill_width / 2.0);
    painter.circle_filled(pos2(left, bar.center().y), cap_radius, heat_color(0.0));
    painter.circle_filled(
        pos2(right, bar.center().y),
        cap_radius,
        heat_color((right - bar.left()) / bar.width()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchanges_the_colors_of_states() {
        let shown = |mut color: Color32| {
            colorblind_safe(&mut color);
            color
        };
        // The colors drawn here are the ones rigtop_core::palette looks for.
        for color in [OK, WARN, BAD, SPARE] {
            assert_ne!(shown(color), color);
        }
        for step in 0..=50 {
            let color = heat_color(step as f32 / 50.0);
            assert_ne!(shown(color), color, "{step}");
            // Also as the see-through fill of graphs.
            let faint = color.gamma_multiply(0.6);
            assert_ne!(shown(faint), faint, "{step}");
            assert_eq!(shown(faint).a(), faint.a());
        }
        for color in [TEXT, DIM, CPU_TITLE, MEM_TITLE, Color32::TRANSPARENT] {
            assert_eq!(shown(color), color);
        }
    }

    #[test]
    fn graph_samples_sit_on_whole_pixels() {
        // Whatever the zoom, the step is a whole number of pixels, near 2
        // points.
        for pixels_per_point in [1.0, 1.22, 1.38, 1.5, 1.63, 2.0, 2.07, 2.75, 0.4] {
            let pixels = graph_step(pixels_per_point) * pixels_per_point;
            assert!(pixels >= 1.0, "{pixels_per_point}: {pixels}");
            assert!(
                (pixels - pixels.round()).abs() < 1e-4,
                "{pixels_per_point}: {pixels}"
            );
            assert!((pixels - 2.0 * pixels_per_point).abs() <= 0.5 || pixels == 1.0);
        }
        // 2.76 pixels become 3: fewer samples fit than at 2 points each.
        assert_eq!(graph_columns(300.0, 1.0), 151);
        assert_eq!(graph_columns(300.0, 1.38), 139);
    }

    #[test]
    fn heat_gradient_endpoints() {
        assert_eq!(heat_color(0.0), Color32::from_rgb(80, 200, 80));
        assert_eq!(heat_color(1.0), Color32::from_rgb(230, 70, 70));
        assert_eq!(heat_color(2.0), heat_color(1.0));
    }
}
