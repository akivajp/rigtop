//! Contents of each panel. They read the latest snapshot from [`GuiState`]
//! and queue user actions (signals) as commands.

use std::time::{SystemTime, UNIX_EPOCH};

use egui::{Align, Color32, FontId, Layout, RichText, Sense, Ui, pos2, vec2};
use egui_extras::{Column, TableBuilder};
use rigtop_core::ProcessSignal;
use rigtop_core::format;
use rigtop_core::snapshot::{
    BtrfsFilesystem, CpuStats, GpuStats, NetworkStats, SmartDevice, Snapshot, ZfsPool,
    device_matches_disk,
};
use rigtop_core::view::{
    self, GpuRow, LHM_HINT, Severity, SortKey, is_virtual_interface, lhm_help, signal_name,
};
use rigtop_core::worker::Command;

use crate::app::{GuiState, Pane, ViewAction};
use crate::widgets::{self, BAD, DIM, OK, TEXT, WARN, percent_color, temperature_color};

/// Height of one text row in the custom-painted parts.
const ROW_HEIGHT: f32 = 16.0;
/// Per-core cell styles, richest first: (narrowest cell width, has a meter).
/// The grid uses the first one whose rows fit in the panel height.
const CORE_CELL_STYLES: [(f32, bool); 4] = [
    (150.0, true),
    (110.0, true),
    (70.0, false),
    // The tightest "C12 34%" cell, for many cores in a short, narrow panel.
    (56.0, false),
];
/// SMART results older than this are flagged as stale.
const SMART_STALE_SECS: u64 = 3600;
/// Scrubs older than this are flagged (a monthly scrub is the common advice).
const SCRUB_STALE_SECS: u64 = 35 * 86_400;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn dim(text: impl Into<String>) -> RichText {
    RichText::new(text).color(DIM)
}

fn colored(text: impl Into<String>, color: Color32) -> RichText {
    RichText::new(text).color(color)
}

/// Extra information on the right of a panel title.
pub fn title_extras(ui: &mut Ui, pane: Pane, state: &mut GuiState) {
    let Some(snapshot) = &state.snapshot else {
        return;
    };
    match pane {
        Pane::Cpu => {
            let host = &snapshot.host;
            let uptime = format!("up {}", format::duration(host.uptime_secs));
            let hostname = host.hostname.clone();
            let reboot = host.reboot_required.clone();
            let rtt = rigtop_core::view::link_rtt_text(snapshot);
            let version = rigtop_core::view::version_note(snapshot)
                .map(|note| (note, rigtop_core::view::version_hint(snapshot)));
            // Remote hosts with an older rigtop can be updated from here.
            let updatable =
                state.remote && rigtop_core::update::agent_is_older(&snapshot.host.rigtop_version);
            let title_end = ui.cursor().left();
            let controls_start = ui
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(dim(uptime));
                    if let Some((text, slow)) = &rtt {
                        let text = if *slow {
                            colored(text, WARN)
                        } else {
                            dim(text)
                        };
                        ui.label(text)
                            .on_hover_text(rigtop_core::view::LINK_RTT_HINT);
                    }
                    if let Some(reason) = &reboot {
                        ui.label(colored(rigtop_core::view::REBOOT_NOTE, WARN))
                            .on_hover_text(rigtop_core::view::reboot_hint(reason));
                    }
                    ui.label(colored(hostname, TEXT));
                    if let Some(offline) = state.offline_note() {
                        ui.label(colored(offline, BAD));
                    }
                    if let Some((note, hint)) = version {
                        if updatable {
                            let button =
                                egui::Button::new(colored(format!("{note} · update…"), WARN))
                                    .frame(false);
                            if ui.add(button).on_hover_text(hint).clicked() {
                                state.view_actions.push(ViewAction::UpdateAgent);
                            }
                        } else {
                            ui.label(colored(note, WARN)).on_hover_text(hint);
                        }
                    }
                    ui.add_space(12.0);
                    view_controls(ui, state);
                    ui.min_rect().left()
                })
                .inner;
            // Clock in the middle of the title bar, like btop, when the
            // title and the controls leave room for it.
            let font = FontId::monospace(14.0);
            let half = ui.fonts_mut(|f| f.glyph_width(&font, '0')) * 4.0 + 6.0;
            let rect = ui.max_rect();
            if rect.center().x - half > title_end && rect.center().x + half < controls_start {
                let clock = jiff::ZonedDateTime::now().strftime("%H:%M:%S").to_string();
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    clock,
                    font,
                    TEXT,
                );
            }
        }
        Pane::Memory => {
            let total = snapshot.memory.total_bytes;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(dim(format!("total {}", format::bytes(total))));
                if let Some(ecc) = snapshot.memory.ecc {
                    let (note, severity) = view::memory_ecc_note(ecc);
                    ui.label(match severity {
                        Some(Severity::Critical) => colored(note, BAD),
                        Some(Severity::Warning) => colored(note, WARN),
                        None => dim(note),
                    })
                    .on_hover_text("ECC errors of the system memory since boot (EDAC)");
                }
            });
        }
        Pane::Network => network_title(ui, state),
        Pane::Processes => {
            let total = snapshot.process_count;
            let count = if state.shows_groups() {
                let groups = state.process_groups();
                let shown: usize = groups.iter().map(|g| g.usage.processes).sum();
                format!("{} programs, {shown} of {total}", groups.len())
            } else {
                // Including those folded away.
                let rows = state.process_rows();
                let shown: usize = rows.iter().map(|r| r.usage.processes).sum();
                format!("{shown} of {total}")
            };
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(dim(count));
            });
        }
        Pane::Gpu | Pane::Storage => {}
    }
}

/// Zoom buttons and layout reset (right-to-left layout: drawn right first).
fn view_controls(ui: &mut Ui, state: &mut GuiState) {
    let small = |text: &str| egui::Button::new(RichText::new(text).color(DIM)).frame(false);
    if ui
        .add(small("reset layout"))
        .on_hover_text("restore the default panel layout")
        .clicked()
    {
        state.view_actions.push(ViewAction::ResetLayout);
    }
    panels_menu(ui, state);
    if ui
        .add(small(&format!("graph {}", state.graph_span.label())))
        .on_hover_text(
            "time the graphs cover: fit to the width (one sample per pixel), \
             or the last 1, 5, 15 minutes, 1, 6 or 24 hours; click for the next",
        )
        .clicked()
    {
        state.view_actions.push(ViewAction::NextGraphSpan);
    }
    if state.show_zoom {
        crate::overview::zoom_controls(ui, state.zoom, &mut state.view_actions);
        // Without a tab bar (a single host), the hosts window opens here.
        crate::overview::config_button(ui, state.config_path.as_deref(), &mut state.view_actions);
        crate::overview::hosts_button(ui, &mut state.view_actions);
        if let Some(visible) = state.widgets_visible {
            crate::overview::widgets_button(ui, visible, &mut state.view_actions);
        }
        crate::alert_log::button(ui, state.alerts_unread, &mut state.view_actions);
        crate::update_dialog::release_button(ui, state.release.as_ref(), &mut state.view_actions);
    }
}

/// "panels…": shows or hides each panel but the CPU one (which holds these
/// controls); the others take the room of a hidden one.
fn panels_menu(ui: &mut Ui, state: &mut GuiState) {
    // Stays open while ticking boxes, so several panels can be switched.
    let config = egui::containers::menu::MenuConfig::new()
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    egui::containers::menu::MenuButton::from_button(egui::Button::new(dim("panels…")).frame(false))
        .config(config)
        .ui(ui, |ui| {
            for pane in Pane::ALL.into_iter().filter(|p| *p != Pane::Cpu) {
                let mut shown = !state.hidden_panes.contains(&pane);
                if ui
                    .checkbox(&mut shown, colored(pane.name(), pane.color()))
                    .changed()
                {
                    state.view_actions.push(ViewAction::TogglePane(pane));
                }
            }
            // The widget column, when there are widgets (as the "widgets" button).
            if let Some(visible) = state.widgets_visible {
                ui.separator();
                let mut shown = visible;
                if ui.checkbox(&mut shown, "Widgets").changed() {
                    state.view_actions.push(ViewAction::ToggleWidgets);
                }
            }
        })
        .0
        .on_hover_text("show or hide panels; \"reset layout\" shows them all again");
}

/// Draws the body of a panel.
pub fn pane_contents(ui: &mut Ui, pane: Pane, state: &mut GuiState) {
    if state.snapshot.is_none() {
        return;
    }
    match pane {
        Pane::Cpu => {
            let requests = cpu(ui, state);
            if requests.lhm_setup {
                state.lhm_setup.open();
            }
            if requests.edit_sensors {
                state.view_actions.push(ViewAction::EditSensors);
            }
        }
        Pane::Memory => memory(ui, state),
        Pane::Gpu => gpus(ui, state),
        Pane::Storage => storage(ui, state),
        Pane::Network => network(ui, state),
        Pane::Processes => processes(ui, state),
    }
}

// ---------------------------------------------------------------- CPU

/// What the buttons of the CPU panel asked for.
#[derive(Debug, Default)]
struct CpuRequests {
    /// The LibreHardwareMonitor setup (Windows).
    lhm_setup: bool,
    /// The window for naming and hiding sensors.
    edit_sensors: bool,
}

