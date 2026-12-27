//! Application state, the resizable tile layout and the per-frame entry point.

use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use egui::{
    Color32, CornerRadius, FontId, Id, Margin, RichText, Sense, Stroke, TextStyle, Ui, Visuals,
};
use egui_tiles::{Container, SimplificationOptions, Tile, TileId, Tiles, Tree, UiResponse};
use rigtop_core::config::{ConfigWatcher, HostConfig, OverviewSection, ProcessView, SensorConfig};
use rigtop_core::demo::DemoSource;
use rigtop_core::hosts::{HostKind, HostSpec, host_specs};
use rigtop_core::package;
use rigtop_core::public_ip::PublicIpLookup;
use rigtop_core::remote::RemoteSource;
use rigtop_core::snooze::Snoozes;
use rigtop_core::update::ReleaseChecker;
use rigtop_core::view::{
    AlertLog, ExitWatch, Folds, GraphSpan, MetricHistory, ProcessGroup, ProcessQuery, ProcessRow,
    Severity, SortKey, group_sort, process_groups, process_rows,
};
use rigtop_core::worker::{Command, Event, Worker};
use rigtop_core::{Config, DataSource, LocalSource, ProcessSignal, Snapshot};

use crate::alert_log;
use crate::config_file;
use crate::hosts_dialog::{self, HostsDialog};
use crate::lhm_setup::{self, LhmSetup};
use crate::notify::{self, Notifier};
use crate::overview;
use crate::panels;
use crate::sensors_dialog::{self, SensorsDialog};
use crate::update_dialog::{self, ReleaseNote, UpdateDialog, UpdateEvent};
use crate::widget_panel;
use crate::widgets::{self, BACKGROUND, BORDER, DIM, TEXT};

/// How long a status message stays visible.
const STATUS_TTL: Duration = Duration::from_secs(5);

/// Allowed UI zoom range (1.0 = 100%).
const MIN_ZOOM: f32 = 0.5;
const MAX_ZOOM: f32 = 3.0;
/// Zoom change per button press or Ctrl +/- (egui's own step).
const ZOOM_STEP: f32 = 0.1;

/// Keys of the values eframe persists between runs.
const ZOOM_KEY: &str = "zoom";
const LAYOUT_KEY: &str = "layout";
const OVERVIEW_KEY: &str = "overview";
const WIDGETS_KEY: &str = "widgets_visible";
const ADDRESSES_KEY: &str = "show_addresses";
/// eframe storage key for the time the graphs cover (seconds, 0 to fit).
const GRAPH_SPAN_KEY: &str = "graph_span";
/// eframe storage key for how the process table is sorted and what it shows.
const PROCESS_VIEW_KEY: &str = "process_view";

/// One panel of the layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Pane {
    Cpu,
    Memory,
    Gpu,
    Storage,
    Network,
    Processes,
}

impl Pane {
    /// Every panel, used to validate a restored layout.
    pub const ALL: [Pane; 6] = [
        Pane::Cpu,
        Pane::Memory,
        Pane::Gpu,
        Pane::Storage,
        Pane::Network,
        Pane::Processes,
    ];

    /// Title shown in the panel border.
    pub fn title(self) -> &'static str {
        match self {
            Pane::Cpu => "cpu",
            Pane::Memory => "mem",
            Pane::Gpu => "gpu",
            Pane::Storage => "storage",
            Pane::Network => "net",
            Pane::Processes => "proc",
        }
    }

    /// Full name, for menus.
    pub fn name(self) -> &'static str {
        match self {
            Pane::Cpu => "CPU",
            Pane::Memory => "Memory",
            Pane::Gpu => "GPU",
            Pane::Storage => "Storage",
            Pane::Network => "Network",
            Pane::Processes => "Processes",
        }
    }

    /// Title color, as in the TUI.
    pub fn color(self) -> Color32 {
        match self {
            Pane::Cpu => widgets::CPU_TITLE,
            Pane::Memory => widgets::MEM_TITLE,
            Pane::Gpu => widgets::GPU_TITLE,
            Pane::Storage => widgets::STORAGE_TITLE,
            Pane::Network => widgets::NET_TITLE,
            Pane::Processes => widgets::PROC_TITLE,
        }
    }
}

/// A signal waiting for the user's confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmSignal {
    pub pid: u32,
    pub name: String,
    pub signal: ProcessSignal,
}

/// View changes requested from inside the panels, applied after drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewAction {
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ResetLayout,
    /// Open the window for adding and editing hosts.
    EditHosts,
    /// Show or hide the widget column.
    ToggleWidgets,
    /// Switch the graphs to the next time span.
    NextGraphSpan,
    /// Show or hide the network panel's addresses.
    ToggleAddresses,
    /// Open the window for naming and hiding sensors.
    EditSensors,
    /// Open the history of alerts.
    ShowAlertLog,
    /// Offer to update rigtop on this (remote) host.
    UpdateAgent,
    /// Offer to update this machine's rigtop to the new release.
    SelfUpdate,
    /// Start rigtop again, to run a newly installed release.
    Restart,
    /// Show or hide a panel of the host view.
    TogglePane(Pane),
    /// Offer to update rigtop on every remote host running an older one.
    UpdateAllAgents,
    /// Open the configuration file in the default app.
    OpenConfig,
    /// Open the folder of the configuration file.
    OpenConfigFolder,
}

/// Everything the panels read and modify.
pub struct GuiState {
    pub config: Config,
    pub snapshot: Option<Snapshot>,
    pub history: MetricHistory,
    pub sort_key: SortKey,
    pub sort_descending: bool,
    pub filter: String,
    pub show_kernel_threads: bool,
    /// Processes under their parents.
    pub tree: bool,
    /// Processes folded in the tree, until rigtop quits.
    pub folds: Folds,
    /// The per-container summary above the process table.
    pub show_containers: bool,
    /// Processes added up by name, over the tree.
    pub groups: bool,
    /// The program whose processes are listed instead (a click on it).
    pub open_group: Option<String>,
    /// Selected process, tracked by pid so it survives re-sorting.
    pub selected_pid: Option<u32>,
    pub confirm: Option<ConfirmSignal>,
    /// The process whose details window is open.
    pub details_pid: Option<u32>,
    /// Processes to announce when they exit.
    pub exit_watch: ExitWatch,
    /// Commands queued for the worker during this frame.
    pub commands: Vec<Command>,
    /// View changes queued during this frame.
    pub view_actions: Vec<ViewAction>,
    /// Current UI zoom factor, for display in the panels.
    pub zoom: f32,
    /// Latest collection error, until the next snapshot (connection lost).
    pub connection_error: Option<String>,
    /// When the latest snapshot arrived.
    pub last_update: Option<Instant>,
    /// The same, in wall-clock time.
    last_data_at: Option<SystemTime>,
    /// Since when the host sends nothing: its last data, or the first failed
    /// attempt if it never answered. `None` while connected.
    offline_since: Option<SystemTime>,
    /// Whether the CPU panel title shows zoom buttons (single-host mode).
    pub show_zoom: bool,
    /// Whether the widget column is shown, or `None` without widgets (for
    /// the toggle in the CPU panel title in single-host mode).
    pub widgets_visible: Option<bool>,
    /// Unread alerts of every host (count, worst), for the "alerts" button
    /// in the CPU panel title in single-host mode.
    pub alerts_unread: (usize, Option<Severity>),
    /// A new release of rigtop, or one waiting for a restart (title bar).
    pub release: Option<ReleaseNote>,
    /// Panels hidden from the host view ("panels…").
    pub hidden_panes: Vec<Pane>,
    /// How much time the graphs cover.
    pub graph_span: GraphSpan,
    /// Show the network panel's addresses (the same on every host).
    pub show_addresses: bool,
    /// Collection interval, to turn a time span into samples.
    pub interval: Duration,
    /// Whether this is the machine rigtop runs on (setup offers apply only
    /// to it).
    pub is_local: bool,
    /// Whether this host is reached over SSH (and can be updated from here).
    pub remote: bool,
    /// The LibreHardwareMonitor setup window (Windows).
    pub lhm_setup: LhmSetup,
    /// [`rigtop_core::view::alert_key`]s of this host's snoozed alerts,
    /// left out of [`GuiState::alerts`].
    pub snoozed_keys: Vec<String>,
    /// The configuration file, for the "config…" menu.
    pub config_path: Option<PathBuf>,
    status: Option<(String, Instant)>,
}

impl GuiState {
    /// How the process table is sorted and what it shows.
    pub fn process_view(&self) -> ProcessView {
        ProcessView {
            sort: self.sort_key,
            descending: self.sort_descending,
            tree: self.tree,
            kernel_threads: self.show_kernel_threads,
            containers: self.show_containers,
            groups: self.groups,
        }
    }

    /// Takes over the process table settings shared by all hosts.
    pub fn set_process_view(&mut self, view: ProcessView) {
        self.sort_key = view.sort;
        self.sort_descending = view.descending;
        self.tree = view.tree;
        self.show_kernel_threads = view.kernel_threads;
        self.show_containers = view.containers;
        if self.groups != view.groups {
            self.groups = view.groups;
            self.open_group = None;
        }
    }

    /// The alerts of `snapshot` under this host's thresholds, without the
    /// snoozed ones: what status dots and cards show.
    pub fn alerts(&self, snapshot: &Snapshot) -> Vec<rigtop_core::view::Alert> {
        let mut alerts = rigtop_core::view::alerts_with(snapshot, &self.config.alerts);
        alerts.retain(|a| !self.snoozed_keys.contains(&rigtop_core::view::alert_key(a)));
        alerts
    }

    /// Creates an empty state.
    pub fn new(config: Config) -> Self {
        Self {
            config,
            snapshot: None,
            history: MetricHistory::default(),
            sort_key: SortKey::Cpu,
            sort_descending: true,
            filter: String::new(),
            show_kernel_threads: false,
            tree: false,
            folds: Folds::default(),
            show_containers: false,
            groups: false,
            open_group: None,
            selected_pid: None,
            confirm: None,
            details_pid: None,
            exit_watch: ExitWatch::default(),
            commands: Vec::new(),
            view_actions: Vec::new(),
            zoom: 1.0,
            connection_error: None,
            last_update: None,
            last_data_at: None,
            offline_since: None,
            show_zoom: true,
            widgets_visible: None,
            alerts_unread: (0, None),
            release: None,
            hidden_panes: Vec::new(),
            graph_span: GraphSpan::default(),
            show_addresses: true,
            interval: Duration::from_secs(1),
            is_local: false,
            remote: false,
            snoozed_keys: Vec::new(),
            config_path: None,
            lhm_setup: LhmSetup::default(),
            status: None,
        }
    }

    /// Applies a message from the worker.
    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Snapshot(snapshot) => {
                self.history.record(&snapshot);
                self.folds.follow(&snapshot);
                self.snapshot = Some(*snapshot);
                self.connection_error = None;
                self.last_update = Some(Instant::now());
                self.last_data_at = Some(SystemTime::now());
                self.offline_since = None;
            }
            Event::SignalResult {
                pid,
                signal,
                result,
            } => match result {
                Ok(()) => self.set_status(format!(
                    "sent {} to {pid}",
                    rigtop_core::view::action_text(signal)
                )),
                Err(err) => self.set_status(format!("failed: {err}")),
            },
            Event::Error(err) => {
                self.set_status(format!("collection error: {err}"));
                self.connection_error = Some(err);
                if self.offline_since.is_none() {
                    self.offline_since = Some(self.last_data_at.unwrap_or_else(SystemTime::now));
                }
            }
        }
    }

    /// "offline for 5m (since 14:03)" while the host cannot be reached.
    pub fn offline_note(&self) -> Option<String> {
        let since = self.offline_since?;
        Some(format!(
            "offline for {}",
            rigtop_core::view::since_note(since, SystemTime::now())
        ))
    }

    /// What the process table shows of a snapshot.
    fn process_query(&self) -> ProcessQuery<'_> {
        ProcessQuery {
            sort_key: self.sort_key,
            descending: self.sort_descending,
            filter: &self.filter,
            show_kernel_threads: self.show_kernel_threads,
            tree: self.shows_tree(),
            folds: Some(&self.folds),
            name: self.open_group.as_deref().filter(|_| self.groups),
        }
    }

    /// Processes after filtering and sorting.
    pub fn process_rows(&self) -> Vec<ProcessRow<'_>> {
        match &self.snapshot {
            Some(snapshot) => process_rows(snapshot, &self.process_query()),
            None => Vec::new(),
        }
    }

    /// Whether the table shows processes under their parents.
    pub fn shows_tree(&self) -> bool {
        self.tree && !self.groups
    }

    /// How many processes are folded under the process `pid`.
    pub fn hidden_under(&self, pid: u32) -> usize {
        self.process_rows()
            .iter()
            .find(|r| r.info.pid == pid)
            .map_or(0, ProcessRow::hidden)
    }

    /// Whether the table lists programs ([`GuiState::process_groups`])
    /// rather than processes.
    pub fn shows_groups(&self) -> bool {
        self.groups && self.open_group.is_none()
    }

    /// Processes after filtering, added up by name and sorted.
    pub fn process_groups(&self) -> Vec<ProcessGroup> {
        match &self.snapshot {
            Some(snapshot) => process_groups(snapshot, &self.process_query()),
            None => Vec::new(),
        }
    }

    /// The column the table is sorted by, and whether the largest is first.
    pub fn shown_sort(&self) -> (SortKey, bool) {
        if self.shows_groups() {
            group_sort(self.sort_key, self.sort_descending)
        } else {
            (self.sort_key, self.sort_descending)
        }
    }

    /// Sorts by `key`, or reverses the order if it already is the sort key.
    pub fn toggle_sort(&mut self, key: SortKey) {
        (self.sort_key, self.sort_descending) = self.shown_sort();
        if self.sort_key == key {
            self.sort_descending = !self.sort_descending;
        } else {
            self.sort_key = key;
            self.sort_descending = key.descending_by_default();
        }
    }

    /// Starts or stops watching `pid` for its exit (sent to the worker by
    /// [`HostEntry::flush`]).
    pub fn toggle_exit_watch(&mut self, pid: u32) {
        let Some(process) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
        else {
            return;
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.exit_watch.toggle(process, now_ms);
    }

    /// Asks for confirmation before sending `signal` to `pid`.
    pub fn ask_signal(&mut self, pid: u32, name: &str, signal: ProcessSignal) {
        self.confirm = Some(ConfirmSignal {
            pid,
            name: name.to_owned(),
            signal,
        });
    }

    /// Current status message, if still fresh.
    pub fn status(&self) -> Option<&str> {
        self.status
            .as_ref()
            .filter(|(_, at)| at.elapsed() < STATUS_TTL)
            .map(|(msg, _)| msg.as_str())
    }

    /// Shows a status message for a few seconds.
    pub fn set_status(&mut self, message: String) {
        self.status = Some((message, Instant::now()));
    }
}