fn cpu(ui: &mut Ui, state: &GuiState) -> CpuRequests {
    let Some(snapshot) = &state.snapshot else {
        return CpuRequests::default();
    };
    let cpu = &snapshot.cpu;
    let area = ui.available_rect_before_wrap();
    let graph_width = (area.width() * 0.38).max(120.0);
    // Two label rows (load and temperatures, power and fans) that wrap on a
    // narrow panel: reserve as many lines as they need, estimated from
    // their length, so the last one is not cut off.
    let info_width = (area.width() - graph_width - 12.0).max(1.0);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let glyph = ui.fonts_mut(|f| f.glyph_width(&font, '0')).max(1.0);
    let lines = |chars: usize| (chars as f32 * glyph / info_width).ceil().max(1.0);
    let fans = snapshot.sensors.iter().map(|c| c.fans.len()).sum::<usize>();
    let first = 20 + cpu.temperatures.len() * 11;
    let second = 32
        + rigtop_core::view::cpu_clock_text(cpu).map_or(0, |clock| clock.len() + 8)
        + fans * 15
        + if snapshot.power.battery.is_some() {
            16
        } else {
            0
        }
        + snapshot
            .ups
            .iter()
            .map(|ups| ups.label().len() + ups.summary().len() + 4)
            .sum::<usize>();
    let info_height = (lines(first) + lines(second)) * (ROW_HEIGHT + 3.0) + 4.0;
    let graph_rect = egui::Rect::from_min_size(area.min, vec2(graph_width, area.height()));
    let grid_rect = egui::Rect::from_min_max(
        pos2(graph_rect.right() + 12.0, area.top()),
        pos2(area.right(), area.bottom() - info_height),
    );
    ui.allocate_rect(area, Sense::hover());

    // Total usage graph with the current value and model on top.
    let samples = state.history.cpu.graph(
        widgets::graph_columns(graph_width, ui.pixels_per_point()),
        state.graph_span,
        state.interval,
    );
    widgets::paint_area_graph(ui, graph_rect, &samples, 100.0, widgets::heat_color, false);
    widgets::text_over_graph(
        ui,
        graph_rect.left_top(),
        egui::Align2::LEFT_TOP,
        format!("{:.0}%", cpu.total_percent),
        FontId::monospace(13.0),
        percent_color(cpu.total_percent),
    );
    // The model gets the rest of the graph's width, cut to fit, so it never
    // runs into the core grid of a narrow panel.
    let model_font = FontId::monospace(12.0);
    let glyph = ui.fonts_mut(|f| f.glyph_width(&model_font, 'M')).max(1.0);
    let model_chars = ((graph_width - 52.0) / glyph).floor().max(0.0) as usize;
    widgets::text_over_graph(
        ui,
        graph_rect.left_top() + vec2(48.0, 0.0),
        egui::Align2::LEFT_TOP,
        format::truncate(&cpu.model, model_chars),
        model_font,
        DIM,
    );

    let grid_height = core_grid(ui, grid_rect, cpu);

    // Load and power go right under the grid, so spare height ends up at
    // the bottom rather than as a gap in the middle.
    let info_rect = egui::Rect::from_min_max(
        pos2(grid_rect.left(), grid_rect.top() + grid_height + 6.0),
        area.max,
    );
    let mut info = ui.new_child(egui::UiBuilder::new().max_rect(info_rect));
    cpu_info(&mut info, state, snapshot)
}

/// Layout of the per-core grid in a `width` x `height` area.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CoreGrid {
    columns: usize,
    rows: usize,
    cell_width: f32,
    meters: bool,
}

/// Chooses the richest cell style whose rows fit in the height, using as
/// few columns as the height allows so that meters stay long; `None` when
/// even the compact style does not fit.
fn core_grid_layout(cores: usize, width: f32, height: f32) -> Option<CoreGrid> {
    let max_rows = (height / ROW_HEIGHT).floor().max(1.0) as usize;
    let layout = |(min_width, meters): (f32, bool)| {
        let max_columns = (width / min_width).floor().max(1.0) as usize;
        let columns = cores.div_ceil(max_rows).clamp(1, max_columns);
        let rows = cores.div_ceil(columns);
        CoreGrid {
            columns,
            rows,
            cell_width: width / columns as f32,
            meters,
        }
    };
    CORE_CELL_STYLES
        .into_iter()
        .map(layout)
        .find(|grid| grid.rows <= max_rows)
}

/// A vertical bar per core, for many cores in little room; the pointer
/// tells which core is which.
fn core_bars(ui: &Ui, rect: egui::Rect, cpu: &CpuStats) {
    let painter = ui.painter_at(rect);
    let step = rect.width() / cpu.per_core_percent.len() as f32;
    let gap = if step >= 4.0 { 2.0 } else { 0.0 };
    for (index, &usage) in cpu.per_core_percent.iter().enumerate() {
        let left = rect.left() + index as f32 * step;
        let track = egui::Rect::from_min_max(
            pos2(left, rect.top()),
            pos2(left + step - gap, rect.bottom()),
        );
        painter.rect_filled(track, 1.0, widgets::EMPTY);
        let height = (track.height() * (usage / 100.0).clamp(0.0, 1.0)).max(1.0);
        let bar = track.with_min_y(track.bottom() - height);
        painter.rect_filled(bar, 1.0, percent_color(usage));
    }
    ui.interact(rect, ui.scope_id().with("core_bars"), Sense::hover())
        .on_hover_ui_at_pointer(|ui| {
            let Some(pointer) = ui.ctx().pointer_hover_pos() else {
                return;
            };
            let index = ((pointer.x - rect.left()) / step).max(0.0) as usize;
            if let Some(usage) = cpu.per_core_percent.get(index) {
                let mut text = format!("C{index} {usage:.0}%");
                if let Some(celsius) = cpu.per_core_celsius.get(index).copied().flatten() {
                    text.push_str(&format!(" {celsius:.0}°C"));
                }
                if let Some(mhz) = cpu.per_core_mhz.get(index) {
                    text.push_str(&format!(" {:.1}GHz", *mhz as f64 / 1000.0));
                }
                ui.label(text);
            }
        });
}

/// Per-core meters, column-major like btop, with the core's temperature
/// (when the CPU has per-core sensors) and frequency on wide cells.
/// Returns the height used.
fn core_grid(ui: &Ui, rect: egui::Rect, cpu: &CpuStats) -> f32 {
    let (cores, mhz, temps) = (
        &cpu.per_core_percent,
        &cpu.per_core_mhz,
        &cpu.per_core_celsius,
    );
    if cores.is_empty() || rect.width() < 60.0 || rect.height() < ROW_HEIGHT {
        return 0.0;
    }
    let Some(grid) = core_grid_layout(cores.len(), rect.width(), rect.height()) else {
        core_bars(ui, rect, cpu);
        return rect.height();
    };
    let painter = ui.painter_at(rect);
    let font = FontId::monospace(12.0);
    // The temperature comes before the frequency when space is short.
    let show_temp = grid.meters && grid.cell_width > 180.0 && temps.iter().any(Option::is_some);
    let temp_width = if show_temp { 44.0 } else { 0.0 };
    let show_freq = grid.meters && grid.cell_width > 230.0 + temp_width && !mhz.is_empty();
    for (index, &usage) in cores.iter().enumerate() {
        let (col, row) = (index / grid.rows, index % grid.rows);
        let x = rect.left() + col as f32 * grid.cell_width;
        let y = rect.top() + row as f32 * ROW_HEIGHT;
        painter.text(
            pos2(x, y),
            egui::Align2::LEFT_TOP,
            format!("C{index}"),
            font.clone(),
            DIM,
        );
        let percent = format!("{usage:.0}%");
        if !grid.meters {
            // Compact cell: "C12  34%".
            painter.text(
                pos2(x + grid.cell_width - 8.0, y),
                egui::Align2::RIGHT_TOP,
                percent,
                font.clone(),
                percent_color(usage),
            );
            continue;
        }
        let value_width = if show_freq { 92.0 } else { 44.0 } + temp_width;
        let meter_rect = egui::Rect::from_min_max(
            pos2(x + 34.0, y + 2.0),
            pos2(
                x + grid.cell_width - value_width - 8.0,
                y + ROW_HEIGHT - 2.0,
            ),
        );
        widgets::paint_meter(ui, meter_rect, usage / 100.0);
        painter.text(
            pos2(meter_rect.right() + 40.0, y),
            egui::Align2::RIGHT_TOP,
            percent,
            font.clone(),
            percent_color(usage),
        );
        if let Some(celsius) = temps.get(index).copied().flatten().filter(|_| show_temp) {
            painter.text(
                pos2(meter_rect.right() + 40.0 + temp_width, y),
                egui::Align2::RIGHT_TOP,
                format!("{celsius:.0}°C"),
                font.clone(),
                temperature_color(celsius),
            );
        }
        if show_freq {
            let ghz = mhz.get(index).copied().unwrap_or(0) as f64 / 1000.0;
            painter.text(
                pos2(meter_rect.right() + 88.0 + temp_width, y),
                egui::Align2::RIGHT_TOP,
                format!("{ghz:.1}GHz"),
                font.clone(),
                DIM,
            );
        }
    }
    (grid.rows as f32 * ROW_HEIGHT).min(rect.height())
}

/// Load, temperatures, power and fans under the core grid.
fn cpu_info(ui: &mut Ui, state: &GuiState, snapshot: &Snapshot) -> CpuRequests {
    let mut requests = CpuRequests::default();
    let cpu = &snapshot.cpu;
    let config = &state.config;
    ui.horizontal_wrapped(|ui| {
        if let Some(load) = cpu.load_average {
            ui.label(dim("Load"));
            ui.label(format!("{:.2} {:.2} {:.2}", load[0], load[1], load[2]));
        }
        if let Some(pressure) = &snapshot.pressure {
            // Only resources tasks waited for, to keep the line short.
            let stalls = rigtop_core::view::pressure_items(pressure, &config.alerts);
            if !stalls.is_empty() {
                let details = rigtop_core::view::pressure_details(pressure);
                ui.label(dim(format!(" {}", rigtop_core::view::PRESSURE_LABEL)))
                    .on_hover_text(&details);
                for item in stalls {
                    ui.label(dim(item.name)).on_hover_text(&details);
                    let value = if item.warn {
                        RichText::new(item.value).color(WARN)
                    } else {
                        RichText::new(item.value)
                    };
                    ui.label(value).on_hover_text(&details);
                }
            }
        }
        // CPU sensors, plus other sensors once the user has named them.
        let named = snapshot
            .sensors
            .iter()
            .flat_map(|chip| chip.temperatures.iter())
            .filter(|t| {
                config.label_for(&t.key).is_some()
                    && !cpu.temperatures.iter().any(|c| c.key == t.key)
            });
        for temp in cpu.temperatures.iter().chain(named) {
            if config.is_hidden(&temp.key) {
                continue;
            }
            if sensor_name(
                ui,
                &format!(" {}", config.temperature_label(temp)),
                &temp.key,
            ) {
                requests.edit_sensors = true;
            }
            ui.label(colored(
                format!("{:.0}°C", temp.celsius),
                temperature_color(temp.celsius),
            ));
        }
        if let Some(error) = &snapshot.lhm_error {
            ui.label(colored(LHM_HINT, WARN))
                .on_hover_text(lhm_help(error));
            // Setting up is possible only on this machine.
            if state.is_local && ui.small_button("set up…").clicked() {
                requests.lhm_setup = true;
            }
        }
        if crate::sensors_dialog::has_sensors(snapshot)
            && ui
                .add(egui::Button::new(dim("sensors…")).frame(false))
                .on_hover_text("name or hide temperature and fan sensors")
                .clicked()
        {
            requests.edit_sensors = true;
        }
    });
    ui.horizontal_wrapped(|ui| {
        // Average / fastest core; the core grid shows each one when it has room.
        if let Some(clock) = view::cpu_clock_text(cpu) {
            ui.label(dim("Clock")).on_hover_text(view::CPU_CLOCK_HINT);
            ui.label(clock).on_hover_text(view::CPU_CLOCK_HINT);
            ui.label(" ");
        }
        let power = &snapshot.power;
        let watts = |w: Option<f32>| w.map_or("--".to_owned(), |w| format!("{w:.0}W"));
        // Without RAPL, an AMD APU's SoC power stands in for the CPU.
        let (cpu_label, cpu_w) = power.cpu_or_soc_w();
        ui.label(dim(format!("Power {cpu_label}")));
        ui.label(watts(cpu_w));
        ui.label(dim("GPU"));
        ui.label(watts(power.gpus_w));
        ui.label(dim("Σ"));
        ui.label(colored(watts(power.total_w), TEXT).strong());
        if let Some(battery) = &power.battery {
            ui.label(dim("   Bat")).on_hover_text(battery.details());
            ui.label(battery.summary()).on_hover_text(battery.details());
            if let Some(note) = battery.health_note() {
                ui.label(colored(note, WARN))
                    .on_hover_text(battery.details());
            }
        }
        for ups in &snapshot.ups {
            ui.label(dim(format!("   {}", ups.label())))
                .on_hover_text(ups.details());
            ui.label(ups_text(ups)).on_hover_text(ups.details());
        }
        let fans: Vec<_> = snapshot
            .sensors
            .iter()
            .flat_map(|chip| chip.fans.iter())
            .filter(|f| {
                !config.is_hidden(&f.key) && (f.rpm > 0 || config.label_for(&f.key).is_some())
            })
            .collect();
        if !fans.is_empty() {
            ui.label(dim("   Fans"));
            for fan in fans {
                if sensor_name(ui, config.fan_label(fan), &fan.key) {
                    requests.edit_sensors = true;
                }
                ui.label(format!("{} rpm", fan.rpm));
            }
        }
    });
    requests
}

/// A sensor's name; clicking it opens the sensor editor (returns true).
fn sensor_name(ui: &mut Ui, name: &str, key: &str) -> bool {
    let response = ui
        .add(egui::Label::new(dim(name)).sense(Sense::click()))
        .on_hover_text(format!("{key}\nclick to name or hide sensors"));
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.clicked()
}

// ---------------------------------------------------------------- memory

fn memory(ui: &mut Ui, state: &GuiState) {
    let Some(snapshot) = &state.snapshot else {
        return;
    };
    let memory = &snapshot.memory;
    let total = memory.total_bytes.max(1) as f32;
    let mut rows: Vec<(&str, u64, f32)> = vec![
        ("Used", memory.used_bytes, memory.used_bytes as f32 / total),
        (
            "Avail",
            memory.available_bytes,
            memory.available_bytes as f32 / total,
        ),
    ];
    if let Some(cached) = memory.cached_bytes {
        rows.push(("Cached", cached, cached as f32 / total));
    }
    // ZFS's read cache, which the kernel counts as used.
    if let Some(arc) = memory.zfs_arc_bytes.filter(|b| *b > 0) {
        rows.push(("ARC", arc, arc as f32 / total));
    }
    rows.push(("Free", memory.free_bytes, memory.free_bytes as f32 / total));
    if memory.swap_total_bytes > 0 {
        let swap = memory.swap_total_bytes as f32;
        rows.push((
            "Swap",
            memory.swap_used_bytes,
            memory.swap_used_bytes as f32 / swap,
        ));
    }
    // A short panel leaves out rows instead of cutting the last one in
    // half: Free first, then Cached (Avail tells more), ARC, then Swap.
    let spacing = ui.spacing().item_spacing.y;
    let row = ui.text_style_height(&egui::TextStyle::Body).max(ROW_HEIGHT) + spacing;
    let fit = (((ui.available_height() + spacing) / row).floor() as usize).max(1);
    for label in ["Free", "Cached", "ARC", "Swap", "Avail"] {
        if rows.len() <= fit {
            break;
        }
        rows.retain(|(name, _, _)| *name != label);
    }
    for (label, bytes, ratio) in rows {
        labeled_meter(
            ui,
            label,
            ratio,
            &format!("{:>6} {:>4.0}%", format::bytes(bytes), ratio * 100.0),
            // More is not worse for what is free or can be freed: one calm
            // color instead of green to red.
            (!matches!(label, "Used" | "Swap")).then_some(widgets::SPARE),
        );
    }
}

/// A UPS's summary (`100% 73W`, `on battery 72% 25m`) in the color of its
/// state.
pub fn ups_text(ups: &rigtop_core::snapshot::UpsStats) -> RichText {
    let text = ups.summary();
    match rigtop_core::view::ups_severity(ups) {
        Some(rigtop_core::view::Severity::Critical) => colored(text, widgets::BAD),
        Some(rigtop_core::view::Severity::Warning) => colored(text, WARN),
        None => RichText::new(text),
    }
}

/// "Label  ■■■■■■■■  value" on one row, in `color` or from green to red.
fn labeled_meter(ui: &mut Ui, label: &str, ratio: f32, value: &str, color: Option<Color32>) {
    ui.horizontal(|ui| {
        ui.add_sized([56.0, ROW_HEIGHT], egui::Label::new(dim(label)));
        // Room for the whole value text; the meter takes what is left.
        let font = egui::TextStyle::Body.resolve(ui.style());
        let glyph = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let value_width = (value.chars().count() as f32 * glyph + 12.0).max(110.0);
        let width = (ui.available_width() - value_width).max(20.0);
        let (rect, _) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
        match color {
            Some(color) => widgets::paint_solid_meter(ui, rect, ratio, color),
            None => widgets::paint_meter(ui, rect, ratio),
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(value));
    });
}

// ---------------------------------------------------------------- GPU

/// "GPU2 ■■■■ 12% 1.5G/2.0G 46°C" on one line; the name on hover.
fn compact_gpu_row(ui: &mut Ui, gpu: &GpuStats) {
    let mut value = format::percent(gpu.utilization_percent);
    if let (Some(used), Some(total)) = (gpu.memory_used_bytes, gpu.memory_total_bytes) {
        value.push_str(&format!(
            " {}/{}",
            format::bytes(used),
            format::bytes(total)
        ));
    }
    if let Some(t) = gpu.temperature_c {
        value.push_str(&format!(" {t:.0}°C"));
    }
    let util = gpu.utilization_percent.unwrap_or(0.0);
    ui.horizontal(|ui| {
        ui.add_sized(
            [56.0, ROW_HEIGHT],
            egui::Label::new(colored(format!("GPU{}", gpu.index), widgets::GPU_TITLE)),
        )
        .on_hover_text(&gpu.name);
        let value_width = 190.0;
        let width = (ui.available_width() - value_width).max(20.0);
        let (rect, _) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
        widgets::paint_meter(ui, rect, util / 100.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(value));
    });
}