/// One monitored host: its collector and the state its panels show.
pub struct HostEntry {
    pub spec: HostSpec,
    /// `None` in tests, which feed snapshots directly.
    worker: Option<Worker>,
    pub state: GuiState,
    /// Process limit last sent to the worker (`None` = all processes).
    sent_limit: Option<Option<usize>>,
    /// Watched processes last sent to the worker.
    sent_watch: Option<Vec<u32>>,
    /// Public address lookup last sent to the worker.
    sent_public_ip: Option<Option<PublicIpLookup>>,
}

impl HostEntry {
    /// The name alerts of this host are logged and snoozed under: the
    /// machine's own name for "local", else the configured one.
    fn alert_name(&self) -> Option<String> {
        if self.spec.is_local() {
            Some(self.state.snapshot.as_ref()?.host.hostname.clone())
        } else {
            Some(self.spec.name.clone())
        }
    }

    /// Applies queued events; returns true if a snapshot was among them.
    fn drain(&mut self) -> bool {
        let mut snapshot = false;
        if let Some(worker) = &self.worker {
            while let Some(event) = worker.try_recv() {
                snapshot |= matches!(event, Event::Snapshot(_));
                self.state.apply(event);
            }
        }
        snapshot
    }

    /// Sends queued commands and the wanted process limit to the worker.
    fn flush(&mut self, limit: Option<usize>) {
        let Some(worker) = &self.worker else {
            self.state.commands.clear();
            return;
        };
        for command in self.state.commands.drain(..) {
            worker.send(command);
        }
        if self.sent_limit != Some(limit) {
            worker.send(Command::SetProcessLimit(limit));
            self.sent_limit = Some(limit);
        }
        let pids = self.state.exit_watch.pids();
        if self.sent_watch.as_ref() != Some(&pids) {
            worker.send(Command::WatchProcesses(pids.clone()));
            self.sent_watch = Some(pids);
        }
        let lookup = self.state.config.network.public_ip_lookup();
        if self.sent_public_ip.as_ref() != Some(&lookup) {
            worker.send(Command::SetPublicIp(lookup.clone()));
            self.sent_public_ip = Some(lookup);
        }
    }

    /// What to show before the first snapshot arrives.
    pub fn waiting_message(&self) -> String {
        if self.spec.is_local() {
            "collecting…".to_owned()
        } else {
            format!("connecting to {}…", self.spec.name)
        }
    }
}

/// What the window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// All hosts side by side.
    Overview,
    /// The detailed panels of one host (index into the host list).
    Host(usize),
}

/// The eframe application.
pub struct RigtopApp {
    pub hosts: Vec<HostEntry>,
    pub view: View,
    pub overview: OverviewSettings,
    /// The loaded configuration; `hosts` changes when edited in the GUI.
    config: Config,
    /// Where host changes are saved (`None` if there is no config directory).
    /// Made-up hosts instead of real ones (`--demo`).
    demo: bool,
    config_path: Option<PathBuf>,
    /// Notices edits to the configuration file (`None` without one).
    config_watcher: Option<ConfigWatcher>,
    /// Hosts given with `--host`, which are not saved.
    cli_hosts: Vec<String>,
    remote_command: Option<String>,
    interval: Duration,
    /// `--interval-ms`, over `[sampling] interval`.
    interval_override: Option<Duration>,
    /// Context for waking the UI from new workers; `None` in tests, where
    /// hosts get no worker.
    repaint: Option<egui::Context>,
    pub hosts_dialog: HostsDialog,
    pub sensors_dialog: SensorsDialog,
    update_dialog: UpdateDialog,
    /// Looks for new releases (`None` when `[updates] check = false`).
    release_checker: Option<ReleaseChecker>,
    /// A release that replaced this program, waiting for a restart.
    release_installed: Option<String>,
    /// The release last announced by a desktop notification.
    release_announced: Option<String>,
    /// The running program, taken at startup (see `UpdateJob::start_self`).
    exe: Option<PathBuf>,
    /// Alerts of every host as they appeared and cleared.
    alert_log: AlertLog,
    /// Snoozed alerts, shared with the other front-ends through a file.
    snoozes: Snoozes,
    alert_log_open: bool,
    /// Desktop notifications for new alerts.
    notifier: Notifier,
    /// The widget column (`[[widgets]]`), empty without any.
    pub(crate) widgets: Vec<rigtop_core::widget::Widget>,
    /// Whether the widget column is shown (it can be hidden for room).
    show_widgets: bool,
    graph_span: GraphSpan,
    /// The process table's sort, tree and filters, the same for every host.
    process_view: ProcessView,
    /// The "IP" choice in the network panel, over `[network] show_addresses`
    /// (`None`: as configured).
    show_addresses: Option<bool>,
    tree: Tree<Pane>,
    /// Processes per overview card (hosts not shown in detail send only these).
    overview_processes: usize,
    /// Whether the theme (and restored zoom) has been applied to the context.
    styled: bool,
    /// Zoom restored from the previous run, applied on the first frame.
    initial_zoom: f32,
    /// Current zoom, saved on exit.
    zoom: f32,
}