fn gpus(ui: &mut Ui, state: &GuiState) {
    let Some(snapshot) = &state.snapshot else {
        return;
    };
    if snapshot.gpus.is_empty() {
        ui.label(dim("no GPU found"));
        return;
    }
    // An integrated GPU next to a discrete one gets one line (or none, as
    // configured); the others share the rest of the panel.
    let gpus = view::panel_gpus(snapshot, state.config.gpu.integrated);
    let compact = gpus
        .iter()
        .filter(|(_, _, r)| *r == GpuRow::Compact)
        .count();
    let full = gpus.len() - compact;
    let compact_height = compact as f32 * (ROW_HEIGHT + 4.0);
    // A name row, utilization and VRAM per GPU; with less room VRAM joins
    // the utilization row, and with even less (three GPUs in a short panel)
    // each GPU gets one line, as on overview cards.
    let rows_fit = |rows: f32| {
        ui.available_height() - compact_height >= full as f32 * (rows * (ROW_HEIGHT + 3.0) + 4.0)
    };
    let vram_row = rows_fit(3.0);
    if !vram_row && !rows_fit(2.0) {
        for (_, gpu, _) in &gpus {
            compact_gpu_row(ui, gpu);
        }
        return;
    }
    let per_gpu =
        ((ui.available_height() - compact_height) / full.max(1) as f32).max(ROW_HEIGHT * 2.0);
    for (i, gpu, row) in gpus {
        if row == GpuRow::Compact {
            compact_gpu_row(ui, gpu);
            continue;
        }
        let top = ui.cursor().top();
        // Wraps on narrow panels instead of cutting off power and clocks.
        ui.horizontal_wrapped(|ui| {
            ui.label(colored(gpu.index.to_string(), widgets::GPU_TITLE));
            let name = ui.label(gpu.name.trim_start_matches("NVIDIA "));
            if let Some(link) = &gpu.pcie {
                name.on_hover_text(view::pcie_text(link));
            }
            if let Some(t) = gpu.temperature_c {
                ui.label(colored(format!("{t:.0}°C"), temperature_color(t)));
            }
            for (label, celsius, hot, hint) in [
                (
                    "mem",
                    gpu.memory_temperature_c,
                    view::GPU_MEMORY_HOT_CELSIUS,
                    "Memory (VRAM junction) temperature",
                ),
                (
                    "hot",
                    gpu.hotspot_temperature_c,
                    view::GPU_HOTSPOT_HOT_CELSIUS,
                    "Hotspot: the hottest point on the GPU die",
                ),
            ] {
                if let Some(t) = celsius {
                    ui.label(dim(label)).on_hover_text(hint);
                    ui.label(colored(
                        format!("{t:.0}°C"),
                        widgets::heat_color(view::heat_ratio(t, hot)),
                    ))
                    .on_hover_text(hint);
                }
            }
            if let Some(w) = gpu.power_w {
                let limit = gpu
                    .power_limit_w
                    .map_or(String::new(), |l| format!("/{l:.0}"));
                ui.label(dim(format!("{w:.0}{limit}W")));
            }
            if let Some(fan) = gpu.fan_percent {
                ui.label(dim(format!("fan {fan:.0}%")));
            }
            if let Some(clock) = gpu.clock_mhz {
                ui.label(dim(format!("{clock}MHz")));
            }
            for (note, severity) in view::gpu_notes(gpu) {
                ui.label(match severity {
                    Some(Severity::Critical) => colored(note, BAD),
                    Some(Severity::Warning) => colored(note, WARN),
                    None => dim(note),
                });
            }
        });
        let util = gpu.utilization_percent.unwrap_or(0.0);
        let vram = gpu
            .memory_used_bytes
            .zip(gpu.memory_total_bytes)
            .filter(|_| !vram_row)
            .map_or(String::new(), |(used, total)| {
                format!(" {}/{}", format::bytes(used), format::bytes(total))
            });
        labeled_meter(
            ui,
            "util",
            util / 100.0,
            &format!(" {}{vram}", format::percent(gpu.utilization_percent)),
            None,
        );
        if let (Some(used), Some(total), true) =
            (gpu.memory_used_bytes, gpu.memory_total_bytes, vram_row)
        {
            let ratio = used as f32 / total.max(1) as f32;
            labeled_meter(
                ui,
                "vram",
                ratio,
                &format!("{}/{}", format::bytes(used), format::bytes(total)),
                None,
            );
        }
        // Utilization history fills the rest of this GPU's share.
        let used = ui.cursor().top() - top;
        let graph_height = (per_gpu - used - 6.0).max(0.0);
        if graph_height >= 12.0 {
            let width = ui.available_width();
            let columns = widgets::graph_columns(width, ui.pixels_per_point());
            let samples = state
                .history
                .gpus
                .get(i)
                .map(|h| h.graph(columns, state.graph_span, state.interval))
                .unwrap_or_default();
            widgets::area_graph(
                ui,
                vec2(width, graph_height),
                &samples,
                100.0,
                widgets::heat_color,
                false,
            );
        }
        ui.add_space(4.0);
    }
}

// ---------------------------------------------------------------- storage

fn storage(ui: &mut Ui, state: &GuiState) {
    let Some(snapshot) = &state.snapshot else {
        return;
    };
    let now = now_secs();
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            for fs in &snapshot.filesystems {
                let mount = fs.mount_points.first().cloned().unwrap_or_default();
                let extra = fs.mount_points.len().saturating_sub(1);
                let label = if extra > 0 {
                    format!("{mount} +{extra}")
                } else {
                    mount
                };
                let used = fs.total_bytes.saturating_sub(fs.available_bytes);
                let ratio = used as f32 / fs.total_bytes.max(1) as f32;
                ui.horizontal(|ui| {
                    ui.add_sized([110.0, ROW_HEIGHT], egui::Label::new(label).truncate())
                        .on_hover_text(format!(
                            "{} ({})\n{}",
                            fs.device,
                            fs.fs_type,
                            fs.mount_points.join("\n")
                        ));
                    let value_width = 190.0;
                    let width = (ui.available_width() - value_width).clamp(20.0, 220.0);
                    let (rect, _) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
                    widgets::paint_meter(ui, rect, ratio);
                    ui.label(colored(
                        format!("{:>3.0}%", ratio * 100.0),
                        percent_color(ratio * 100.0),
                    ));
                    ui.label(dim(format!(
                        "{} free/{}",
                        format::bytes(fs.available_bytes),
                        format::bytes(fs.total_bytes)
                    )));
                });
            }
            for disk in &snapshot.disks {
                // Wraps on narrow panels so SMART details move to a second
                // line instead of being cut off.
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized([70.0, ROW_HEIGHT], egui::Label::new(&disk.name));
                    ui.label(dim("R"));
                    ui.label(format!("{:>8}", format::rate(disk.read_bytes_per_sec)));
                    ui.label(dim("W"));
                    ui.label(format!("{:>8}", format::rate(disk.write_bytes_per_sec)));
                    if let Some(busy) = disk.busy_percent {
                        ui.label(colored(format!("{busy:>3.0}%"), percent_color(busy)));
                        // Blank while idle, so the columns stay aligned.
                        let latency = disk.latency_ms.map(format::latency).unwrap_or_default();
                        let color = match disk
                            .latency_ms
                            .and_then(rigtop_core::view::latency_severity)
                        {
                            Some(rigtop_core::view::Severity::Critical) => BAD,
                            Some(rigtop_core::view::Severity::Warning) => WARN,
                            None => DIM,
                        };
                        ui.label(colored(format!("{latency:>5}"), color))
                            .on_hover_text("average time per request");
                    }
                    if let Some(t) = disk.temperature_c {
                        ui.label(colored(format!("{t:.0}°C"), temperature_color(t)));
                    }
                    if let Some(smart) = snapshot
                        .smart
                        .iter()
                        .find(|s| device_matches_disk(&s.device, &disk.name))
                    {
                        smart_labels(ui, smart, now);
                    }
                });
            }
            // SMART results without a listed block device (RAID controller pass-through).
            for smart in snapshot.smart.iter().filter(|s| {
                !snapshot
                    .disks
                    .iter()
                    .any(|d| device_matches_disk(&s.device, &d.name))
            }) {
                ui.horizontal(|ui| {
                    let label = ui.add_sized([70.0, ROW_HEIGHT], egui::Label::new(&smart.device));
                    if !smart.model.is_empty() {
                        label.on_hover_text(&smart.model);
                    }
                    // No disk row shows this drive's temperature, so show it here.
                    if let Some(t) = smart.temperature_c {
                        ui.label(colored(format!("{t:.0}°C"), temperature_color(t)));
                    }
                    smart_labels(ui, smart, now);
                });
            }
            for fs in &snapshot.raid.btrfs {
                btrfs_rows(ui, fs, now);
            }
            for md in &snapshot.raid.md {
                ui.horizontal(|ui| {
                    ui.label(colored(&md.name, widgets::STORAGE_TITLE));
                    ui.label(&md.level);
                    if let (Some(expected), Some(working)) =
                        (md.expected_devices, md.working_devices)
                    {
                        ui.label(dim(format!("[{working}/{expected}]")));
                    }
                    if !md.active {
                        ui.label(colored("inactive", WARN));
                    } else if md.is_degraded() {
                        ui.label(colored("DEGRADED", BAD).strong());
                    } else {
                        ui.label(colored("ok", OK));
                    }
                    if let Some(sync) = &md.sync {
                        ui.label(colored(
                            format!("{} {:.1}%", sync.action, sync.percent),
                            WARN,
                        ));
                        if let Some(minutes) = sync.finish_minutes {
                            let eta = format::hours_minutes((minutes * 60.0) as u64);
                            ui.label(dim(format!("eta {eta}")));
                        }
                    }
                });
            }
            for pool in &snapshot.raid.zfs {
                zfs_pool(ui, pool);
            }
        });
}

/// A ZFS pool: layout, health and space, then its troubled devices, data
/// errors and last scrub; the name's tooltip lists every device.
fn zfs_pool(ui: &mut Ui, pool: &ZfsPool) {
    ui.horizontal_wrapped(|ui| {
        let name = ui.label(colored(&pool.name, widgets::STORAGE_TITLE));
        if !pool.devices.is_empty() {
            name.on_hover_text(zfs_devices_text(pool));
        }
        ui.label("zfs");
        if let Some(layout) = pool.layout() {
            ui.label(layout);
        }
        zfs_state(ui, pool);
        if let (Some(size), Some(allocated)) = (pool.size_bytes, pool.allocated_bytes) {
            ui.label(dim(format!(
                "{}/{}",
                format::bytes(allocated),
                format::bytes(size)
            )));
        }
    });
    if pool.devices.is_empty() && pool.scan.is_none() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.add_space(12.0);
        let data_errors = pool.data_errors.unwrap_or(0);
        if data_errors > 0 {
            ui.label(colored(format!("{data_errors} data errors"), BAD).strong());
        }
        let troubled: Vec<String> = pool
            .troubled_devices()
            .map(|d| {
                if d.is_unhealthy() {
                    format!("{} {}", d.name, d.state)
                } else {
                    format!("{}: {} errors", d.name, d.errors())
                }
            })
            .collect();
        if !troubled.is_empty() {
            ui.label(colored(troubled.join(", "), BAD));
        } else if data_errors == 0 {
            ui.label(colored("errors 0", OK));
        }
        if let Some(scan) = &pool.scan {
            let (text, severity) = rigtop_core::view::zfs_scan_summary(scan);
            let color = match severity {
                Some(rigtop_core::view::Severity::Critical) => BAD,
                Some(rigtop_core::view::Severity::Warning) => WARN,
                None => DIM,
            };
            ui.label(colored(format!("· {text}"), color))
                .on_hover_text(scan);
        }
    });
}

/// Every vdev and device of a pool, indented, with its state and errors
/// (read/write/checksum), like `zpool status`.
fn zfs_devices_text(pool: &ZfsPool) -> String {
    let mut lines = vec![format!("{} ({})", pool.name, pool.state)];
    let mut section = String::new();
    for device in &pool.devices {
        if device.section != section {
            section = device.section.clone();
            lines.push(format!("  {section}"));
        }
        let indent = "  ".repeat(usize::from(device.depth) + 1);
        let errors = if device.errors() > 0 {
            format!(
                "  errors {}/{}/{}",
                device.read_errors, device.write_errors, device.checksum_errors
            )
        } else {
            String::new()
        };
        lines.push(format!("{indent}{} {}{errors}", device.name, device.state));
    }
    lines.join("\n")
}

/// A ZFS pool's health: "ok", "errors" when ONLINE with errors, or its
/// state in the color of its severity.
pub fn zfs_state(ui: &mut Ui, pool: &ZfsPool) {
    if pool.is_online() && pool.has_errors() {
        ui.label(colored("errors", BAD).strong());
    } else if pool.is_online() {
        ui.label(colored("ok", OK));
    } else if pool.is_failing() {
        ui.label(colored(&pool.state, BAD).strong());
    } else {
        ui.label(colored(&pool.state, WARN));
    }
}

fn smart_labels(ui: &mut Ui, smart: &SmartDevice, now: u64) {
    ui.label(dim("SMART"));
    if let Some(error) = &smart.error {
        ui.label(colored("error", BAD)).on_hover_text(error);
        return;
    }
    if smart.needs_attention() {
        let text = if smart.passed == Some(false) {
            "FAIL"
        } else {
            "warn"
        };
        ui.label(colored(text, BAD).strong());
    } else {
        ui.label(colored("ok", OK));
    }
    if let Some(used) = smart.percentage_used {
        ui.label(dim(format!("wear {used}%")));
    }
    for (name, value) in [
        ("realloc", smart.reallocated_sectors),
        ("pending", smart.pending_sectors),
        ("media err", smart.media_errors),
    ] {
        if let Some(n) = value.filter(|n| *n > 0) {
            ui.label(colored(format!("{name} {n}"), BAD));
        }
    }
    if let Some(ms) = smart.collected_at_ms {
        let age = now.saturating_sub(ms / 1000);
        let color = if age > SMART_STALE_SECS { WARN } else { DIM };
        ui.label(colored(format!("({})", format::age(age)), color))
            .on_hover_text("time since the root timer collected this result");
    }
}

fn btrfs_rows(ui: &mut Ui, fs: &BtrfsFilesystem, now: u64) {
    let mount = fs
        .mount_points
        .first()
        .cloned()
        .unwrap_or_else(|| fs.fsid.chars().take(8).collect());
    ui.horizontal_wrapped(|ui| {
        ui.label(colored("btrfs", widgets::STORAGE_TITLE));
        ui.label(mount)
            .on_hover_text(format!("{}\n{}", fs.fsid, fs.devices.join(", ")));
        for alloc in fs.allocations.iter().filter(|a| a.kind != "system") {
            let kind = if alloc.kind == "metadata" {
                "meta"
            } else {
                "data"
            };
            ui.label(dim(kind));
            ui.label(&alloc.profile);
            if alloc.kind == "data" {
                ui.label(dim(format!(
                    "{}/{}",
                    format::bytes(alloc.used_bytes),
                    format::bytes(alloc.total_bytes)
                )));
            }
        }
        ui.label(dim(format!("{} devs", fs.devices.len())));
    });
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        let missing = fs.device_stats.iter().filter(|d| d.missing).count();
        if missing > 0 {
            ui.label(colored(format!("{missing} device(s) MISSING"), BAD).strong());
        }
        let errors: u64 = fs.device_stats.iter().map(|d| d.total_errors()).fold(0, u64::saturating_add);
        if errors > 0 {
            let detail: Vec<String> = fs
                .device_stats
                .iter()
                .filter(|d| d.total_errors() > 0)
                .map(|d| format!("{}: {}", d.label(), d.total_errors()))
                .collect();
            ui.label(colored(format!("errors {errors} ({})", detail.join(", ")), BAD));
        } else {
            ui.label(colored("errors 0", OK));
        }
        ui.label(dim("(live) ·")).on_hover_text("error counters only grow when data is read; the scrub time tells when all data was last verified");
        match &fs.scrub {
            None => {
                ui.label(colored("scrub: no record", WARN));
            }
            Some(scrub) => {
                let age = now.saturating_sub(scrub.started_at_ms / 1000);
                let color = if age > SCRUB_STALE_SECS { WARN } else { DIM };
                ui.label(colored(format!("scrub {}", format::age(age)), color));
                let (text, color) = match scrub.state.as_str() {
                    "finished" if scrub.uncorrectable > 0 => (format!("{} uncorrectable", scrub.uncorrectable), BAD),
                    "finished" if scrub.corrected > 0 => (format!("{} corrected", scrub.corrected), WARN),
                    "finished" if scrub.errors > 0 => (format!("{} errors", scrub.errors), WARN),
                    "finished" => ("ok".to_owned(), OK),
                    "canceled" => ("canceled".to_owned(), WARN),
                    _ => ("unfinished".to_owned(), WARN),
                };
                ui.label(colored(text, color));
                ui.label(dim(format::duration(scrub.duration_secs)));
            }
        }
    });
}

// ---------------------------------------------------------------- network

/// Link text: "10G" for wired links, "Wi-Fi 576/865M -74dBm" for wireless.
fn link_label(net: &NetworkStats) -> Option<String> {
    if let Some(wifi) = &net.wireless {
        let mut text = "Wi-Fi".to_owned();
        if let (Some(rx), Some(tx)) = (wifi.rx_bitrate_mbps, wifi.tx_bitrate_mbps) {
            text.push_str(&format!(" {:.0}/{}", rx, format::link_speed(tx as f64)));
        }
        if let Some(signal) = wifi.signal_dbm {
            text.push_str(&format!(" {signal}dBm"));
        }
        return Some(text);
    }
    net.link_speed_mbps
        .map(|mbps| format::link_speed(mbps as f64))
}

/// Interface picker on the right of the network title.
fn network_title(ui: &mut Ui, state: &mut GuiState) {
    let Some(snapshot) = &state.snapshot else {
        return;
    };
    let current = state.history.net_interface.clone().unwrap_or_default();
    let selected = snapshot.networks.iter().find(|n| n.name == current);
    let speed = selected.and_then(link_label).unwrap_or_default();
    let errors = selected.map_or(0, |n| n.recent_errors);
    let names: Vec<String> = snapshot.networks.iter().map(|n| n.name.clone()).collect();
    let mut chosen = None;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let mut shown = state.show_addresses;
        if ui
            .checkbox(&mut shown, "IP")
            .on_hover_text("show the interface's addresses (and the public one, if looked up)")
            .changed()
        {
            state.view_actions.push(ViewAction::ToggleAddresses);
        }
        ui.label(dim(speed));
        if errors > 0 {
            ui.label(colored(format!("err {errors}"), WARN))
                .on_hover_text("receive and transmit errors in the last hour");
        }
        // The label goes left of the list (right-to-left layout).
        let list = egui::ComboBox::from_id_salt("net_interface")
            .selected_text(&current)
            .show_ui(ui, |ui| {
                for name in &names {
                    if ui.selectable_label(*name == current, name).clicked() {
                        chosen = Some(name.clone());
                    }
                }
            })
            .response;
        let label = ui.label(dim("interface"));
        list.labelled_by(label.id);
    });
    if let Some(name) = chosen {
        state.history.select_interface(&name);
    }
}