impl RigtopApp {
    /// Starts one collector per host (this machine, `[[hosts]]` from the
    /// configuration and `extra_hosts` from the command line), each waking
    /// the UI on new data.
    ///
    /// The zoom factor, panel layout and overview settings of the previous
    /// run are restored from eframe's storage when available.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: Config,
        config_path: Option<PathBuf>,
        interval_override: Option<Duration>,
        extra_hosts: &[String],
        remote_command: Option<&str>,
        demo: bool,
    ) -> Self {
        let storage = cc.storage;
        let initial_zoom = storage
            .and_then(|s| eframe::get_value::<f32>(s, ZOOM_KEY))
            .map_or(1.0, |z| z.clamp(MIN_ZOOM, MAX_ZOOM));
        let tree = storage
            .and_then(|s| eframe::get_value::<Tree<Pane>>(s, LAYOUT_KEY))
            .filter(is_complete_layout)
            .unwrap_or_else(default_tree);
        let overview = storage
            .and_then(|s| eframe::get_value::<OverviewSettings>(s, OVERVIEW_KEY))
            .unwrap_or_else(|| OverviewSettings::from_config(&config));
        let mut app = Self::assemble(config, tree, overview, initial_zoom);
        app.config_watcher = config_path.clone().map(ConfigWatcher::new);
        app.config_path = config_path;
        app.cli_hosts = extra_hosts.to_vec();
        app.remote_command = remote_command.map(str::to_owned);
        app.demo = demo;
        app.interval_override = interval_override;
        app.interval = interval_override.unwrap_or(app.config.sampling.poll_interval());
        // Kept between runs; the made-up alerts of --demo are not.
        if !demo && let Some(path) = rigtop_core::view::alert_log_path("gui") {
            app.alert_log = AlertLog::persistent(path);
        }
        if !demo && let Some(path) = rigtop_core::snooze::snooze_path() {
            app.snoozes = Snoozes::persistent(path);
        }
        // No release checks for the demo: nothing to update in a
        // showcase, and a notice would end up in screenshots. None from the
        // Microsoft Store's package either: the Store brings new versions.
        app.release_checker = (app.config.updates.check && !demo && !package::is_packaged())
            .then(|| ReleaseChecker::new(app.config.updates.check_interval()));
        app.repaint = Some(cc.egui_ctx.clone());
        app.graph_span = storage
            .and_then(|s| eframe::get_value::<u64>(s, GRAPH_SPAN_KEY))
            .map_or(GraphSpan::Fit, GraphSpan::from_secs);
        app.show_widgets = storage
            .and_then(|s| eframe::get_value::<bool>(s, WIDGETS_KEY))
            .unwrap_or(true);
        app.show_addresses = storage.and_then(|s| eframe::get_value::<bool>(s, ADDRESSES_KEY));
        app.process_view = storage
            .and_then(|s| eframe::get_value::<ProcessView>(s, PROCESS_VIEW_KEY))
            .unwrap_or_default();
        let repaint = cc.egui_ctx.clone();
        app.widgets = rigtop_core::widget::start_widgets(&app.config.widgets, move || {
            repaint.request_repaint()
        });
        app.update_hosts();
        app
    }

    /// An app without hosts; `update_hosts` (or a test) adds them.
    fn assemble(
        config: Config,
        tree: Tree<Pane>,
        overview: OverviewSettings,
        initial_zoom: f32,
    ) -> Self {
        let notifier = Notifier::new(config.notifications.level);
        Self {
            hosts: Vec::new(),
            view: View::Host(0),
            overview,
            overview_processes: config.overview.processes,
            config,
            config_path: None,
            config_watcher: None,
            demo: false,
            cli_hosts: Vec::new(),
            remote_command: None,
            interval: Duration::from_secs(1),
            interval_override: None,
            repaint: None,
            hosts_dialog: HostsDialog::default(),
            sensors_dialog: SensorsDialog::default(),
            update_dialog: UpdateDialog::default(),
            release_checker: None,
            release_installed: None,
            release_announced: None,
            exe: None,
            alert_log: AlertLog::default(),
            snoozes: Snoozes::default(),
            alert_log_open: false,
            notifier,
            widgets: Vec::new(),
            show_widgets: true,
            graph_span: GraphSpan::default(),
            process_view: ProcessView::default(),
            show_addresses: None,
            tree,
            styled: false,
            initial_zoom,
            zoom: initial_zoom,
        }
    }

    /// Starts collecting from `spec` (no worker in tests).
    fn start_host(&self, spec: HostSpec) -> HostEntry {
        let worker = self.repaint.clone().map(|repaint| {
            let source_config = self.config.clone();
            let kind = spec.kind.clone();
            Worker::spawn_with_notify(
                move || -> Box<dyn DataSource> {
                    match kind {
                        HostKind::Remote(target) => Box::new(RemoteSource::new(target)),
                        HostKind::Local => Box::new(LocalSource::with_config(&source_config)),
                        HostKind::Demo(host) => Box::new(DemoSource::new(host)),
                    }
                },
                self.interval,
                move || repaint.request_repaint(),
            )
        });
        let mut config = self.config.clone();
        config.alerts = spec.alerts.clone();
        let mut state = GuiState::new(config);
        state.config_path = self.config_path.clone();
        state.is_local = spec.is_local();
        state.remote = matches!(spec.kind, HostKind::Remote(_));
        HostEntry {
            spec,
            worker,
            state,
            sent_limit: None,
            sent_watch: None,
            sent_public_ip: None,
        }
    }

    /// Brings the running hosts in line with the configuration and the
    /// command line: unchanged hosts keep their collector and history, new
    /// ones are started and removed ones stopped.
    fn update_hosts(&mut self) {
        let specs = if self.demo {
            rigtop_core::demo::host_specs(&self.config)
        } else {
            host_specs(
                &self.config,
                &self.cli_hosts,
                self.remote_command.as_deref(),
            )
        };
        let shown = match self.view {
            View::Host(index) => self.hosts.get(index).map(|h| h.spec.name.clone()),
            View::Overview => None,
        };
        let names: Vec<String> = self.hosts.iter().map(|h| h.spec.name.clone()).collect();
        let was_multi = self.hosts.len() > 1;
        let mut old = std::mem::take(&mut self.hosts);
        let mut hosts = Vec::with_capacity(specs.len());
        for spec in specs {
            match old
                .iter()
                .position(|h| h.spec.name == spec.name && h.spec.kind == spec.kind)
            {
                Some(position) => {
                    let mut entry = old.swap_remove(position);
                    entry.spec = spec;
                    hosts.push(entry);
                }
                None => hosts.push(self.start_host(spec)),
            }
        }
        // Stopping a worker joins its thread, which can take a while for a
        // host that is still connecting; do not freeze the UI meanwhile.
        let stopped: Vec<Worker> = old.into_iter().filter_map(|h| h.worker).collect();
        if !stopped.is_empty() {
            thread::spawn(move || drop(stopped));
        }
        self.hosts = hosts;
        // The update window knows its hosts by index.
        self.update_dialog.hosts_moved(|index| {
            let name = names.get(index)?;
            self.hosts.iter().position(|h| h.spec.name == *name)
        });
        // Like at startup, the overview opens once there are several hosts
        // and needs at least two; otherwise stay on the same host if it is
        // still there.
        let multi = self.hosts.len() > 1;
        let position = shown.and_then(|name| self.hosts.iter().position(|h| h.spec.name == name));
        self.view = match position {
            Some(index) if was_multi || !multi => View::Host(index),
            _ if multi => View::Overview,
            _ => View::Host(0),
        };
    }

    /// Applies edits to the configuration file, if any (checked at most once
    /// a second; the clock redraws the window that often anyway).
    fn reload_config(&mut self) {
        let Some(result) = self.config_watcher.as_mut().and_then(ConfigWatcher::poll) else {
            return;
        };
        match result {
            Ok(config) => self.apply_config(config),
            Err(err) => {
                // The first line names the file and the problem.
                let reason = err.to_string();
                let reason = reason.lines().next().unwrap_or_default().to_owned();
                for host in &mut self.hosts {
                    host.state
                        .set_status(format!("configuration not applied: {reason}"));
                }
            }
        }
    }

    /// Applies an edited configuration: sensor names, alert thresholds,
    /// notifications and the overview take effect at once; hosts added to
    /// or removed from `[[hosts]]` start or stop (the others keep their
    /// connection and history); widgets and this machine's collector
    /// restart when their settings changed.
    fn apply_config(&mut self, config: Config) {
        let old = std::mem::replace(&mut self.config, config);
        // Before starting hosts, which take the new interval.
        let interval = self
            .interval_override
            .unwrap_or(self.config.sampling.poll_interval());
        if self.interval != interval {
            self.interval = interval;
            for worker in self.hosts.iter().filter_map(|h| h.worker.as_ref()) {
                worker.send(Command::SetInterval(interval));
            }
        }
        self.update_hosts();
        let mut stopped = Vec::new();
        // This machine's collector reads these settings when it starts.
        if old.smart != self.config.smart
            || old.btrfs != self.config.btrfs
            || old.lhm != self.config.lhm
            || old.ups != self.config.ups
            || old.gpu.nvapi != self.config.gpu.nvapi
        {
            for index in 0..self.hosts.len() {
                if self.hosts[index].spec.is_local() {
                    stopped.extend(self.replace_worker(index));
                }
            }
        }
        if !stopped.is_empty() {
            thread::spawn(move || drop(stopped));
        }
        for host in &mut self.hosts {
            host.state.config = self.config.clone();
            host.state.config.alerts = host.spec.alerts.clone();
            host.state.set_status("configuration reloaded".to_owned());
        }
        if old.widgets != self.config.widgets
            && let Some(repaint) = self.repaint.clone()
        {
            self.widgets = rigtop_core::widget::start_widgets(&self.config.widgets, move || {
                repaint.request_repaint()
            });
        }
        if old.updates != self.config.updates {
            self.release_checker =
                (self.config.updates.check && !self.demo && !package::is_packaged())
                    .then(|| ReleaseChecker::new(self.config.updates.check_interval()));
        }
        if old.notifications.level != self.config.notifications.level {
            self.notifier = Notifier::new(self.config.notifications.level);
        }
        // The GUI's own overview choices stay unless the file changed them.
        if old.overview.include_local != self.config.overview.include_local {
            self.overview.include_local = self.config.overview.include_local;
        }
        self.overview_processes = self.config.overview.processes;
    }

    /// Sets the running program (taken at startup), which a self-update
    /// replaces and a restart starts again.
    pub fn with_exe(mut self, exe: Option<PathBuf>) -> Self {
        self.exe = exe;
        self
    }

    /// What the title bar says about releases of rigtop, if anything.
    fn release_note(&mut self) -> Option<ReleaseNote> {
        if let Some(version) = &self.release_installed {
            return Some(ReleaseNote::Installed(version.clone()));
        }
        let version = self.release_checker.as_mut()?.poll()?;
        Some(ReleaseNote::Available(version.to_owned()))
    }

    /// Announces a new release once with a desktop notification (unless
    /// `[updates] notify = false`).
    fn announce_release(&mut self) {
        let Some(ReleaseNote::Available(version)) = self.release_note() else {
            return;
        };
        if self.release_announced.as_deref() != Some(&version) {
            if self.config.updates.notify && self.repaint.is_some() {
                notify::send_release(&version);
            }
            self.release_announced = Some(version);
        }
    }

    /// Starts this program again (to run a newly installed release) and
    /// closes this window.
    fn restart(&mut self, ctx: &egui::Context) {
        let Some(exe) = &self.exe else {
            return;
        };
        match std::process::Command::new(exe)
            .args(std::env::args_os().skip(1))
            .spawn()
        {
            Ok(_) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(err) => {
                let message = format!("cannot restart: {err}");
                for host in &mut self.hosts {
                    host.state.set_status(message.clone());
                }
            }
        }
    }

    /// Gives the host at `index` a new collector (keeping its history) and
    /// returns the old one, which the caller stops.
    fn replace_worker(&mut self, index: usize) -> Option<Worker> {
        let fresh = self.start_host(self.hosts[index].spec.clone());
        let host = &mut self.hosts[index];
        host.sent_limit = None;
        host.sent_watch = None;
        host.sent_public_ip = None;
        std::mem::replace(&mut host.worker, fresh.worker)
    }

    /// Reconnects the host at `index`, e.g. to run an updated agent.
    fn restart_worker(&mut self, index: usize) {
        if index < self.hosts.len()
            && let Some(old) = self.replace_worker(index)
        {
            // Joining could freeze the UI; see `update_hosts`.
            thread::spawn(move || drop(old));
        }
    }

    /// Writes `hosts` to the configuration file and applies them.
    fn save_hosts(&mut self, hosts: Vec<HostConfig>) {
        let Some(path) = self.config_path.clone() else {
            self.hosts_dialog
                .report("no configuration file to save to".to_owned(), false);
            return;
        };
        match Config::save_hosts(&path, &hosts) {
            Ok(()) => {
                if let Some(watcher) = &mut self.config_watcher {
                    watcher.mark_seen();
                }
                self.config.hosts = hosts;
                self.update_hosts();
                self.hosts_dialog
                    .report(format!("saved to {}", path.display()), true);
            }
            Err(err) => self.hosts_dialog.report(format!("not saved: {err}"), false),
        }
    }

    /// Writes sensor names and hidden sensors to the configuration file and
    /// applies them to every host.
    fn save_sensors(&mut self, sensors: SensorConfig) {
        let Some(path) = self.config_path.clone() else {
            self.sensors_dialog
                .report("no configuration file to save to".to_owned(), false);
            return;
        };
        match Config::save_sensors(&path, &sensors) {
            Ok(()) => {
                if let Some(watcher) = &mut self.config_watcher {
                    watcher.mark_seen();
                }
                for host in &mut self.hosts {
                    host.state.config.sensors = sensors.clone();
                }
                self.config.sensors = sensors;
                self.sensors_dialog
                    .report(format!("saved to {}", path.display()), true);
            }
            Err(err) => self
                .sensors_dialog
                .report(format!("not saved: {err}"), false),
        }
    }

    /// Names that cannot be used for a new host: this machine and hosts
    /// from the command line.
    fn fixed_host_names(&self) -> Vec<String> {
        self.hosts
            .iter()
            .filter(|h| {
                h.spec.is_local() || !self.config.hosts.iter().any(|c| c.name == h.spec.name)
            })
            .map(|h| h.spec.name.clone())
            .collect()
    }

    /// Creates the app for `names` (the first one local) without workers;
    /// snapshots come from `state.apply`.
    #[cfg(test)]
    pub fn for_test(config: Config, names: &[&str]) -> Self {
        let overview = OverviewSettings::from_config(&config);
        let mut app = Self::assemble(config, default_tree(), overview, 1.0);
        app.hosts = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                app.start_host(HostSpec {
                    name: (*name).to_owned(),
                    kind: if i == 0 {
                        HostKind::Local
                    } else {
                        HostKind::Remote(rigtop_core::remote::RemoteTarget::ssh(
                            name,
                            "rigtop --agent",
                        ))
                    },
                    sections: app.config.overview.sections.clone(),
                    alerts: app.config.alerts.clone(),
                })
            })
            .collect();
        // With a single host there is nothing to overview: show it directly.
        if app.hosts.len() > 1 {
            app.view = View::Overview;
        }
        app
    }

    /// A single-host app without a worker (tests).
    #[cfg(test)]
    pub fn without_worker(config: Config) -> Self {
        Self::for_test(config, &["local"])
    }

    /// State of the first host (the only one in single-host tests).
    #[cfg(test)]
    pub fn primary(&self) -> &GuiState {
        &self.hosts[0].state
    }

    /// Mutable state of the first host.
    #[cfg(test)]
    pub fn primary_mut(&mut self) -> &mut GuiState {
        &mut self.hosts[0].state
    }

    /// Opens the configuration file (`folder`: its folder), creating it
    /// with every setting commented out if there is none, and says how it
    /// went in the status lines.
    fn open_config(&mut self, folder: bool) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        let result = rigtop_core::config::create_if_missing(&path)
            .map_err(|err| format!("cannot create {}: {err}", path.display()))
            .and_then(|created| {
                if folder {
                    let dir = path.parent().unwrap_or(&path);
                    config_file::open_folder(dir).map(|()| format!("opened {}", dir.display()))
                } else {
                    config_file::open_file(&path).map(|()| {
                        let what = if created { "created" } else { "opened" };
                        format!("{what} {}; saved changes apply at once", path.display())
                    })
                }
            });
        let status = result.unwrap_or_else(|err| err);
        for host in &mut self.hosts {
            host.state.set_status(status.clone());
        }
    }

    /// The remote hosts running an older rigtop that can be updated from
    /// here (not Windows ones).
    fn outdated_agents(&self) -> Vec<usize> {
        self.hosts
            .iter()
            .enumerate()
            .filter(|(_, h)| matches!(h.spec.kind, HostKind::Remote(_)))
            .filter(|(_, h)| {
                h.state.snapshot.as_ref().is_some_and(|s| {
                    rigtop_core::update::updatable(&s.host.rigtop_version, &s.host.os)
                })
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Picks up snoozes made elsewhere and ended snoozes, for every host.
    fn refresh_snoozes(&mut self) {
        self.snoozes.reload();
        let now_ms = now_millis();
        for host in &mut self.hosts {
            if let Some(name) = host.alert_name() {
                host.state.snoozed_keys = self.snoozes.keys(&name, now_ms);
            }
        }
    }

    /// Every host's alerts as they stand, snoozed ones included, for the
    /// alert window.
    fn current_alerts(&self) -> Vec<alert_log::CurrentAlert> {
        let now_ms = now_millis();
        let mut current = Vec::new();
        for host in &self.hosts {
            let (Some(name), Some(snapshot)) = (host.alert_name(), &host.state.snapshot) else {
                continue;
            };
            for alert in rigtop_core::view::alerts_with(snapshot, &host.state.config.alerts) {
                let snoozed = self.snoozes.get(&name, &alert, now_ms).map(|s| s.until_ms);
                current.push(alert_log::CurrentAlert {
                    host: name.clone(),
                    alert,
                    snoozed,
                });
            }
        }
        current
    }

    /// Applies everything the workers have sent since the last call, and
    /// announces alerts that are new in the fresh snapshots, and what the
    /// widgets have to tell.
    fn drain_events(&mut self) {
        let announcements: Vec<_> = self
            .widgets
            .iter()
            .flat_map(rigtop_core::widget::Widget::take_announcements)
            .collect();
        if self.repaint.is_some() && !announcements.is_empty() {
            notify::announce(announcements);
        }
        for host in &mut self.hosts {
            if !host.drain() {
                continue;
            }
            let Some(snapshot) = &host.state.snapshot else {
                continue;
            };
            let alerts = rigtop_core::view::alerts_with(snapshot, &host.state.config.alerts);
            // "local" says little in a notification; use the host name.
            let name = if host.spec.is_local() {
                &snapshot.host.hostname
            } else {
                &host.spec.name
            };
            // This machine's clock, which remote hosts' may not agree with.
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            self.snoozes.prune(name, &alerts, now_ms);
            let (alerts, snoozed) = self.snoozes.split(name, alerts, now_ms);
            host.state.snoozed_keys = self.snoozes.keys(name, now_ms);
            self.alert_log
                .update_snoozed(name, &alerts, &snoozed, now_ms);
            for alert in self.notifier.new_alerts(&host.spec.name, &alerts) {
                // Tests run without workers (and without notifications).
                if self.repaint.is_some() {
                    notify::send(name, &alert);
                }
            }
            // Asked for explicitly: announced whatever the notification level.
            for alert in host.state.exit_watch.check(snapshot, now_ms) {
                if self.repaint.is_some() {
                    notify::send(name, &alert);
                }
                self.alert_log.record(name, alert, now_ms);
            }
        }
    }

    /// Draws one frame.
    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if !self.styled {
            setup_style(&ctx);
            // Context style changes apply from the next frame; this frame's
            // Ui needs the theme too (the default font lacks "▼" etc.).
            ui.set_style(ctx.global_style());
            ctx.set_zoom_factor(self.initial_zoom);
            self.styled = true;
        }
        // Checked every frame: the configuration may have changed.
        ctx.plugin_or_default::<widgets::ColorblindColors>()
            .lock()
            .enabled = self.config.appearance.palette == rigtop_core::config::Palette::Colorblind;
        // Ctrl + mouse wheel (or pinch) zooms the whole UI; egui already
        // handles Ctrl + "+" / "-" / "0" itself.
        let wheel_zoom = ctx.input(|i| i.zoom_delta());
        if wheel_zoom != 1.0 {
            set_zoom(&ctx, ctx.zoom_factor() * wheel_zoom);
        }
        self.zoom = ctx.zoom_factor();
        self.refresh_snoozes();
        self.drain_events();
        let release = self.release_note();
        if let View::Host(index) = self.view
            && index >= self.hosts.len()
        {
            self.view = View::Host(0);
        }

        // Cards and panels alike draw their graphs over the same span.
        let show_addresses = self
            .show_addresses
            .unwrap_or(self.config.network.show_addresses);
        for host in &mut self.hosts {
            host.state.graph_span = self.graph_span;
            host.state.interval = self.interval;
            host.state.show_addresses = show_addresses;
            host.state.set_process_view(self.process_view);
        }
        let mut actions = Vec::new();
        egui::Frame::new()
            .fill(BACKGROUND)
            .inner_margin(Margin::same(4))
            .show(ui, |ui| {
                // Widgets get a column on the right in every view.
                if !self.widgets.is_empty() && self.show_widgets {
                    egui::Panel::right("widget_panel")
                        .resizable(true)
                        .default_size(widget_panel::DEFAULT_WIDTH)
                        .size_range(160.0..=900.0)
                        .frame(egui::Frame::new().fill(BACKGROUND).inner_margin(Margin {
                            left: 6,
                            ..Margin::ZERO
                        }))
                        .show(ui, |ui| widget_panel::show(ui, &self.widgets));
                }
                // Measured before anything is drawn: a row that overflows
                // widens the Ui (egui grows its max_rect to include it), and
                // cards sized from that would reach past the window.
                let content_width = ui.available_width();
                if self.hosts.len() > 1 {
                    self.tab_bar(ui, &mut actions);
                }
                match self.view {
                    View::Overview => {
                        if let Some(open) = overview::show(
                            ui,
                            content_width,
                            &mut self.hosts,
                            &mut self.overview,
                            self.overview_processes,
                        ) {
                            self.view = View::Host(open);
                        }
                    }
                    View::Host(index) => {
                        let single = self.hosts.len() == 1;
                        let host = &mut self.hosts[index];
                        host.state.zoom = self.zoom;
                        // With several hosts the zoom buttons live in the tab bar.
                        host.state.show_zoom = single;
                        host.state.widgets_visible =
                            (!self.widgets.is_empty()).then_some(self.show_widgets);
                        host.state.alerts_unread = self.alert_log.unread();
                        host.state.hidden_panes = hidden_panes(&self.tree);
                        host.state.release = release.clone();
                        if host.state.snapshot.is_none() {
                            waiting_screen(ui, host);
                        } else {
                            // A host without a GPU leaves the panel's room
                            // to the others. Only for this frame: the layout
                            // is shared by all hosts and saved.
                            let no_gpu = host
                                .state
                                .snapshot
                                .as_ref()
                                .is_some_and(|s| s.gpus.is_empty());
                            let skipped = self
                                .tree
                                .tiles
                                .find_pane(&Pane::Gpu)
                                .filter(|&id| no_gpu && self.tree.is_visible(id));
                            if let Some(id) = skipped {
                                self.tree.set_visible(id, false);
                            }
                            let mut behavior = Behavior {
                                state: &mut host.state,
                            };
                            self.tree.ui(&mut behavior, ui);
                            if let Some(id) = skipped {
                                self.tree.set_visible(id, true);
                            }
                        }
                        // A change in this host's process table goes to
                        // every host (next frame) and is kept between runs.
                        self.process_view = host.state.process_view();
                        actions.append(&mut host.state.view_actions);
                    }
                }
            });
        if let View::Host(index) = self.view {
            panels::confirm_dialog(ui.ctx(), &mut self.hosts[index].state);
            panels::details_window(ui.ctx(), &mut self.hosts[index].state);
            lhm_setup::dialog(ui.ctx(), &mut self.hosts[index].state);
        }

        for action in actions {
            match action {
                ViewAction::ZoomIn => set_zoom(&ctx, ctx.zoom_factor() + ZOOM_STEP),
                ViewAction::ZoomOut => set_zoom(&ctx, ctx.zoom_factor() - ZOOM_STEP),
                ViewAction::ZoomReset => set_zoom(&ctx, 1.0),
                ViewAction::ResetLayout => self.tree = default_tree(),
                ViewAction::TogglePane(pane) => {
                    if let Some(id) = self.tree.tiles.find_pane(&pane) {
                        // The other panels share the room of a hidden one.
                        let visible = self.tree.is_visible(id);
                        self.tree.set_visible(id, !visible);
                    }
                }
                ViewAction::EditHosts => self.hosts_dialog.open(),
                ViewAction::OpenConfig => self.open_config(false),
                ViewAction::UpdateAllAgents => {
                    let outdated = self.outdated_agents();
                    if !outdated.is_empty() {
                        self.update_dialog.ask_all(outdated);
                    }
                }
                ViewAction::OpenConfigFolder => self.open_config(true),
                ViewAction::ToggleWidgets => self.show_widgets = !self.show_widgets,
                ViewAction::NextGraphSpan => self.graph_span = self.graph_span.next(),
                ViewAction::ToggleAddresses => {
                    let shown = self
                        .show_addresses
                        .unwrap_or(self.config.network.show_addresses);
                    self.show_addresses = Some(!shown);
                }
                ViewAction::EditSensors => self.sensors_dialog.open(&self.config.sensors),
                ViewAction::ShowAlertLog => self.alert_log_open = true,
                ViewAction::UpdateAgent => {
                    if let View::Host(index) = self.view {
                        self.update_dialog.ask(index, &self.hosts[index].spec.name);
                    }
                }
                ViewAction::SelfUpdate => {
                    if let Some(ReleaseNote::Available(version)) = self.release_note() {
                        self.update_dialog.ask_self(&version);
                    }
                }
                ViewAction::Restart => self.restart(&ctx),
            }
        }
        let fixed = self.fixed_host_names();
        if let Some(hosts) = hosts_dialog::show(
            &ctx,
            &mut self.hosts_dialog,
            &self.config.hosts,
            &fixed,
            self.config_path.as_deref(),
        ) {
            self.save_hosts(hosts);
        }
        // The sensors of the host shown in detail.
        let sensors = match self.view {
            View::Host(index) => self.hosts[index]
                .state
                .snapshot
                .as_ref()
                .and_then(|snapshot| {
                    sensors_dialog::show(
                        &ctx,
                        &mut self.sensors_dialog,
                        snapshot,
                        self.config_path.as_deref(),
                    )
                }),
            View::Overview => None,
        };
        if let Some(sensors) = sensors {
            self.save_sensors(sensors);
        }
        let current = self.current_alerts();
        for (host, alert, snooze) in alert_log::show(
            &ctx,
            &mut self.alert_log_open,
            &mut self.alert_log,
            &current,
        ) {
            let now_ms = now_millis();
            match snooze {
                Some(duration) => self.snoozes.snooze(&host, &alert, duration, now_ms),
                None => self.snoozes.unsnooze(&host, &alert),
            }
        }
        for event in self
            .update_dialog
            .show(&ctx, &self.hosts, self.exe.as_deref())
        {
            match event {
                // The new agent runs from the next connection on.
                UpdateEvent::Reconnect(index) => self.restart_worker(index),
                UpdateEvent::Installed(version) => self.release_installed = Some(version),
                UpdateEvent::Restart => self.restart(&ctx),
            }
        }

        // The host shown in detail sends every process; the others only
        // what an overview card lists.
        for (index, host) in self.hosts.iter_mut().enumerate() {
            let limit = if self.view == View::Host(index) {
                None
            } else {
                Some(self.overview_processes)
            };
            host.flush(limit);
        }
        // Repaint at the next full second so the clock ticks; new data
        // triggers repaints through the workers' notifications.
        let subsec = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |now| u64::from(now.subsec_millis()));
        ui.ctx()
            .request_repaint_after(Duration::from_millis(1000 - subsec.min(999)));
    }

    /// "Overview | local | zefat | ..." with a status dot per host, plus the
    /// zoom controls on the right.
    ///
    /// When the tabs and the buttons do not fit side by side, the tabs wrap
    /// and the buttons get a row of their own below them, rather than being
    /// drawn over the tabs. The decision uses the widths of the last frame
    /// (a frame whose decision changes is discarded and drawn again).
    fn tab_bar(&mut self, ui: &mut Ui, actions: &mut Vec<ViewAction>) {
        let release = self.release_note();
        let width_id = ui.scope_id().with("tab_bar_widths");
        let (tabs_width, buttons_width) = ui
            .data(|d| d.get_temp::<(f32, f32)>(width_id))
            .unwrap_or_default();
        let gap = 12.0;
        let one_row = tabs_width + gap + buttons_width <= ui.available_width();
        let (tabs_now, buttons_now) = if one_row {
            ui.horizontal(|ui| {
                let tabs = self.tabs(ui);
                let buttons = ui
                    .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.tab_buttons(ui, release.as_ref(), actions);
                    })
                    .response
                    .rect
                    .width();
                (tabs, buttons)
            })
            .inner
        } else {
            let tabs = ui.horizontal_wrapped(|ui| self.tabs(ui)).inner;
            // A row of its own, one line high.
            let buttons = ui
                .horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.tab_buttons(ui, release.as_ref(), actions);
                    })
                    .response
                    .rect
                    .width()
                })
                .inner;
            (tabs, buttons)
        };
        // A host added, a new button: draw this frame again if the widths
        // now call for the other layout.
        let fits_now = tabs_now + gap + buttons_now <= ui.available_width();
        if fits_now != one_row {
            ui.ctx().request_discard("tab bar layout");
        }
        ui.data_mut(|d| d.insert_temp(width_id, (tabs_now, buttons_now)));
        ui.add_space(2.0);
    }

    /// The "Overview" tab and one tab per host; returns their width side by
    /// side (also when they wrap).
    fn tabs(&mut self, ui: &mut Ui) -> f32 {
        let spacing = ui.spacing().item_spacing.x;
        let response = ui.add(egui::Button::selectable(
            self.view == View::Overview,
            RichText::new("Overview").strong(),
        ));
        if response.clicked() {
            self.view = View::Overview;
        }
        let mut width = response.rect.width() + 6.0;
        ui.add_space(6.0);
        for (index, host) in self.hosts.iter().enumerate() {
            let (color, status) = overview::host_status(host);
            let selected = self.view == View::Host(index);
            let label = overview::dot_label(color, &host.spec.name, selected);
            let response = ui
                .add(egui::Button::selectable(selected, label))
                .on_hover_text(status);
            if response.clicked() {
                self.view = View::Host(index);
            }
            width += spacing + response.rect.width();
        }
        width
    }

    /// The buttons right of the tabs, laid out from the right.
    fn tab_buttons(
        &self,
        ui: &mut Ui,
        release: Option<&ReleaseNote>,
        actions: &mut Vec<ViewAction>,
    ) {
        overview::zoom_controls(ui, self.zoom, actions);
        ui.add_space(8.0);
        overview::config_button(ui, self.config_path.as_deref(), actions);
        overview::hosts_button(ui, actions);
        if !self.widgets.is_empty() {
            overview::widgets_button(ui, self.show_widgets, actions);
        }
        alert_log::button(ui, self.alert_log.unread(), actions);
        update_dialog::release_button(ui, release, actions);
        update_dialog::agents_button(ui, self.outdated_agents().len(), actions);
    }
}