fn network(ui: &mut Ui, state: &mut GuiState) {
    let Some(snapshot) = &state.snapshot else {
        return;
    };
    let listed: Vec<&NetworkStats> = snapshot
        .networks
        .iter()
        .filter(|n| !is_virtual_interface(&n.name) && n.link_up != Some(false))
        .collect();
    let selected = state
        .history
        .net_interface
        .as_deref()
        .and_then(|name| snapshot.networks.iter().find(|n| n.name == name));
    let addresses = state
        .show_addresses
        .then(|| view::address_text(selected, snapshot.public_ip.as_deref()))
        .flatten();
    let address_rows = usize::from(addresses.is_some());
    let list_height = (listed.len() + address_rows) as f32 * (ROW_HEIGHT + 2.0) + 4.0;
    let graphs_height = (ui.available_height() - list_height).max(40.0);
    let width = ui.available_width();
    let history = &state.history;
    let columns = widgets::graph_columns(width, ui.pixels_per_point());
    let rx_samples = history
        .net_rx
        .graph(columns, state.graph_span, state.interval);
    let tx_samples = history
        .net_tx
        .graph(columns, state.graph_span, state.interval);
    let max = graph_max(&rx_samples, &tx_samples);
    let selected = history
        .net_interface
        .as_deref()
        .and_then(|name| snapshot.networks.iter().find(|n| n.name == name));
    let (rx_rate, tx_rate, rx_total, tx_total) = selected.map_or((0.0, 0.0, 0, 0), |n| {
        (
            n.rx_bytes_per_sec,
            n.tx_bytes_per_sec,
            n.rx_total_bytes,
            n.tx_total_bytes,
        )
    });

    // Download on top, upload mirrored below, on a shared scale.
    let half = vec2(width, graphs_height / 2.0);
    let rx = widgets::area_graph(ui, half, &rx_samples, max, widgets::rx_color, false);
    widgets::text_over_graph(
        ui,
        rx.rect.left_top(),
        egui::Align2::LEFT_TOP,
        format!(
            "▼ {}   total {}   scale {}",
            format::rate(rx_rate),
            format::bytes(rx_total),
            format::rate(max)
        ),
        FontId::monospace(12.0),
        TEXT,
    );
    let tx = widgets::area_graph(ui, half, &tx_samples, max, widgets::tx_color, true);
    widgets::text_over_graph(
        ui,
        tx.rect.left_bottom(),
        egui::Align2::LEFT_BOTTOM,
        format!(
            "▲ {}   total {}",
            format::rate(tx_rate),
            format::bytes(tx_total)
        ),
        FontId::monospace(12.0),
        TEXT,
    );

    // The shown interface's addresses, every one in the tooltip.
    if let Some(text) = addresses {
        let all = selected.map_or(String::new(), |n| n.addresses.join("\n"));
        let label = ui.add(egui::Label::new(dim(text)).truncate());
        if !all.is_empty() {
            label.on_hover_text(all);
        }
    }

    // Interface list; clicking one shows it in the graphs.
    let mut chosen = None;
    for net in listed {
        let is_current = Some(&net.name) == state.history.net_interface.as_ref();
        ui.horizontal(|ui| {
            let link = link_label(net).unwrap_or_default();
            let avail = ui.available_width();
            let rates = format!(
                "▼{:>9} ▲{:>9}",
                format::rate(net.rx_bytes_per_sec),
                format::rate(net.tx_bytes_per_sec)
            );
            // The rates' real width: a label wider than what is left would
            // push the row past the panel (egui widens the parent instead of
            // clipping it).
            let rates = egui::WidgetText::from(rates).into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::TextStyle::Body,
            );
            let spacing = ui.spacing().item_spacing.x;
            // 110px for the name button, then the rates. The link column
            // fills the gap between them (up to 210px reserved for the
            // rates, as before) and shrinks first; when there is no room for
            // it, it moves to the name's tooltip, and so do the rates when
            // even they do not fit.
            let show_rates = avail - 110.0 - spacing >= rates.size().x;
            let link_width = (avail - 110.0 - 210.0).min(170.0);

            let mut name = ui.add_sized(
                [110.0, ROW_HEIGHT],
                egui::Button::selectable(is_current, &net.name),
            );
            if !show_rates {
                let mut tip = rates.text().to_owned();
                if !link.is_empty() {
                    tip = format!("{tip}\n{link}");
                }
                name = name.on_hover_text(tip);
            } else if link_width < 60.0 && !link.is_empty() {
                name = name.on_hover_text(&link);
            }
            if name.clicked() {
                chosen = Some(net.name.clone());
            }
            if link_width >= 60.0 {
                ui.add_sized(
                    [link_width, ROW_HEIGHT],
                    egui::Label::new(dim(link)).truncate(),
                );
            }
            if show_rates {
                ui.label(rates);
            }
        });
    }
    if let Some(name) = chosen {
        state.history.select_interface(&name);
    }
}

// ---------------------------------------------------------------- processes

/// Columns of the process table: header, sort key, width (None = remainder).
const PROC_COLUMNS: [(&str, Option<SortKey>, Option<f32>); 11] = [
    ("Pid", Some(SortKey::Pid), Some(70.0)),
    ("Program", Some(SortKey::Name), Some(130.0)),
    ("Command", None, None),
    ("Thr", Some(SortKey::Threads), Some(40.0)),
    ("User", Some(SortKey::User), Some(80.0)),
    ("Container", Some(SortKey::Container), Some(110.0)),
    ("Mem", Some(SortKey::Memory), Some(64.0)),
    ("Cpu%", Some(SortKey::Cpu), Some(56.0)),
    ("Disk", Some(SortKey::Disk), Some(64.0)),
    ("Gpu%", Some(SortKey::Gpu), Some(48.0)),
    ("VRAM", Some(SortKey::Vram), Some(64.0)),
];

/// Before a process of the tree with others under it: folded or not.
pub const FOLDED: &str = "▸";
pub const UNFOLDED: &str = "▾";

/// The command column is only worth showing with at least this much room.
const COMMAND_MIN_WIDTH: f32 = 120.0;
/// Columns given up first when the table is too narrow; Pid, Program, Mem
/// and Cpu% always stay.
const DROP_ORDER: [&str; 7] = [
    "Command",
    "Thr",
    "Disk",
    "User",
    "Container",
    "VRAM",
    "Gpu%",
];

/// Removes columns in [`DROP_ORDER`] until the rest fit in `width`.
fn fit_columns(
    columns: &mut Vec<(&'static str, Option<SortKey>, Option<f32>)>,
    width: f32,
    spacing: f32,
) {
    let needed = |columns: &[(&str, Option<SortKey>, Option<f32>)]| -> f32 {
        columns
            .iter()
            .map(|(_, _, w)| w.unwrap_or(COMMAND_MIN_WIDTH) + spacing)
            .sum()
    };
    for name in DROP_ORDER {
        if needed(columns) <= width {
            break;
        }
        columns.retain(|(n, _, _)| *n != name);
    }
}

/// What each container uses; a click on one filters the process table to
/// it (and on it again clears the filter).
fn container_table(
    ui: &mut Ui,
    state: &mut GuiState,
    containers: &[rigtop_core::view::ContainerUsage],
) {
    let gpus = containers
        .iter()
        .any(|c| c.gpu_percent.is_some() || c.vram_bytes.is_some());
    // At most a third of the panel, scrolling beyond.
    let max_height = (ui.available_height() / 3.0).max(ROW_HEIGHT * 3.0);
    egui::ScrollArea::vertical()
        .id_salt("containers")
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Grid::new("containers")
                .striped(true)
                .num_columns(if gpus { 6 } else { 4 })
                .spacing([16.0, 2.0])
                .show(ui, |ui| {
                    for header in ["Container", "Procs", "Cpu%", "Mem"] {
                        ui.label(dim(header));
                    }
                    if gpus {
                        ui.label(dim("Gpu%"));
                        ui.label(dim("VRAM"));
                    }
                    ui.end_row();
                    for container in containers {
                        let selected = state.filter == container.name;
                        let name = colored(&container.name, widgets::NET_TITLE);
                        if ui
                            .add(egui::Button::selectable(selected, name))
                            .on_hover_text("list its processes")
                            .clicked()
                        {
                            state.filter = if selected {
                                String::new()
                            } else {
                                container.name.clone()
                            };
                        }
                        ui.label(container.processes.to_string());
                        ui.label(colored(
                            format!("{:.1}", container.cpu_percent),
                            percent_color(container.cpu_percent),
                        ));
                        ui.label(format::bytes(container.memory_bytes));
                        if gpus {
                            ui.label(format::percent(container.gpu_percent));
                            ui.label(container.vram_bytes.map(format::bytes).unwrap_or_default());
                        }
                        ui.end_row();
                    }
                });
        });
    ui.separator();
}

/// A column header, marked when the table is sorted by it. True when it was
/// clicked and sorts.
fn column_header(ui: &mut Ui, name: &str, key: Option<SortKey>, sort: (SortKey, bool)) -> bool {
    let (sort_key, descending) = sort;
    let mut text = RichText::new(name).strong();
    if key == Some(sort_key) {
        let arrow = if descending { "▼" } else { "▲" };
        text = RichText::new(format!("{name}{arrow}"))
            .strong()
            .color(widgets::PROC_TITLE);
    }
    let response = ui.add(egui::Label::new(text).sense(Sense::click()));
    key.is_some() && response.clicked()
}

fn count_text(count: Option<u32>) -> String {
    count.map_or(String::new(), |n| n.to_string())
}

/// A cell of the columns from "Mem" on, alike for processes and programs.
fn usage_cell(ui: &mut Ui, column: &str, usage: &view::Usage) -> egui::Response {
    match column {
        "Mem" => ui.label(format::bytes(usage.memory_bytes)),
        "Cpu%" => {
            let cpu = usage.cpu_percent;
            let color = if cpu > 0.0 { percent_color(cpu) } else { DIM };
            ui.label(colored(format!("{cpu:.1}"), color))
        }
        "Disk" => ui
            .label(view::rate_text(usage.disk_rate()))
            .on_hover_text(format!(
                "read {}, write {}",
                format::rate(usage.read_bytes_per_sec),
                format::rate(usage.write_bytes_per_sec)
            )),
        "Gpu%" => ui.label(
            usage
                .gpu_percent
                .map_or(String::new(), |g| format!("{g:.0}")),
        ),
        _ => ui.label(colored(
            usage.vram_bytes.map_or(String::new(), format::bytes),
            widgets::GPU_TITLE,
        )),
    }
}