/// "connecting to zefat…" with the latest connection error under it.
fn waiting_screen(ui: &mut Ui, host: &HostEntry) {
    let error = host.state.connection_error.clone();
    let message = host.waiting_message();
    let offline = host.state.offline_note();
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() / 2.0 - 20.0);
        ui.label(RichText::new(message).color(DIM));
        if let Some(offline) = offline {
            ui.label(RichText::new(offline).color(widgets::BAD));
        }
        if let Some(error) = error {
            ui.label(RichText::new(error).color(widgets::WARN));
        }
    });
}

/// Overview choices made in the GUI, persisted between runs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OverviewSettings {
    /// Whether the local machine gets a card.
    pub include_local: bool,
    /// Whether hosts needing attention come first, once chosen in the GUI
    /// (else `[overview] alerts_first`).
    #[serde(default)]
    pub alerts_first: Option<bool>,
    /// Section order chosen in the GUI per host name, overriding the
    /// configuration.
    pub sections: std::collections::BTreeMap<String, Vec<OverviewSection>>,
}

impl OverviewSettings {
    /// Defaults from the configuration file.
    pub fn from_config(config: &Config) -> Self {
        Self {
            include_local: config.overview.include_local,
            alerts_first: None,
            sections: Default::default(),
        }
    }

    /// Sections for a host: the GUI choice, else the configured order.
    pub fn sections_for(&self, spec: &HostSpec) -> Vec<OverviewSection> {
        self.sections
            .get(&spec.name)
            .cloned()
            .unwrap_or_else(|| spec.sections.clone())
    }
}

impl eframe::App for RigtopApp {
    /// Runs before every frame and also while the window is hidden
    /// (minimized, screen locked), when `ui` is not called. Draining here
    /// keeps the graphs' history going and the event queues short.
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.reload_config();
        self.drain_events();
        self.announce_release();
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, ZOOM_KEY, &self.zoom);
        eframe::set_value(storage, LAYOUT_KEY, &self.tree);
        eframe::set_value(storage, OVERVIEW_KEY, &self.overview);
        eframe::set_value(storage, WIDGETS_KEY, &self.show_widgets);
        eframe::set_value(storage, GRAPH_SPAN_KEY, &self.graph_span.as_secs());
        eframe::set_value(storage, PROCESS_VIEW_KEY, &self.process_view);
        if let Some(shown) = self.show_addresses {
            eframe::set_value(storage, ADDRESSES_KEY, &shown);
        }
    }
}

/// Sets the UI zoom, clamped and rounded to whole percents.
fn set_zoom(ctx: &egui::Context, zoom: f32) {
    let zoom = (zoom.clamp(MIN_ZOOM, MAX_ZOOM) * 100.0).round() / 100.0;
    ctx.set_zoom_factor(zoom);
}

/// Panels of `tree` that are hidden.
fn hidden_panes(tree: &Tree<Pane>) -> Vec<Pane> {
    Pane::ALL
        .into_iter()
        .filter(|pane| {
            tree.tiles
                .find_pane(pane)
                .is_some_and(|id| !tree.is_visible(id))
        })
        .collect()
}

/// Whether a restored layout still contains every panel exactly once (a
/// layout saved by another version might not).
fn is_complete_layout(tree: &Tree<Pane>) -> bool {
    let panes: Vec<Pane> = tree
        .tiles
        .iter()
        .filter_map(|(_, tile)| match tile {
            Tile::Pane(pane) => Some(*pane),
            Tile::Container(_) => None,
        })
        .collect();
    panes.len() == Pane::ALL.len() && Pane::ALL.iter().all(|p| panes.contains(p))
}

/// Dark theme with monospace text everywhere, like a terminal monitor.
fn setup_style(ctx: &egui::Context) {
    ctx.set_visuals(Visuals::dark());
    ctx.all_styles_mut(|style| {
        let size = |s: f32| FontId::monospace(s);
        style.text_styles = [
            (TextStyle::Small, size(11.0)),
            (TextStyle::Body, size(13.0)),
            (TextStyle::Button, size(13.0)),
            (TextStyle::Monospace, size(13.0)),
            (TextStyle::Heading, size(15.0)),
        ]
        .into();
        style.visuals.panel_fill = BACKGROUND;
        style.visuals.window_fill = Color32::from_rgb(30, 30, 40);
        style.visuals.override_text_color = Some(TEXT);
        style.visuals.selection.bg_fill = widgets::SELECTION;
        // Dense rows, like a terminal monitor.
        style.spacing.item_spacing = egui::vec2(6.0, 1.0);
        style.spacing.interact_size.y = 16.0;
        // Selectable labels would swallow clicks meant for table rows.
        style.interaction.selectable_labels = false;
    });
}

/// btop-like default arrangement:
///
/// ```text
/// cpu (22%)
/// mem / gpu / storage / net (45%) | proc (55%)
/// ```
fn default_tree() -> Tree<Pane> {
    let mut tiles = Tiles::default();
    let cpu = tiles.insert_pane(Pane::Cpu);
    let mem = tiles.insert_pane(Pane::Memory);
    let gpu = tiles.insert_pane(Pane::Gpu);
    let storage = tiles.insert_pane(Pane::Storage);
    let net = tiles.insert_pane(Pane::Network);
    let procs = tiles.insert_pane(Pane::Processes);
    let left = tiles.insert_vertical_tile(vec![mem, gpu, storage, net]);
    let bottom = tiles.insert_horizontal_tile(vec![left, procs]);
    let root = tiles.insert_vertical_tile(vec![cpu, bottom]);

    set_shares(&mut tiles, root, &[(cpu, 22.0), (bottom, 78.0)]);
    set_shares(&mut tiles, bottom, &[(left, 45.0), (procs, 55.0)]);
    set_shares(
        &mut tiles,
        left,
        &[(mem, 17.0), (gpu, 27.0), (storage, 27.0), (net, 29.0)],
    );
    Tree::new(Id::unique("rigtop_layout"), root, tiles)
}

/// Sets the relative sizes of the children of a linear container.
fn set_shares(tiles: &mut Tiles<Pane>, container: TileId, shares: &[(TileId, f32)]) {
    if let Some(Tile::Container(Container::Linear(linear))) = tiles.get_mut(container) {
        for &(child, share) in shares {
            linear.shares.set_share(child, share);
        }
    }
}

/// Connects egui_tiles to the panels.
struct Behavior<'a> {
    state: &'a mut GuiState,
}

impl egui_tiles::Behavior<Pane> for Behavior<'_> {
    fn pane_ui(&mut self, ui: &mut Ui, _tile_id: TileId, pane: &mut Pane) -> UiResponse {
        let pane = *pane;
        let mut response = UiResponse::None;
        egui::Frame::new()
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                // The title doubles as the drag handle for rearranging panels.
                let title = ui
                    .horizontal(|ui| {
                        let handle = ui
                            .add(
                                egui::Label::new(
                                    RichText::new(pane.title()).color(pane.color()).strong(),
                                )
                                .sense(Sense::drag()),
                            )
                            .on_hover_cursor(egui::CursorIcon::Grab)
                            .on_hover_text("drag to move this panel");
                        panels::title_extras(ui, pane, self.state);
                        handle
                    })
                    .inner;
                if title.drag_started() {
                    response = UiResponse::DragStarted;
                }
                ui.push_id(pane.title(), |ui| {
                    panels::pane_contents(ui, pane, self.state)
                });
            });
        response
    }

    fn tab_title_for_pane(&mut self, pane: &Pane) -> egui::WidgetText {
        pane.title().into()
    }

    fn simplification_options(&self) -> SimplificationOptions {
        SimplificationOptions {
            // Panels carry their own titles; no tab bars unless the user
            // stacks panels into tabs by dragging.
            all_panes_must_have_tabs: false,
            ..Default::default()
        }
    }

    fn gap_width(&self, _style: &egui::Style) -> f32 {
        4.0
    }
}