/// The processes added up by name; a click on one lists its processes.
/// There is no menu: what ends or slows a process works on one at a time.
fn group_table(ui: &mut Ui, state: &mut GuiState, panel_width: f32) {
    let Some(snapshot) = &state.snapshot else {
        return;
    };
    let has_gpus = !snapshot.gpus.is_empty();
    let has_threads = snapshot.processes.iter().any(|p| p.threads.is_some());
    let mut columns: Vec<(&'static str, Option<SortKey>, Option<f32>)> = vec![
        ("Program", Some(SortKey::Name), None),
        ("Procs", None, Some(48.0)),
    ];
    columns.extend(
        PROC_COLUMNS
            .into_iter()
            .filter(|(name, key, _)| {
                *name != "Program" && key.is_some_and(|key| key.applies_to_groups())
            })
            .filter(|(_, key, _)| has_gpus || !matches!(key, Some(SortKey::Gpu | SortKey::Vram)))
            .filter(|(_, key, _)| has_threads || *key != Some(SortKey::Threads)),
    );
    fit_columns(&mut columns, panel_width, ui.spacing().item_spacing.x);

    let mut table = TableBuilder::new(ui)
        .id_salt("proc_groups")
        .striped(true)
        .resizable(true)
        .sense(Sense::click())
        .auto_shrink(false)
        .cell_layout(Layout::left_to_right(Align::Center));
    for (_, _, width) in &columns {
        table = table.column(match width {
            Some(w) => Column::initial(*w).at_least(30.0).clip(true),
            None => Column::remainder().at_least(60.0).clip(true),
        });
    }
    let groups = state.process_groups();
    let sort = state.shown_sort();
    let mut sort_clicked = None;
    let mut open = None;
    table
        .header(ROW_HEIGHT + 4.0, |mut header| {
            for (name, key, _) in &columns {
                header.col(|ui| {
                    if column_header(ui, name, *key, sort) {
                        sort_clicked = *key;
                    }
                });
            }
        })
        .body(|body| {
            body.rows(ROW_HEIGHT, groups.len(), |mut row| {
                let group = &groups[row.index()];
                for (name, _, _) in &columns {
                    row.col(|ui| {
                        match *name {
                            "Program" => ui.label(&group.name),
                            "Procs" => ui.label(group.usage.processes.to_string()),
                            "Thr" => ui.label(count_text(group.usage.threads)),
                            name => usage_cell(ui, name, &group.usage),
                        };
                    });
                }
                if row.response().on_hover_text("list its processes").clicked() {
                    open = Some(group.name.clone());
                }
            });
        });
    if let Some(key) = sort_clicked {
        state.toggle_sort(key);
    }
    if open.is_some() {
        state.open_group = open;
    }
}

fn processes(ui: &mut Ui, state: &mut GuiState) {
    // Measured before anything is drawn: content wider than the panel (the
    // filter row on a narrow one) would widen the layout and hide columns.
    let panel_width = ui.available_width();
    let containers = state
        .snapshot
        .as_ref()
        .map(rigtop_core::view::container_usage)
        .unwrap_or_default();
    // Wrapped: on a narrow panel the checkboxes go to a second line rather
    // than past its edge.
    ui.horizontal_wrapped(|ui| {
        ui.label(dim("filter"));
        ui.add(
            egui::TextEdit::singleline(&mut state.filter)
                .hint_text("name, command, user, container, pid or :port")
                .desired_width((panel_width * 0.35).clamp(80.0, 220.0)),
        )
        .on_hover_text(
            "name, command, user, container or pid; :8080 for what listens on a port; \
             !text leaves out what the text finds",
        );
        // One or the other; the tree comes back after the programs.
        let mut tree = state.shows_tree();
        if ui
            .checkbox(&mut tree, "tree")
            .on_hover_text("show processes under their parents")
            .changed()
        {
            state.tree = tree;
            state.groups = false;
        }
        if state.shows_tree() {
            // One button, so that the row does not change its length.
            let (text, hint) = if state.folds.is_empty() {
                (
                    "fold all",
                    "one row for each process the first one started, \
                     adding up those under it",
                )
            } else {
                ("unfold all", "show every process again")
            };
            let button = egui::Button::new(dim(text)).frame(false);
            if ui
                .add_enabled(state.filter.is_empty(), button)
                .on_hover_text(hint)
                .on_disabled_hover_text("a filter shows the tree unfolded")
                .clicked()
            {
                if state.folds.is_empty() {
                    state.folds.fold_all();
                } else {
                    state.folds.unfold_all();
                }
            }
        }
        if ui
            .checkbox(&mut state.groups, "by program")
            .on_hover_text(
                "add up the processes of the same name; click one to list them.\n\
                 Memory they share counts in each of them.",
            )
            .changed()
        {
            state.open_group = None;
        }
        ui.checkbox(&mut state.show_kernel_threads, "kernel threads");
        if !containers.is_empty() {
            ui.checkbox(&mut state.show_containers, "containers")
                .on_hover_text("what each container uses; click one to list its processes");
        }
        // In the room left on the line (shortened); a status message
        // without any goes to the next line, the hint is then left out.
        let room = ui.available_size_before_wrap().x;
        let port_note = || view::port_filter_note(state.snapshot.as_ref()?, &state.filter);
        match state.status().map(str::to_owned).or_else(port_note) {
            Some(status) if room < 60.0 => {
                ui.add(egui::Label::new(colored(status, WARN)).truncate());
            }
            None if room < 60.0 => {}
            status => {
                let note = match status {
                    Some(status) => colored(status, WARN),
                    None if state.shows_groups() => dim("click a program for its processes"),
                    None => dim("right-click a process for actions"),
                };
                ui.allocate_ui(vec2(room, ROW_HEIGHT), |ui| {
                    ui.add(egui::Label::new(note).truncate())
                });
            }
        }
    });

    if state.show_containers && !containers.is_empty() {
        container_table(ui, state, &containers);
    }

    if state.shows_groups() {
        return group_table(ui, state, panel_width);
    }
    if let Some(name) = state.open_group.clone().filter(|_| state.groups) {
        ui.horizontal(|ui| {
            if ui.button("‹ all programs").clicked() {
                state.open_group = None;
            }
            ui.label(colored(name, widgets::PROC_TITLE));
        });
    }
    let show_tree = state.shows_tree();
    // A filter shows the tree unfolded.
    let foldable = show_tree && state.filter.is_empty();

    let has_gpus = state.snapshot.as_ref().is_some_and(|s| !s.gpus.is_empty());
    // Thread counts are not available everywhere (e.g. Windows).
    let has_threads = state
        .snapshot
        .as_ref()
        .is_some_and(|s| s.processes.iter().any(|p| p.threads.is_some()));
    let has_containers = state
        .snapshot
        .as_ref()
        .is_some_and(|s| s.processes.iter().any(|p| p.container.is_some()));
    let mut columns: Vec<_> = PROC_COLUMNS
        .iter()
        .filter(|(_, key, _)| has_gpus || !matches!(key, Some(SortKey::Gpu | SortKey::Vram)))
        .filter(|(_, key, _)| has_threads || *key != Some(SortKey::Threads))
        .filter(|(_, key, _)| has_containers || *key != Some(SortKey::Container))
        .copied()
        .map(|(name, key, width)| match name {
            // Room for the lines before the names.
            "Program" if show_tree => (name, key, Some(210.0)),
            _ => (name, key, width),
        })
        .collect();
    fit_columns(&mut columns, panel_width, ui.spacing().item_spacing.x);
    // Without the command column, the last one takes the spare width.
    let remainder = columns
        .iter()
        .position(|(_, _, w)| w.is_none())
        .unwrap_or(columns.len() - 1);

    let mut table = TableBuilder::new(ui)
        // Separate column widths for the list and the tree.
        .id_salt(if show_tree { "proc_tree" } else { "proc" })
        .striped(true)
        .resizable(true)
        .sense(Sense::click())
        .auto_shrink(false)
        .cell_layout(Layout::left_to_right(Align::Center));
    for (index, (_, _, width)) in columns.iter().enumerate() {
        table = table.column(match width {
            Some(w) if index != remainder => Column::initial(*w).at_least(30.0).clip(true),
            _ => Column::remainder()
                .at_least(COMMAND_MIN_WIDTH.min(60.0))
                .clip(true),
        });
    }

    let mut sort_clicked = None;
    let mut select = None;
    let mut ask = None;
    // Sent without asking (resume, priority).
    let mut send: Option<(u32, ProcessSignal)> = None;
    let mut details = None;
    let mut watch = None;
    let mut fold = None;
    // Rows are computed once per frame; the closures below only read them.
    let rows = state.process_rows();
    let models = state.snapshot.as_ref().map_or_else(Default::default, |s| {
        rigtop_core::serving::served_models(&s.processes)
    });
    let sort = state.shown_sort();
    // The row of the selected process, or of the one it is folded under.
    let selected = state
        .selected_pid
        .and_then(|pid| view::row_of(state.snapshot.as_ref()?, &rows, pid));
    table
        .header(ROW_HEIGHT + 4.0, |mut header| {
            for (name, key, _) in &columns {
                header.col(|ui| {
                    if column_header(ui, name, *key, sort) {
                        sort_clicked = *key;
                    }
                });
            }
        })
        .body(|body| {
            body.rows(ROW_HEIGHT, rows.len(), |mut row| {
                let process = &rows[row.index()];
                let p = process.info;
                let usage = &process.usage;
                let hidden = process.hidden();
                row.set_selected(selected == Some(row.index()));
                for (name, _, _) in &columns {
                    row.col(|ui| {
                        match *name {
                            "Pid" => ui.label(p.pid.to_string()),
                            "Program" => {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                if !process.tree_prefix.is_empty() {
                                    ui.label(dim(&process.tree_prefix));
                                }
                                if foldable && (hidden > 0 || process.has_children) {
                                    let (mark, hint) = if hidden > 0 {
                                        (colored(FOLDED, widgets::PROC_TITLE), "unfold")
                                    } else {
                                        (dim(UNFOLDED), "fold: one row with the sums")
                                    };
                                    let mark = egui::Label::new(mark)
                                        .selectable(false)
                                        .sense(Sense::click());
                                    if ui.add(mark).on_hover_text(hint).clicked() {
                                        fold = Some(p.pid);
                                    }
                                    ui.add_space(4.0);
                                }
                                let name = if state.exit_watch.contains(p.pid) {
                                    ui.label(colored(&p.name, WARN))
                                        .on_hover_text("you will be notified when it exits")
                                } else {
                                    ui.label(&p.name)
                                };
                                if hidden > 0 {
                                    ui.label(colored(format!(" +{hidden}"), widgets::PROC_TITLE))
                                        .on_hover_text(format!(
                                            "{hidden} processes folded under it, \
                                             added to what this row shows"
                                        ));
                                }
                                if rigtop_core::view::is_stopped(p) {
                                    ui.label(colored(" stopped", WARN))
                                        .on_hover_text("paused; resume from the menu");
                                }
                                name
                            }
                            "Command" => {
                                // What an inference server serves.
                                if let Some(model) = models.get(&p.pid) {
                                    ui.label(colored(model, widgets::GPU_TITLE));
                                }
                                ui.label(dim(&p.command))
                            }
                            "Thr" => ui.label(count_text(usage.threads)),
                            "User" => ui.label(&p.user),
                            "Container" => ui.add(
                                egui::Label::new(colored(
                                    p.container.as_deref().unwrap_or_default(),
                                    widgets::NET_TITLE,
                                ))
                                .truncate(),
                            ),
                            name => usage_cell(ui, name, usage),
                        };
                    });
                }
                let response = row.response();
                if response.clicked() {
                    select = Some(p.pid);
                }
                if response.double_clicked() {
                    details = Some(p.pid);
                }
                response.context_menu(|ui| {
                    ui.label(dim(format!("{} ({})", p.name, p.pid)));
                    if hidden > 0 {
                        ui.label(colored(view::folded_note(hidden), WARN));
                    }
                    ui.separator();
                    if ui.button("Details…").clicked() {
                        details = Some(p.pid);
                        ui.close();
                    }
                    let label = if state.exit_watch.contains(p.pid) {
                        "Stop notifying on exit"
                    } else {
                        "Notify when it exits"
                    };
                    if ui.button(label).clicked() {
                        watch = Some(p.pid);
                        ui.close();
                    }
                    if rigtop_core::view::is_stopped(p) {
                        // Resuming loses nothing: no question.
                        if ui.button("Resume (SIGCONT)").clicked() {
                            send = Some((p.pid, ProcessSignal::Continue));
                            ui.close();
                        }
                    } else if ui.button("Pause (SIGSTOP)").clicked() {
                        ask = Some((p.pid, p.name.clone(), ProcessSignal::Stop));
                        ui.close();
                    }
                    let nice = p.nice.unwrap_or(0);
                    for (later, label) in [(true, "Lower priority"), (false, "Raise priority")] {
                        if let Some(next) = rigtop_core::view::nice_step(p, later)
                            && ui
                                .button(format!("{label} (nice {nice} → {next})"))
                                .clicked()
                        {
                            send = Some((p.pid, ProcessSignal::Nice(next)));
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui.button("Terminate (SIGTERM)").clicked() {
                        ask = Some((p.pid, p.name.clone(), ProcessSignal::Terminate));
                        ui.close();
                    }
                    if ui.button(colored("Kill (SIGKILL)", BAD)).clicked() {
                        ask = Some((p.pid, p.name.clone(), ProcessSignal::Kill));
                        ui.close();
                    }
                });
            });
        });
    drop(rows);

    if let Some(key) = sort_clicked {
        state.toggle_sort(key);
    }
    if let Some(pid) = select {
        state.selected_pid = Some(pid);
    }
    if let Some(pid) = details {
        state.selected_pid = Some(pid);
        state.details_pid = Some(pid);
    }
    if let Some(pid) = fold
        && let Some(snapshot) = &state.snapshot
    {
        state.folds.toggle(pid, snapshot);
    }
    if let Some(pid) = watch {
        state.toggle_exit_watch(pid);
    }
    if let Some((pid, name, signal)) = ask {
        state.selected_pid = Some(pid);
        state.ask_signal(pid, &name, signal);
    }
    if let Some((pid, signal)) = send {
        state.selected_pid = Some(pid);
        state.commands.push(Command::Signal { pid, signal });
    }
}

/// A window with the details of a process (who started it, since when,
/// its whole command line...), kept up to date until closed.
pub fn details_window(ctx: &egui::Context, state: &mut GuiState) {
    let Some(pid) = state.details_pid else {
        return;
    };
    let rows = state.snapshot.as_ref().and_then(|s| {
        let mut rows = view::process_details(s, pid, std::time::SystemTime::now())?;
        if state.exit_watch.contains(pid) {
            rows.push(("On exit", exit_watch_text(state.exit_watch.state(s, pid))));
        }
        let listed = state.process_rows();
        if let Some(row) = listed.iter().find(|r| r.info.pid == pid && r.hidden() > 0) {
            rows.push(view::folded_details(&row.usage));
        }
        Some(rows)
    });
    let mut open = true;
    egui::Window::new(format!("process {pid}"))
        .id(egui::Id::unique(("process_details", pid)))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(520.0)
        .show(ctx, |ui| match rows {
            Some(rows) => {
                egui::Grid::new("process_details_grid")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        for (label, value) in rows {
                            ui.label(colored(label, widgets::PROC_TITLE));
                            // Long command lines wrap; selectable for copying.
                            ui.add(egui::Label::new(value).wrap().selectable(true));
                            ui.end_row();
                        }
                    });
            }
            None => {
                ui.label(dim(format!("process {pid} has exited")));
            }
        });
    if !open {
        state.details_pid = None;
    }
}