/// This machine's clock in milliseconds since the Unix epoch.
fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use rigtop_core::snapshot::{
        BtrfsDeviceStats, BtrfsFilesystem, CpuStats, DiskIo, GpuProcess, GpuStats, HostInfo,
        MemoryStats, NetworkStats, ProcessInfo, RaidStats, SmartDevice,
    };

    fn sample_snapshot() -> Snapshot {
        Snapshot {
            host: HostInfo {
                hostname: "testhost".to_owned(),
                uptime_secs: 3600,
                ..Default::default()
            },
            cpu: CpuStats {
                model: "Test CPU 16-Core".to_owned(),
                total_percent: 23.0,
                per_core_percent: (0..32).map(|i| (i * 3 % 100) as f32).collect(),
                per_core_mhz: vec![4200; 32],
                ..Default::default()
            },
            memory: MemoryStats {
                total_bytes: 96 << 30,
                used_bytes: 12 << 30,
                available_bytes: 84 << 30,
                free_bytes: 20 << 30,
                cached_bytes: Some(60 << 30),
                ..Default::default()
            },
            gpus: vec![GpuStats {
                name: "NVIDIA GeForce RTX 4090".to_owned(),
                utilization_percent: Some(55.0),
                memory_used_bytes: Some(4 << 30),
                memory_total_bytes: Some(24 << 30),
                temperature_c: Some(47.0),
                processes: vec![GpuProcess {
                    pid: 4242,
                    memory_bytes: Some(4 << 30),
                    sm_percent: Some(50.0),
                }],
                ..Default::default()
            }],
            disks: vec![DiskIo {
                name: "nvme0n1".to_owned(),
                temperature_c: Some(57.0),
                ..Default::default()
            }],
            smart: vec![SmartDevice {
                device: "nvme0".to_owned(),
                passed: Some(true),
                percentage_used: Some(3),
                ..Default::default()
            }],
            raid: RaidStats {
                btrfs: vec![BtrfsFilesystem {
                    fsid: "acb63bf0".to_owned(),
                    mount_points: vec!["/".to_owned()],
                    devices: vec!["nvme0n1".to_owned()],
                    device_stats: vec![BtrfsDeviceStats {
                        devid: 1,
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                md: Vec::new(),
                zfs: vec![rigtop_core::snapshot::ZfsPool {
                    name: "tank".to_owned(),
                    state: "DEGRADED".to_owned(),
                    ..Default::default()
                }],
            },
            networks: vec![NetworkStats {
                name: "enp9s0".to_owned(),
                link_speed_mbps: Some(10_000),
                link_up: Some(true),
                addresses: vec!["192.0.2.10/24".to_owned()],
                ..Default::default()
            }],
            processes: vec![
                ProcessInfo {
                    pid: 4242,
                    name: "python".to_owned(),
                    command: "python train.py".to_owned(),
                    cpu_percent: 99.0,
                    memory_bytes: 2 << 30,
                    ..Default::default()
                },
                ProcessInfo {
                    pid: 1,
                    name: "systemd".to_owned(),
                    ..Default::default()
                },
            ],
            process_count: 2,
            ..Default::default()
        }
    }

    fn harness_with(snapshot: Snapshot) -> Harness<'static, RigtopApp> {
        let mut app = RigtopApp::without_worker(Config::default());
        for _ in 0..30 {
            app.primary_mut()
                .apply(Event::Snapshot(Box::new(snapshot.clone())));
        }
        Harness::builder()
            .with_size([1400.0, 900.0])
            .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app)
    }

    #[test]
    fn renders_every_panel() {
        let mut harness = harness_with(sample_snapshot());
        harness.run();
        for label in [
            "cpu",
            "mem",
            "gpu",
            "storage",
            "net",
            "proc",
            "testhost",
            "python",
            "GeForce RTX 4090",
            "errors 0",
            "scrub: no record",
            "wear 3%",
        ] {
            assert!(
                harness.query_all_by_label_contains(label).next().is_some(),
                "missing {label:?}"
            );
        }
    }

    #[test]
    fn network_addresses_can_be_hidden() {
        let mut harness = harness_with(sample_snapshot());
        harness.run();
        assert!(harness.query_by_label_contains("192.0.2.10/24").is_some());
        harness
            .get_by(|node| {
                node.role() == egui::accesskit::Role::CheckBox
                    && node.label().as_deref() == Some("IP")
            })
            .click();
        harness.run();
        assert!(harness.query_by_label_contains("192.0.2.10/24").is_none());
        assert_eq!(harness.state().show_addresses, Some(false));
    }

    #[test]
    fn header_click_sorts_and_context_menu_asks_before_killing() {
        let mut harness = harness_with(sample_snapshot());
        harness.run();
        harness.get_by_label("Pid").click();
        harness.run();
        assert_eq!(harness.state().primary().sort_key, SortKey::Pid);
        assert!(!harness.state().primary().sort_descending);

        harness.get_by_label("python").click_secondary();
        harness.run();
        harness.get_by_label("Kill (SIGKILL)").click();
        harness.run();
        // Nothing is sent until the dialog is confirmed.
        assert!(harness.state().primary().commands.is_empty());
        let confirm = harness
            .state()
            .primary()
            .confirm
            .clone()
            .expect("confirmation dialog");
        assert_eq!((confirm.pid, confirm.signal), (4242, ProcessSignal::Kill));
        harness.get_by_label("cancel").click();
        harness.run();
        assert!(harness.state().primary().confirm.is_none());

        // "Details…" opens a window with the whole command line.
        harness.get_by_label("python").click_secondary();
        harness.run();
        harness.get_by_label("Details…").click();
        harness.run();
        assert_eq!(harness.state().primary().details_pid, Some(4242));
        harness.get_by_label("Running");

        // Watching for the exit: marked in the details, undone the same way.
        harness.get_by_label("python").click_secondary();
        harness.run();
        harness.get_by_label("Notify when it exits").click();
        harness.run();
        assert!(harness.state().primary().exit_watch.contains(4242));
        harness.get_by_label("On exit");
        harness.get_by_label("python").click_secondary();
        harness.run();
        harness.get_by_label("Stop notifying on exit").click();
        harness.run();
        assert!(!harness.state().primary().exit_watch.contains(4242));
    }

    #[test]
    fn ports_in_the_details_and_the_filter() {
        use rigtop_core::snapshot::ListeningPort;
        let port = |port| ListeningPort {
            protocol: "tcp".to_owned(),
            address: "::1".to_owned(),
            port,
        };
        let mut snapshot = sample_snapshot();
        snapshot.processes[0].listening = Some(vec![port(6006)]);
        snapshot.unowned_ports = Some(vec![port(5432)]);
        let pid = snapshot.processes[0].pid;
        let mut harness = harness_with(snapshot);
        harness.state_mut().primary_mut().filter = ":6006".to_owned();
        harness.state_mut().primary_mut().details_pid = Some(pid);
        harness.run();
        harness.get_by_label("Listening");
        harness.get_by_label("tcp [::1]:6006");
        assert_eq!(harness.state().primary().process_rows().len(), 1);
        harness.state_mut().primary_mut().filter = ":5432".to_owned();
        harness.run();
        harness.get_by_label_contains("(root may see it): tcp [::1]:5432");
    }

    #[test]
    fn layout_validation_and_zoom_controls() {
        assert!(is_complete_layout(&default_tree()));
        // A layout missing a panel (e.g. from another version) is rejected.
        let partial = Tree::new_vertical(Id::unique("partial"), vec![Pane::Cpu, Pane::Memory]);
        assert!(!is_complete_layout(&partial));

        let mut harness = harness_with(sample_snapshot());
        harness.run();
        harness.get_by_label("A+").click();
        harness.run();
        assert!((harness.ctx.zoom_factor() - 1.1).abs() < 1e-4);
        harness.get_by_label("A-").click();
        harness.run();
        harness.get_by_label("A-").click();
        harness.run();
        assert!((harness.ctx.zoom_factor() - 0.9).abs() < 1e-4);
        harness.get_by_label("90%").click();
        harness.run();
        assert!((harness.ctx.zoom_factor() - 1.0).abs() < 1e-4);
    }

    fn multi_host_harness() -> Harness<'static, RigtopApp> {
        let mut app = RigtopApp::for_test(Config::default(), &["local", "zefat", "nas"]);
        for host in &mut app.hosts[..2] {
            for _ in 0..5 {
                host.state
                    .apply(Event::Snapshot(Box::new(sample_snapshot())));
            }
        }
        // "nas" never connects: its card shows the error.
        app.hosts[2].state.apply(Event::Error(
            "nas: ssh: Could not resolve hostname nas".to_owned(),
        ));
        Harness::builder()
            .with_size([1400.0, 900.0])
            .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app)
    }

    #[test]
    fn overview_is_the_default_with_several_hosts() {
        let mut harness = multi_host_harness();
        harness.run();
        assert_eq!(harness.state().view, View::Overview);
        for label in [
            "Overview",
            "zefat",
            "nas",
            "Could not resolve hostname",
            "offline for",
            "CPU",
            "GPU0",
            "Mem",
        ] {
            assert!(
                harness.query_all_by_label_contains(label).next().is_some(),
                "missing {label:?}"
            );
        }
        // Hosts not shown in detail only get the top processes.
        assert_eq!(
            harness.state().hosts[1].sent_limit,
            None,
            "no worker in tests"
        );
    }

    #[test]
    fn overview_cards_line_up_their_sections() {
        let mut app = RigtopApp::for_test(Config::default(), &["local", "zefat"]);
        for host in &mut app.hosts {
            for _ in 0..5 {
                host.state
                    .apply(Event::Snapshot(Box::new(sample_snapshot())));
            }
        }
        // A lost connection adds a line above zefat's sections only.
        app.hosts[1]
            .state
            .apply(Event::Error("ssh: connection reset".to_owned()));
        let mut harness = Harness::builder()
            .with_size([1400.0, 900.0])
            .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app);
        harness.run();
        // "Mem" is also a column of the process list: each place a label
        // appears at must be on both cards.
        for label in ["CPU", "GPU0", "Mem", "Program"] {
            let mut tops: Vec<f32> = harness
                .query_all_by_label(label)
                .map(|node| node.rect().top())
                .collect();
            tops.sort_by(f32::total_cmp);
            assert!(
                !tops.is_empty() && tops.len().is_multiple_of(2),
                "{label}: {tops:?}"
            );
            for pair in tops.chunks(2) {
                assert!((pair[0] - pair[1]).abs() < 0.5, "{label}: {tops:?}");
            }
        }
    }

    #[test]
    fn overview_process_columns_stay_put_when_names_change() {
        // Where the columns of a card's process list are, by their titles.
        let positions = |longest: &str| -> Vec<(String, f32, f32)> {
            let mut snapshot = sample_snapshot();
            snapshot.processes[0].name = longest.to_owned();
            let mut app = RigtopApp::for_test(Config::default(), &["local", "zefat"]);
            for host in &mut app.hosts {
                host.state
                    .apply(Event::Snapshot(Box::new(snapshot.clone())));
            }
            let mut harness = Harness::builder()
                .with_size([1400.0, 900.0])
                .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app);
            harness.run();
            let mut found = Vec::new();
            for title in ["Program", "Cpu%", "Gpu%", "VRAM"] {
                let node = harness
                    .query_all_by_label(title)
                    .next()
                    .unwrap_or_else(|| panic!("no {title} column"));
                found.push((title.to_owned(), node.rect().left(), node.rect().right()));
            }
            found
        };
        let short = positions("sh");
        let long = positions("a-program-with-quite-a-long-name-indeed");
        assert_eq!(short, long, "the columns moved with the names");
        // The list spans the card: its last column ends far to the right
        // of where the names start (it used to end after some 35 characters).
        let (program, vram) = (&short[0], &short[3]);
        assert!(vram.2 - program.1 > 500.0, "{short:?}");
    }

    #[test]
    fn clicking_a_tab_opens_the_detail_view() {
        let mut harness = multi_host_harness();
        harness.run();
        // The tab comes first; the card title has the same text.
        harness
            .query_all_by_label_contains("● zefat")
            .next()
            .expect("zefat tab")
            .click();
        harness.run();
        assert_eq!(harness.state().view, View::Host(1));
        // The detail panels of that host are shown.
        assert!(harness.query_all_by_label_contains("proc").next().is_some());
        harness.get_by_label("Overview").click();
        harness.run();
        assert_eq!(harness.state().view, View::Overview);
    }

    #[test]
    fn overview_settings_follow_the_gui() {
        let mut settings = OverviewSettings::from_config(&Config::default());
        let spec = HostSpec {
            name: "nas".to_owned(),
            kind: HostKind::Local,
            sections: vec![OverviewSection::Cpu],
            alerts: Default::default(),
        };
        assert_eq!(settings.sections_for(&spec), vec![OverviewSection::Cpu]);
        settings.sections.insert(
            "nas".to_owned(),
            vec![OverviewSection::Storage, OverviewSection::Cpu],
        );
        assert_eq!(settings.sections_for(&spec)[0], OverviewSection::Storage);

        // Unticking "include this machine" removes the local card.
        let mut harness = multi_host_harness();
        harness.run();
        harness.get_by_label("include this machine").click();
        harness.run();
        assert!(!harness.state().overview.include_local);

        // "alerts first" starts from the configuration (off) and is kept.
        assert_eq!(harness.state().overview.alerts_first, None);
        harness.get_by_label("alerts first").click();
        harness.run();
        assert_eq!(harness.state().overview.alerts_first, Some(true));
        // Old saved settings without it still load.
        let old: OverviewSettings = toml::from_str("include_local = true\n[sections]\n").unwrap();
        assert_eq!(old.alerts_first, None);

        // "config…" shows where the file is (opening it is left to the OS).
        harness.state_mut().config_path =
            Some(PathBuf::from("/home/me/.config/rigtop/config.toml"));
        harness.get_by_label("config…").click();
        harness.run();
        assert!(
            harness
                .query_by_label("/home/me/.config/rigtop/config.toml")
                .is_some()
        );
        assert!(harness.query_by_label("open the file").is_some());
    }

    #[test]
    fn outdated_agents_can_be_updated_together() {
        let mut app = RigtopApp::for_test(Config::default(), &["local", "zefat", "nas"]);
        for (index, version, os) in [
            (0, "0.0.1", "Linux"),
            (1, "0.0.1", "Linux (Ubuntu 26.04)"),
            (2, "0.0.1", "Windows 11 Pro"),
        ] {
            let mut snapshot = sample_snapshot();
            snapshot.host.rigtop_version = version.to_owned();
            snapshot.host.os = os.to_owned();
            app.hosts[index]
                .state
                .apply(Event::Snapshot(Box::new(snapshot)));
        }
        // This machine and the Windows host are not updated from here.
        assert_eq!(app.outdated_agents(), [1]);
        let mut harness = Harness::builder()
            .with_size([1400.0, 900.0])
            .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app);
        harness.run();
        harness.get_by_label("update agents (1)…").click();
        harness.run();
        harness.run();
        assert!(
            harness
                .query_by_label_contains("Update rigtop on zefat (0.0.1)")
                .is_some()
        );
    }

    #[test]
    fn narrow_overview_stays_in_the_window() {
        let mut app = RigtopApp::for_test(Config::default(), &["local", "zefat", "nas"]);
        for (index, host) in app.hosts.iter_mut().enumerate() {
            let mut snapshot = sample_snapshot();
            if index == 1 {
                // An "update agents (1)…" button in the tab bar.
                snapshot.host.rigtop_version = "0.0.1".to_owned();
            }
            host.state.apply(Event::Snapshot(Box::new(snapshot)));
        }
        let width = 700.0;
        let mut harness = Harness::builder()
            .with_size([width, 700.0])
            .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app);
        harness.run();
        harness.run();
        // Each card has a "sections" button at its right edge.
        let rights: Vec<f32> = harness
            .query_all_by_label("sections")
            .map(|node| node.rect().right())
            .collect();
        assert_eq!(rights.len(), 3);
        assert!(rights.iter().all(|&r| r <= width), "{rights:?}");
        // The buttons of the tab bar move below the tabs instead of being
        // drawn over them.
        let button = harness.get_by_label("update agents (1)…").rect();
        for tab in ["Overview", "● local", "● zefat", "● nas"] {
            let tab = harness
                .query_all_by_label_contains(tab)
                .next()
                .expect("tab")
                .rect();
            assert!(!tab.intersects(button), "{tab:?} {button:?}");
        }
    }

    /// An overview of the demo hosts (two rows of two cards), `size` points
    /// at `pixels_per_point`.
    fn demo_overview(size: [f32; 2], pixels_per_point: f32) -> Harness<'static, RigtopApp> {
        use rigtop_core::DataSource;
        use rigtop_core::demo::{DemoHost, DemoSource};
        let mut app =
            RigtopApp::for_test(Config::default(), &["workstation", "laptop", "nas", "nas2"]);
        for host in &mut app.hosts {
            let kind = DemoHost::ALL
                .into_iter()
                .find(|d| d.name() == host.spec.name)
                .unwrap_or(DemoHost::Nas);
            let mut source = DemoSource::new(kind);
            for _ in 0..40 {
                host.state
                    .apply(Event::Snapshot(Box::new(source.poll().unwrap())));
            }
        }
        Harness::builder()
            .with_size(size)
            .with_pixels_per_point(pixels_per_point)
            .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app)
    }

    #[test]
    fn overview_layout_settles_with_fixed_data() {
        // Each card measured its sections with their graphs (rounded to the
        // pixel grid) as text, so each frame's plan undid the one before:
        // the graphs grew and shrank, or came and went, by the frame. At
        // 1250x1020 points the lower row moved by 0.6 points every frame.
        let tops = |harness: &Harness<'_, RigtopApp>| -> Vec<f32> {
            ["CPU", "Mem", "Program", "Net"]
                .iter()
                .flat_map(|label| harness.query_all_by_label(label))
                .map(|node| node.rect().top())
                .collect()
        };
        let mut unsettled = Vec::new();
        for (width, pixels_per_point) in [(1250.0, 1.0), (920.0, 1.36)] {
            for height in (1000..1100).step_by(6) {
                let mut harness = demo_overview([width, height as f32], pixels_per_point);
                harness.run();
                let first = tops(&harness);
                for _ in 0..3 {
                    harness.step();
                    if tops(&harness) != first {
                        unsettled.push((width, height, pixels_per_point));
                        break;
                    }
                }
            }
        }
        assert!(unsettled.is_empty(), "{unsettled:?}");
    }

    #[test]
    fn card_titles_leave_out_what_does_not_fit() {
        // Long notes on every title: drawn from the right edge whatever the
        // room, they ran over the host name, and past the card's left edge
        // they moved the whole card over its neighbor.
        let mut app = RigtopApp::for_test(Config::default(), &["local", "zefat", "gamla", "zion"]);
        for host in &mut app.hosts {
            let mut snapshot = sample_snapshot();
            snapshot.host.hostname = "a-rather-long-hostname".to_owned();
            snapshot.host.rigtop_version = "0.0.1".to_owned();
            snapshot.host.reboot_required = Some("linux-image".to_owned());
            snapshot.link_rtt_ms = Some(1.2);
            host.state.apply(Event::Snapshot(Box::new(snapshot)));
        }
        let width = 1040.0;
        let mut harness = Harness::builder()
            .with_size([width, 860.0])
            .with_pixels_per_point(1.63)
            .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app);
        harness.run();
        harness.run();
        let sections: Vec<egui::Rect> = harness
            .query_all_by_label("sections")
            .map(|node| node.rect())
            .collect();
        assert_eq!(sections.len(), 4);
        for name in ["local", "zefat", "gamla", "zion"] {
            // The card's title (the tab with the same text comes first).
            let title = harness
                .query_all_by_label(&format!("● {name}"))
                .map(|node| node.rect())
                .max_by(|a, b| a.top().total_cmp(&b.top()))
                .expect("card title");
            let row = |rect: &egui::Rect| (rect.center().y - title.center().y).abs() < 4.0;
            let button = sections
                .iter()
                .filter(|r| row(r) && r.left() > title.right())
                .min_by(|a, b| a.left().total_cmp(&b.left()))
                .expect("sections button");
            // This card's notes (the next card's are right of its button).
            let mine = |rect: &egui::Rect| {
                row(rect)
                    && rect.center().x > title.left() - 20.0
                    && rect.center().x < button.right()
            };
            // The notes shown sit between the name and the button.
            for note in [
                "agent 0.0.1",
                "reboot needed",
                "a-rather-long-hostname",
                "1.2ms",
            ] {
                for rect in harness
                    .query_all_by_label(note)
                    .map(|n| n.rect())
                    .filter(mine)
                {
                    assert!(
                        rect.left() >= title.right() && rect.right() <= button.left(),
                        "{name}: {note:?} at {rect:?}, title {title:?}, button {button:?}"
                    );
                }
            }
        }
        // Every card stays in its column: what the cards show starts at
        // the left edge of one of the two columns.
        let mut lefts: Vec<f32> = harness
            .query_all_by_label("CPU")
            .map(|node| node.rect().left().round())
            .collect();
        lefts.sort_by(f32::total_cmp);
        lefts.dedup();
        assert_eq!(lefts.len(), 2, "{lefts:?}");
        assert!(lefts[0] >= 0.0, "{lefts:?}");
        // What is left out shows on the name's hover text: the most important
        // notes stay longest.
        let shown = |note: &str| harness.query_all_by_label(note).next().is_some();
        assert!(shown("reboot needed"));
        assert!(!shown("a-rather-long-hostname") || shown("agent 0.0.1"));
    }

    #[test]
    fn the_process_table_settings_follow_from_host_to_host() {
        let mut app = RigtopApp::for_test(Config::default(), &["local", "zefat"]);
        for host in &mut app.hosts {
            host.state
                .apply(Event::Snapshot(Box::new(sample_snapshot())));
        }
        app.view = View::Host(0);
        let mut harness = Harness::builder()
            .with_size([1400.0, 900.0])
            .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app);
        harness.run();
        harness
            .get_by(|node| {
                node.role() == egui::accesskit::Role::CheckBox
                    && node.label().as_deref() == Some("tree")
            })
            .click();
        harness.run();
        harness.run();
        let app = harness.state();
        // Kept for the next run, and the other host's table follows.
        assert!(app.process_view.tree);
        assert!(app.hosts[1].state.tree);
    }

    #[test]
    fn shows_the_ups_next_to_the_power() {
        let mut snapshot = sample_snapshot();
        snapshot.ups = vec![rigtop_core::snapshot::UpsStats {
            name: "rack".to_owned(),
            model: Some("APC Back-UPS ES 700".to_owned()),
            status: vec!["OL".to_owned(), "CHRG".to_owned()],
            charge_percent: Some(100.0),
            power_w: Some(73.0),
            ..Default::default()
        }];
        let mut harness = harness_with(snapshot);
        harness.run();
        assert!(harness.query_by_label_contains("UPS rack").is_some());
        assert!(harness.query_by_label("100% 73W").is_some());
    }

    #[test]
    fn zfs_pools_show_layout_errors_and_scrub() {
        use rigtop_core::snapshot::{ZfsDevice, ZfsPool};
        let device = |name: &str, depth, checksum| ZfsDevice {
            name: name.to_owned(),
            depth,
            state: "ONLINE".to_owned(),
            checksum_errors: checksum,
            ..Default::default()
        };
        let mut snapshot = sample_snapshot();
        snapshot.raid.zfs = vec![ZfsPool {
            name: "tank".to_owned(),
            state: "ONLINE".to_owned(),
            devices: vec![
                device("raidz1-0", 0, 0),
                device("disk1", 1, 0),
                device("disk2", 1, 491),
                device("disk3", 1, 0),
            ],
            scan: Some(
                "scrub repaired 27.7M in 00:00:00 with 0 errors on Sat Oct 31 19:33:41 2026"
                    .to_owned(),
            ),
            data_errors: Some(442),
            ..Default::default()
        }];
        let mut harness = harness_with(snapshot);
        harness.run();
        for label in [
            "raidz1",
            "errors",
            "442 data errors",
            "disk2: 491 errors",
            "· scrub Oct 31, repaired 27.7M",
        ] {
            assert!(harness.query_by_label(label).is_some(), "missing {label:?}");
        }
    }

    #[test]
    fn container_summary_filters_the_table() {
        let mut snapshot = sample_snapshot();
        snapshot.processes[0].container = Some("app-db-1".to_owned());
        let mut harness = harness_with(snapshot);
        harness.run();
        harness
            .get_by(|node| {
                node.role() == egui::accesskit::Role::CheckBox
                    && node.label().as_deref() == Some("containers")
            })
            .click();
        harness.run();
        assert!(harness.state().primary().show_containers);
        // The summary's button comes before the table's Container cell.
        harness
            .get_by(|node| {
                node.role() == egui::accesskit::Role::Button
                    && node.label().as_deref() == Some("app-db-1")
            })
            .click();
        harness.run();
        assert_eq!(harness.state().primary().filter, "app-db-1");
    }

    /// A snapshot with a program of two processes under a shell.
    fn family_snapshot() -> Snapshot {
        let mut snapshot = sample_snapshot();
        let process = |pid, parent, name: &str, cpu| ProcessInfo {
            pid,
            parent_pid: Some(parent),
            name: name.to_owned(),
            cpu_percent: cpu,
            memory_bytes: 3 << 30,
            ..Default::default()
        };
        snapshot.processes.extend([
            process(500, 1, "shell", 1.0),
            process(501, 500, "worker", 61.0),
            process(502, 500, "worker", 62.0),
        ]);
        snapshot.process_count = 5;
        snapshot
    }

    fn click_checkbox(harness: &mut Harness<'_, RigtopApp>, label: &str) {
        harness
            .get_by(|node| {
                node.role() == egui::accesskit::Role::CheckBox
                    && node.label().as_deref() == Some(label)
            })
            .click();
        harness.run();
        harness.run();
    }

    #[test]
    fn programs_add_up_and_open_their_processes() {
        let mut harness = harness_with(family_snapshot());
        harness.run();
        click_checkbox(&mut harness, "by program");
        assert!(harness.state().process_view.groups, "kept for the next run");
        assert!(harness.query_by_label("4 programs, 5 of 5").is_some());
        assert!(harness.query_by_label("6.0G").is_some(), "summed memory");
        assert!(harness.query_by_label("123.0").is_some(), "summed CPU");

        // Nothing acts on all of a program's processes.
        harness.get_by_label("worker").click_secondary();
        harness.run();
        assert!(harness.query_by_label("Kill (SIGKILL)").is_none());
        harness.get_by_label("worker").click();
        harness.run();
        harness.run();
        // Two rows, and the name over the table.
        assert_eq!(harness.query_all_by_label("worker").count(), 3);
        assert!(harness.query_by_label("shell").is_none());
        harness.get_by_label("‹ all programs").click();
        harness.run();
        harness.run();
        assert!(harness.state().primary().shows_groups());

        // The tree replaces the programs.
        click_checkbox(&mut harness, "tree");
        let state = harness.state().primary();
        assert!(state.tree && !state.groups);
    }

    #[test]
    fn the_tree_folds_and_adds_up() {
        let mut harness = harness_with(family_snapshot());
        harness.run();
        assert!(harness.query_by_label("fold all").is_none(), "tree only");
        click_checkbox(&mut harness, "tree");
        assert_eq!(harness.query_all_by_label("worker").count(), 2);
        harness.state_mut().primary_mut().selected_pid = Some(501);
        harness.get_by_label("fold all").click();
        harness.run();
        harness.run();
        assert_eq!(harness.query_all_by_label("worker").count(), 0);
        assert!(harness.query_by_label(" +2").is_some());
        assert!(harness.query_by_label("124.0").is_some(), "summed CPU");
        assert!(harness.query_by_label("5 of 5").is_some());

        // The menu acts on the one process, and says so.
        harness.get_by_label("shell").click_secondary();
        harness.run();
        let note = "only this process, not the 2 folded under it";
        assert!(harness.query_by_label(note).is_some());
        harness.get_by_label("Terminate (SIGTERM)").click();
        harness.run();
        harness.run();
        assert_eq!(
            harness.state().primary().confirm.as_ref().map(|c| c.pid),
            Some(500)
        );
        assert!(harness.query_by_label(note).is_some(), "in the question");
        harness.get_by_label("cancel").click();
        harness.run();
        harness.run();

        // The mark opens the one row.
        harness.get_by_label(panels::FOLDED).click();
        harness.run();
        harness.run();
        assert_eq!(harness.query_all_by_label("worker").count(), 2);
        // A filter shows the tree unfolded, without marks to click.
        for button in ["unfold all", "fold all"] {
            harness.get_by_label(button).click();
            harness.run();
            harness.run();
        }
        assert_eq!(harness.query_all_by_label("worker").count(), 0);
        harness.state_mut().primary_mut().filter = "worker".to_owned();
        harness.run();
        assert_eq!(harness.query_all_by_label("worker").count(), 2);
        assert!(harness.query_by_label(panels::UNFOLDED).is_none());
    }

    #[test]
    fn alerts_window_snoozes_an_alert() {
        let mut snapshot = sample_snapshot();
        snapshot.failed_units = vec!["backup.service".to_owned()];
        let mut harness = harness_with(snapshot);
        harness.state_mut().alert_log_open = true;
        harness.run();
        let shown = |app: &RigtopApp| {
            let state = app.primary();
            state.alerts(state.snapshot.as_ref().unwrap()).len()
        };
        let before = shown(harness.state());
        assert!(before > 0);
        harness.query_all_by_label("1 hour").next().unwrap().click();
        harness.run();
        harness.run();
        let app = harness.state();
        assert_eq!(app.snoozes.entries().len(), 1);
        assert_eq!(shown(app), before - 1, "left out of cards and dots");
        // The window offers to end it.
        harness.get_by_label("unsnooze").click();
        harness.run();
        harness.run();
        assert!(harness.state().snoozes.entries().is_empty());
        assert_eq!(shown(harness.state()), before);
    }

    #[test]
    fn laptop_shows_soc_power_and_battery() {
        let mut snapshot = sample_snapshot();
        snapshot.power.cpu_package_w = None;
        snapshot.power.igpu_w = Some(6.0);
        snapshot.power.battery = Some(rigtop_core::snapshot::BatteryStats {
            percent: Some(72.0),
            status: "Charging".to_owned(),
            power_w: Some(20.0),
            time_left_secs: Some(2700),
            health_percent: Some(77.0),
        });
        let mut harness = harness_with(snapshot);
        harness.run();
        for label in ["Power SoC", "72% +20W 45m", "health 77%"] {
            assert!(
                harness.query_all_by_label_contains(label).next().is_some(),
                "missing {label:?}"
            );
        }
    }

    #[test]
    fn hints_at_librehardwaremonitor_when_unreachable() {
        let mut snapshot = sample_snapshot();
        snapshot.lhm_error = Some("127.0.0.1:8085: connection refused".to_owned());
        let mut harness = harness_with(snapshot);
        harness.run();
        assert!(
            harness
                .query_all_by_label_contains(rigtop_core::view::LHM_HINT)
                .next()
                .is_some()
        );
    }

    #[test]
    fn librehardwaremonitor_setup_window() {
        let mut snapshot = sample_snapshot();
        snapshot.lhm_error = Some("127.0.0.1:8085: connection refused".to_owned());
        let mut harness = harness_with(snapshot.clone());
        harness.run();
        harness.get_by_label("set up…").click();
        harness.run();
        assert!(harness.query_by_label_contains("127.0.0.1:8085").is_some());
        // The steps run in a thread; outside Windows they fail at once. (On
        // Windows they would really install and start LibreHardwareMonitor.)
        #[cfg(not(windows))]
        {
            harness.get_by_label("set up").click();
            for _ in 0..50 {
                // step, not run: the spinner keeps repainting.
                harness.step();
                if harness.query_by_label_contains("for Windows").is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            harness.run();
            assert!(harness.query_by_label_contains("for Windows").is_some());
            harness.get_by_label("close").click();
        }
        #[cfg(windows)]
        harness.get_by_label("cancel").click();
        harness.run();
        assert!(harness.query_by_label("set up").is_none());

        // Already running: only where to switch the web server on.
        snapshot.processes.push(rigtop_core::snapshot::ProcessInfo {
            pid: 4242,
            name: "LibreHardwareMonitor.exe".to_owned(),
            ..Default::default()
        });
        let mut harness = harness_with(snapshot);
        harness.run();
        harness.get_by_label("set up…").click();
        harness.run();
        assert!(harness.query_by_label_contains("is running").is_some());
        assert!(harness.query_by_label("set up").is_none());
    }

    #[test]
    fn librehardwaremonitor_setup_from_the_store_only_explains() {
        let mut snapshot = sample_snapshot();
        snapshot.lhm_error = Some("127.0.0.1:8085: connection refused".to_owned());
        let mut harness = harness_with(snapshot);
        // As from the Microsoft Store's package.
        harness.state_mut().primary_mut().lhm_setup.guide_only = true;
        harness.run();
        harness.get_by_label("set up…").click();
        harness.run();
        // The steps and a link to the README, but nothing that installs.
        assert!(harness.query_by_label_contains("port 8085").is_some());
        assert!(
            harness
                .query_by_label("How to set it up (README)")
                .is_some()
        );
        assert!(harness.query_by_label("set up").is_none());
    }

    /// A clock and a widget with fixed rows, as a command would print.
    fn sample_widgets() -> Vec<rigtop_core::widget::Widget> {
        use rigtop_core::widget::{Widget, WidgetSource, parse_output};
        let rows = r#"{"rows":[
            {"label":"5h","value":"58% left · 4h23m","gauge":0.58,"gauge_style":"level","level":"ok","hint":"resets Mon 2026-11-16 14:30"},
            {"label":"week","value":"22% left · 4d18h","gauge":0.22,"gauge_style":"level","level":"warn","hint":"resets Fri 2026-11-20 09:00"},
            {"separator":true},
            {"value":"rigtop","heading":true,"level":"ok"},
            {"label":"busy","value":"7a · 1 agent","level":"ok","label_level":"ok"},
            {"label":"  ctx","value":"61% · 606K/1M","gauge":0.61,"gauge_style":"level","level":"ok","label_level":"ok"},
            {"label":"  agent","value":"Explore: find the config loader","level":"ok","label_level":"ok"},
            {"label":"idle","value":"06 · waiting on 1 task · 3m","level":"ok","label_level":"ok"},
            {"label":"  ctx","value":"93% · 930K/1M","gauge":0.93,"gauge_style":"level","level":"bad","label_level":"ok"},
            {"value":"website","heading":true,"level":"warn"},
            {"label":"idle","value":"d8 · your turn · 12m","level":"warn","label_level":"warn"},
            {"label":"  ctx","value":"12% · 24K/200K","gauge":0.12,"gauge_style":"level","level":"warn","label_level":"warn"},
            {"value":"notes","heading":true,"level":"dim"},
            {"label":"idle","value":"5e · your turn · 1h12m","level":"dim","label_level":"dim"},
            {"value":"+2 idle over 2h","level":"dim"}
        ]}"#;
        vec![
            Widget {
                name: "Clock".to_owned(),
                source: WidgetSource::Clock,
            },
            Widget {
                name: "Claude Code".to_owned(),
                source: WidgetSource::Fixed(parse_output(rows)),
            },
        ]
    }

    #[test]
    fn widget_column_shows_clock_and_rows() {
        let mut app = RigtopApp::for_test(Config::default(), &["local", "zefat"]);
        app.widgets = sample_widgets();
        let mut harness = Harness::builder()
            .with_size([1400.0, 900.0])
            .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app);
        harness.run();
        for label in [
            "Clock",
            "Claude Code",
            "58% left · 4h23m",
            "rigtop",
            "your turn",
        ] {
            assert!(
                harness.query_all_by_label_contains(label).next().is_some(),
                "missing {label:?}"
            );
        }
    }

    #[test]
    fn widget_row_shows_its_hint_under_the_pointer() {
        let mut app = RigtopApp::for_test(Config::default(), &["local", "zefat"]);
        app.widgets = sample_widgets();
        let mut harness = Harness::builder()
            .with_size([1400.0, 900.0])
            .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app);
        harness.run();
        let hint = "resets Mon 2026-11-16 14:30";
        assert!(harness.query_by_label(hint).is_none(), "only on hover");
        harness.get_by_label("58% left · 4h23m").hover();
        harness.run();
        assert!(harness.query_by_label(hint).is_some());
    }

    #[test]
    fn widget_column_toggles_from_the_panels_menu() {
        let mut app = RigtopApp::without_worker(Config::default());
        for _ in 0..5 {
            app.primary_mut()
                .apply(Event::Snapshot(Box::new(sample_snapshot())));
        }
        app.widgets = sample_widgets();
        let mut harness = Harness::builder()
            .with_size([1400.0, 900.0])
            .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app);
        harness.run();
        assert!(harness.state().show_widgets);
        harness.get_by_label("panels…").click();
        harness.run();
        let checkbox = egui_kittest::kittest::by()
            .role(egui::accesskit::Role::CheckBox)
            .label("Widgets");
        harness.get(checkbox).click();
        harness.run();
        assert!(!harness.state().show_widgets);
        assert!(
            harness.query_by_label("Claude Code").is_none(),
            "column hidden"
        );
    }

    #[test]
    fn panels_can_be_hidden_and_shown_again() {
        let mut harness = harness_with(sample_snapshot());
        harness.run();
        harness.get_by_label("panels…").click();
        harness.run();
        // "GPU" also appears in the power line: pick the checkbox.
        let checkbox = egui_kittest::kittest::by()
            .role(egui::accesskit::Role::CheckBox)
            .label("GPU");
        harness.get(checkbox).click();
        harness.run();
        let tree = &harness.state().tree;
        assert_eq!(hidden_panes(tree), vec![Pane::Gpu]);
        assert!(
            is_complete_layout(tree),
            "a hidden panel is still in the layout"
        );
        // Without widgets, the menu has no widget column item.
        assert!(
            harness
                .query(
                    egui_kittest::kittest::by()
                        .role(egui::accesskit::Role::CheckBox)
                        .label("Widgets")
                )
                .is_none()
        );
        // "reset layout" brings every panel back.
        harness.state_mut().tree = default_tree();
        harness.run();
        assert!(hidden_panes(&harness.state().tree).is_empty());
    }

    #[test]
    fn a_host_without_a_gpu_has_no_gpu_panel() {
        let mut snapshot = sample_snapshot();
        snapshot.gpus.clear();
        let mut harness = harness_with(snapshot);
        harness.run();
        assert!(harness.query_by_label("no GPU found").is_none());
        // The layout, which other hosts share, still has the panel.
        assert!(hidden_panes(&harness.state().tree).is_empty());
        assert!(is_complete_layout(&harness.state().tree));
    }

    #[test]
    fn new_releases_offer_an_update_and_a_restart() {
        let mut harness = harness_with(sample_snapshot());
        harness.state_mut().update_dialog.ask_self("9.9.9");
        harness.run();
        // Windows only gets directions; elsewhere the update is offered.
        let offered = if cfg!(windows) {
            "cannot be updated from here"
        } else {
            "Update rigtop from"
        };
        assert!(
            harness
                .query_all_by_label_contains(offered)
                .next()
                .is_some()
        );
        harness
            .get_by_label(if cfg!(windows) { "close" } else { "cancel" })
            .click();
        harness.run();
        assert!(
            harness
                .query_all_by_label_contains(offered)
                .next()
                .is_none()
        );

        harness.state_mut().release_installed = Some("9.9.9".to_owned());
        harness.run();
        assert!(
            harness
                .query_all_by_label("restart for rigtop 9.9.9")
                .next()
                .is_some()
        );
    }

    #[test]
    fn older_remote_agents_offer_an_update() {
        let mut snapshot = sample_snapshot();
        snapshot.host.rigtop_version = "0.0.1".to_owned();
        let mut harness = harness_with(snapshot);
        harness.state_mut().primary_mut().remote = true;
        harness.run();
        harness.get_by_label("agent 0.0.1 · update…").click();
        harness.run();
        assert!(
            harness
                .query_all_by_label_contains("Update rigtop on")
                .next()
                .is_some()
        );
        harness.get_by_label("cancel").click();
        harness.run();
        assert!(
            harness
                .query_all_by_label_contains("Update rigtop on")
                .next()
                .is_none()
        );
    }

    #[test]
    fn edited_configuration_applies_to_running_hosts() {
        let mut harness = harness_with(sample_snapshot());
        harness.run();
        let mut config = Config::default();
        config.hosts.push(HostConfig {
            name: "nas".to_owned(),
            ssh: None,
            command: None,
            sections: None,
            alerts: Some(toml::from_str("gpu_warning_celsius = 70").unwrap()),
        });
        config.alerts.cpu_warning_celsius = 80.0;
        harness.state_mut().apply_config(config);
        harness.run();
        let app = harness.state();
        let names: Vec<&str> = app.hosts.iter().map(|h| h.spec.name.as_str()).collect();
        assert_eq!(names, vec!["local", "nas"]);
        assert!(
            app.hosts
                .iter()
                .all(|h| h.state.config.alerts.cpu_warning_celsius == 80.0)
        );
        // The nas has its own GPU threshold.
        let gpu: Vec<f32> = app
            .hosts
            .iter()
            .map(|h| h.state.config.alerts.gpu_warning_celsius)
            .collect();
        assert_eq!(gpu, [85.0, 70.0]);
        assert_eq!(app.hosts[0].state.status(), Some("configuration reloaded"));
        assert!(
            app.hosts[0].state.snapshot.is_some(),
            "a host that stays keeps its data"
        );
    }

    #[test]
    fn hosts_window_adds_and_removes_hosts() {
        use egui::accesskit::Role;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut harness = harness_with(sample_snapshot());
        harness.state_mut().config_path = Some(path.clone());
        harness.run();
        harness.get_by_label("hosts…").click();
        harness.run();
        harness.get_by_label("add host").click();
        harness.run();
        // The first text field is the name; the others are optional.
        // The name field; the process filter is a text field too.
        let name_field = || {
            egui_kittest::kittest::by()
                .role(Role::TextInput)
                .label("Name")
        };
        harness.get(name_field()).click();
        harness.run();
        harness.get(name_field()).type_text("zefat");
        harness.run();
        harness.get_by_label("save").click();
        harness.run();

        let saved = Config::load(&path).unwrap();
        assert_eq!(saved.hosts.len(), 1);
        assert_eq!(saved.hosts[0].name, "zefat");
        assert_eq!(
            saved.hosts[0].ssh, None,
            "the destination defaults to the name"
        );
        let app = harness.state();
        let names: Vec<&str> = app.hosts.iter().map(|h| h.spec.name.as_str()).collect();
        assert_eq!(names, ["local", "zefat"]);
        assert!(
            app.hosts[0].state.snapshot.is_some(),
            "the local host keeps its data"
        );
        assert_eq!(
            app.view,
            View::Overview,
            "several hosts: the overview opens"
        );

        harness.get_by_label("remove").click();
        harness.run();
        assert!(Config::load(&path).unwrap().hosts.is_empty());
        assert_eq!(harness.state().hosts.len(), 1);
        assert_eq!(harness.state().view, View::Host(0));
    }

    #[test]
    fn alert_history_window_lists_alerts_and_marks_them_read() {
        use rigtop_core::view::Alert;
        let mut harness = harness_with(sample_snapshot());
        let full = Alert {
            severity: Severity::Warning,
            text: "/srv 92% full".to_owned(),
        };
        harness
            .state_mut()
            .alert_log
            .update("nas", std::slice::from_ref(&full), 1_000);
        harness.state_mut().alert_log.update("nas", &[], 2_000);
        harness.run();
        harness.get_by_label("alerts 1").click();
        harness.run();
        harness.get_by_label("/srv 92% full");
        harness.get_by_label("cleared: /srv 92% full");
        assert_eq!(harness.state().alert_log.unread(), (0, None));
        harness.get_by_label("alerts…");
    }

    #[test]
    fn sensors_window_names_and_hides_sensors() {
        use egui::accesskit::Role;
        use rigtop_core::snapshot::{Fan, SensorChip, Temperature};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut snapshot = sample_snapshot();
        snapshot.sensors = vec![SensorChip {
            key: "nct6686:nct6683.2592".to_owned(),
            name: "nct6686".to_owned(),
            temperatures: vec![Temperature {
                key: "nct6686:nct6683.2592/temp4".to_owned(),
                label: "temp4".to_owned(),
                celsius: -40.0,
                ..Default::default()
            }],
            fans: vec![Fan {
                key: "nct6686:nct6683.2592/fan2".to_owned(),
                label: "fan2".to_owned(),
                rpm: 1200,
            }],
        }];
        let mut harness = harness_with(snapshot);
        harness.state_mut().config_path = Some(path.clone());
        harness.run();
        harness.get_by_label("sensors…").click();
        harness.run();
        let fan_field = || {
            egui_kittest::kittest::by()
                .role(Role::TextInput)
                .label("fan2")
        };
        harness.get(fan_field()).click();
        harness.run();
        harness.get(fan_field()).type_text("Pump ");
        harness.run();
        // The first channel is the unconnected thermistor: hide it.
        harness.get_all_by_label("show").next().unwrap().click();
        harness.run();
        harness.get_by_label("save").click();
        harness.run();

        let saved = Config::load(&path).unwrap();
        assert_eq!(saved.label_for("nct6686:nct6683.2592/fan2"), Some("Pump"));
        assert!(saved.is_hidden("nct6686:nct6683.2592/temp4"));
        // Applied at once: the fan shows under its new name.
        assert_eq!(harness.state().primary().config.sensors, saved.sensors);
        harness.get_by_label("Pump");
    }

    /// Renders the real machine to a PNG for visual checks:
    /// `RIGTOP_GUI_SCREENSHOT=/tmp/gui.png cargo test -p rigtop-gui -- --ignored screenshot`
    ///
    /// Optional: `RIGTOP_GUI_FILTER` (process filter, e.g. to keep personal
    /// processes out of published images) and `RIGTOP_GUI_SAMPLES` (number of
    /// samples taken 300 ms apart, to fill the graphs; default 20),
    /// `RIGTOP_GUI_SIZE` (window size such as `1000x700`; default 1400x900),
    /// `RIGTOP_GUI_SCALE` (pixels per point such as `1.38`; default 1),
    /// `RIGTOP_GUI_HOSTS` (comma-separated names for an overview) and
    /// `RIGTOP_GUI_CLICK` (comma-separated labels clicked in order, e.g.
    /// `hosts…,add host` to show the hosts window) and `RIGTOP_GUI_DEMO`
    /// (made-up data of `--demo`). With the demo, `RIGTOP_GUI_FRAMES=N`
    /// renders N more frames, one demo sample apart, next to the PNG
    /// (`shot.png` → `shot-000.png`, ...), for an animation.
    #[test]
    #[ignore]
    fn screenshot_local_machine() {
        use rigtop_core::{DataSource, LocalSource};
        let path = std::env::var("RIGTOP_GUI_SCREENSHOT").expect("RIGTOP_GUI_SCREENSHOT");
        let samples: usize = std::env::var("RIGTOP_GUI_SAMPLES")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(20);
        // RIGTOP_GUI_HOSTS=local,zefat,nas renders the overview with this
        // machine's data under every name.
        // RIGTOP_GUI_DEMO=1 uses the made-up hosts of `--demo` instead
        // (named workstation, laptop, nas; all three by default), sampled
        // without waiting, and no configuration file.
        let demo = std::env::var("RIGTOP_GUI_DEMO").is_ok();
        let default_names = if demo {
            "workstation,laptop,nas"
        } else {
            "local"
        };
        let names_env =
            std::env::var("RIGTOP_GUI_HOSTS").unwrap_or_else(|_| default_names.to_owned());
        let names: Vec<&str> = names_env.split(',').collect();
        let mut config = if demo {
            Config::default()
        } else {
            Config::load_default().unwrap_or_default()
        };
        // RIGTOP_GUI_COLORBLIND=1 uses the colorblind palette.
        if std::env::var("RIGTOP_GUI_COLORBLIND").is_ok() {
            config.appearance.palette = rigtop_core::config::Palette::Colorblind;
        }
        let mut app = RigtopApp::for_test(config, &names);
        // Kept for the frames of an animation.
        let mut demo_sources = Vec::new();
        if demo {
            use rigtop_core::demo::{DemoHost, DemoSource};
            for host in &mut app.hosts {
                let kind = DemoHost::ALL
                    .into_iter()
                    .find(|d| d.name() == host.spec.name)
                    .unwrap_or(DemoHost::Workstation);
                let mut source = DemoSource::new(kind);
                for _ in 0..samples {
                    let snapshot = source.poll().unwrap();
                    host.state.apply(Event::Snapshot(Box::new(snapshot)));
                }
                demo_sources.push(source);
            }
        } else {
            let mut source = LocalSource::new();
            for _ in 0..samples {
                std::thread::sleep(Duration::from_millis(300));
                let snapshot = source.poll().unwrap();
                for host in &mut app.hosts {
                    host.state
                        .apply(Event::Snapshot(Box::new(snapshot.clone())));
                }
            }
        }
        // The alert history as drain_events would have filled it.
        let found: Vec<(String, Vec<rigtop_core::view::Alert>)> = app
            .hosts
            .iter()
            .filter_map(|h| {
                let snapshot = h.state.snapshot.as_ref()?;
                let alerts = rigtop_core::view::alerts_with(snapshot, &h.state.config.alerts);
                Some((h.spec.name.clone(), alerts))
            })
            .collect();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        for (name, alerts) in found {
            app.alert_log.update(&name, &alerts, now_ms);
        }
        if std::env::var("RIGTOP_GUI_WIDGETS").is_ok() {
            app.widgets = sample_widgets();
        }
        if let Ok(filter) = std::env::var("RIGTOP_GUI_FILTER") {
            app.primary_mut().filter = filter;
        }
        let size = std::env::var("RIGTOP_GUI_SIZE")
            .ok()
            .and_then(|s| {
                let (w, h) = s.split_once('x')?;
                Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?])
            })
            .unwrap_or([1400.0, 900.0]);
        // RIGTOP_GUI_SCALE=1.38: pixels per point, as with a zoomed window.
        let scale: f32 = std::env::var("RIGTOP_GUI_SCALE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1.0);
        let mut harness = Harness::builder()
            .with_size(size)
            .with_pixels_per_point(scale)
            .build_ui_state(|ui, app: &mut RigtopApp| app.show(ui), app);
        harness.run();
        if let Ok(clicks) = std::env::var("RIGTOP_GUI_CLICK") {
            for label in clicks.split(',') {
                // A menu checkbox wins over text with the same name.
                let checkbox = egui_kittest::kittest::by()
                    .role(egui::accesskit::Role::CheckBox)
                    .label(label);
                match harness.query(checkbox) {
                    Some(node) => node.click(),
                    // The first one: a host's tab before its card.
                    None => harness
                        .query_all_by_label(label)
                        .next()
                        .unwrap_or_else(|| panic!("nothing is labeled {label:?}"))
                        .click(),
                }
                harness.run();
            }
            // Otherwise the last click's pointer and hover stay in the picture.
            harness.remove_cursor();
            harness.run();
        }
        harness
            .render()
            .expect("render")
            .save(&path)
            .expect("save PNG");
        let frames: usize = std::env::var("RIGTOP_GUI_FRAMES")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let stem = path.strip_suffix(".png").unwrap_or(&path).to_owned();
        for frame in 0..frames {
            for (host, source) in harness.state_mut().hosts.iter_mut().zip(&mut demo_sources) {
                let snapshot = source.poll().unwrap();
                host.state.apply(Event::Snapshot(Box::new(snapshot)));
            }
            harness.run();
            harness
                .render()
                .expect("render")
                .save(format!("{stem}-{frame:03}.png"))
                .expect("save PNG");
        }
    }
}