/// What the details say about a watched process.
fn exit_watch_text(state: view::WatchState) -> String {
    match state {
        view::WatchState::Running | view::WatchState::Exited => "notify".to_owned(),
        // Older agents do not report exits; a new watch is confirmed by
        // the next snapshot.
        view::WatchState::Unknown => {
            "notify, once the host confirms (needs rigtop 0.19 or later there)".to_owned()
        }
    }
}

/// Modal confirmation before a signal is sent.
pub fn confirm_dialog(ctx: &egui::Context, state: &mut GuiState) {
    let Some(confirm) = state.confirm.clone() else {
        return;
    };
    let hidden = state.hidden_under(confirm.pid);
    let mut decision = None;
    let modal = egui::Modal::new(egui::Id::unique("confirm_signal")).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.heading(colored(
            format!("Send {}?", signal_name(confirm.signal)),
            BAD,
        ));
        ui.add_space(6.0);
        ui.label(format!("Process {} ({})", confirm.pid, confirm.name));
        if hidden > 0 {
            ui.label(colored(view::folded_note(hidden), WARN));
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui
                .button(colored(
                    format!("send {}", signal_name(confirm.signal)),
                    BAD,
                ))
                .clicked()
            {
                decision = Some(true);
            }
            if ui.button("cancel").clicked() {
                decision = Some(false);
            }
        });
    });
    if modal.should_close() && decision.is_none() {
        decision = Some(false);
    }
    match decision {
        Some(true) => {
            state.commands.push(Command::Signal {
                pid: confirm.pid,
                signal: confirm.signal,
            });
            state.confirm = None;
        }
        Some(false) => {
            state.set_status("cancelled".to_owned());
            state.confirm = None;
        }
        None => {}
    }
}

/// Shared scale of a download and an upload graph: at least 10 KiB/s, so
/// that idle noise does not fill them.
pub fn graph_max(rx: &[f64], tx: &[f64]) -> f64 {
    rx.iter()
        .chain(tx)
        .fold(10.0 * 1024.0, |max, &v| max.max(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_grid_falls_back_to_denser_cells() {
        // Tall enough: wide cells with meters, as few columns as rows allow.
        let layout = |width, height| core_grid_layout(32, width, height).unwrap();
        let roomy = layout(810.0, 112.0);
        assert!(roomy.meters && roomy.cell_width >= 150.0);
        assert_eq!((roomy.columns, roomy.rows), (5, 7));
        // Narrow and short: 150px cells need 11 rows; 110px cells fit.
        let narrow = layout(600.0, 130.0);
        assert!(narrow.meters && narrow.rows <= 8, "{narrow:?}");
        // Very narrow: compact cells without meters.
        let tiny = layout(420.0, 100.0);
        assert!(!tiny.meters && tiny.rows <= 6, "{tiny:?}");
        // Short as well: the tightest cells still fit all cores.
        let squeezed = layout(455.0, 70.0);
        assert!(
            squeezed.rows <= 4 && squeezed.cell_width >= 56.0,
            "{squeezed:?}"
        );
        // No room for that either: a bar per core instead of a cut grid.
        assert_eq!(core_grid_layout(32, 530.0, 50.0), None);
        assert_eq!(core_grid_layout(128, 800.0, 112.0), None);
    }
}
