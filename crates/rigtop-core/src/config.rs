//! User configuration (`config.toml`).
//!
//! The file lives at `<config dir>/rigtop/config.toml`
//! (`~/.config/rigtop/config.toml` on Linux, `%APPDATA%\rigtop\config.toml`
//! on Windows, the package's `LocalState\config.toml` from the Microsoft
//! Store). A missing file means "all defaults".
//!
//! ```toml
//! [sampling]
//! # Time between samples of every host ("500ms", "2s", ...); --interval-ms wins.
//! interval = "1s"
//!
//! [sensors]
//! # Names for sensor channels, keyed by the stable channel key shown in the UI.
//! labels = { "nct6686:nct6683.2592/fan1" = "CPU fan", "nct6686:nct6683.2592/temp1" = "VRM" }
//! # Channels to hide (e.g. unconnected thermistors reading -40 °C).
//! hidden = ["nct6686:nct6683.2592/temp4"]
//!
//! [smart]
//! # Directory with smartctl JSON files written by the root timer.
//! dir = "/var/lib/rigtop/smart"
//!
//! [btrfs]
//! # Directory with btrfs scrub status files copied by the root timer.
//! scrub_dir = "/var/lib/rigtop/btrfs"
//!
//! [alerts]
//! # When readings become alerts (0 turns one off).
//! filesystem_warning_percent = 90
//! filesystem_critical_percent = 97
//! filesystem_full_warning_hours = 24  # full this soon at the last half hour's rate
//! cpu_warning_celsius = 96    # hottest CPU reading
//! gpu_warning_celsius = 85
//! gpu_memory_warning_celsius = 100  # VRAM junction (GeForce: through NvAPI)
//! drive_warning_celsius = 70  # SMART or NVMe sensor
//! network_errors_warning = 1  # interface errors in the last hour (Linux)
//! memory_warning_percent = 90 # memory in use (without cache)
//! swap_warning_percent = 0    # swap in use; off by default
//! memory_ecc_corrected_warning = 1  # corrected ECC errors since boot (Linux EDAC)
//! gpu_memory_warning_percent = 0  # VRAM; off: frameworks reserve most of it
//! memory_pressure_warning_percent = 10  # time tasks waited for memory (Linux)
//! io_pressure_warning_percent = 30      # time all tasks waited for I/O (Linux)
//! ignored_units = []          # failed systemd units not to warn about
//!
//! [notifications]
//! # rigtop-gui: desktop notifications for new alerts ("critical", "warning" or "off").
//! level = "critical"
//!
//! [updates]
//! # Look for new releases on github.com (at startup and every interval:
//! # "30m", "6h", "1d", "1h30m", ...; at least a minute).
//! check = true
//! interval = "1h"
//! notify = true   # rigtop-gui: desktop notification for a new release
//!
//! [watch]
//! # `rigtop --watch`: run a command when an alert appears or clears on any
//! # host, with RIGTOP_HOST, RIGTOP_SEVERITY, RIGTOP_CHANGE, RIGTOP_ALERT and
//! # RIGTOP_MESSAGE in its environment.
//! command = 'curl -s -d "$RIGTOP_MESSAGE" https://ntfy.sh/my-topic'
//! level = "critical"     # or "warning" ("off" runs nothing)
//! cleared = true         # also when an alert goes away
//! interval = "10s"       # time between samples
//! offline_after = "3m"   # a host unreachable this long is a critical alert
//! processes = ["train.py"]  # also tell when these exit, on any host
//!
//! [lhm]
//! # Windows: LibreHardwareMonitor's web server ("" to disable).
//! url = "http://127.0.0.1:8085/data.json"
//!
//! [tui]
//! # Boxes of the host view not to draw (also toggled with `v`).
//! hidden_panels = ["gpu"]
//! show_widgets = true   # the widget column (`w`)
//!
//! [overview]
//! # Sections of each host card, most important first.
//! sections = ["cpu", "gpu", "memory", "processes", "network", "storage"]
//! include_local = true
//! processes = 10
//! alerts_first = false  # true: hosts that need attention first
//!
//! [[hosts]]
//! name = "zefat"
//!
//! [[hosts]]
//! name = "nas"
//! ssh = "admin@nas.local"
//! command = "/usr/local/bin/rigtop --agent"
//! sections = ["storage", "cpu", "network"]
//! [hosts.alerts]       # this host's thresholds, over those of [alerts]
//! filesystem_warning_percent = 95
//!
//! [[widgets]]
//! name = "Clock"
//! builtin = "clock"
//!
//! [[widgets]]
//! name = "Rates"
//! command = "~/bin/rates.sh"   # prints text or JSON rows, see `widget`
//! interval_secs = 60
//! notify = true          # announce changes of what the command watches...
//! sound = true           # ...and play a sound (or a file: "~/bell.wav")
//! notify_min_secs = 60   # only after work of at least this long
//!
//! ```
//!
//! Labels are applied by front-ends rather than by data sources, so that a
//! client monitoring remote hosts uses its own local configuration.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::snapshot::{Fan, Temperature};
use crate::view::SortKey;

/// What a new configuration file starts with: every setting, commented out
/// at its default, with short explanations.
pub const CONFIG_TEMPLATE: &str = include_str!("config_template.toml");

/// Default location of the SMART result files.
pub const DEFAULT_SMART_DIR: &str = "/var/lib/rigtop/smart";
/// Default location of the copied btrfs scrub status files.
pub const DEFAULT_SCRUB_DIR: &str = "/var/lib/rigtop/btrfs";
/// Default address of LibreHardwareMonitor's web server (Windows sensors).
pub const DEFAULT_LHM_URL: &str = "http://127.0.0.1:8085/data.json";

/// Default address of Network UPS Tools' upsd.
pub const DEFAULT_UPS_ADDRESS: &str = "127.0.0.1:3493";

/// Errors while loading or saving the configuration.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read or written.
    #[error("cannot access {path}: {source}")]
    Io {
        /// File that failed.
        path: PathBuf,
        /// Underlying error.
        source: io::Error,
    },
    /// The file is not valid TOML or has unexpected fields.
    #[error("invalid config {path}: {source}")]
    Parse {
        /// File that failed.
        path: PathBuf,
        /// Underlying error.
        source: toml::de::Error,
    },
    /// The configuration could not be serialized.
    #[error("cannot serialize config: {0}")]
    Serialize(#[from] toml::ser::Error),
    /// A host's `alerts` table has a key `[alerts]` does not, or a value of
    /// the wrong type.
    #[error("invalid alerts of host {host} in {path}: {source}")]
    HostAlerts {
        /// File that failed.
        path: PathBuf,
        /// Name of the host.
        host: String,
        /// Underlying error (boxed: it would make every result large).
        source: Box<toml::de::Error>,
    },
    /// The file is not valid TOML, so it cannot be edited in place.
    #[error("cannot edit {path}: {source}")]
    Edit {
        /// File that failed.
        path: PathBuf,
        /// Underlying error.
        source: toml_edit::TomlError,
    },
}

impl ConfigError {
    /// The error on one line with what to fix first, for small spaces:
    /// "line 3: unknown field `srot`, expected one of ... (/path/config.toml)".
    pub fn brief(&self) -> String {
        match self {
            ConfigError::Parse { path, source } => {
                // "TOML parse error at line 3, column 1", if it says where.
                let full = source.to_string();
                let line = full
                    .lines()
                    .next()
                    .and_then(|first| first.split_once(" at line ")?.1.split(',').next())
                    .map(|line| format!("line {line}: "))
                    .unwrap_or_default();
                let message = source.message().replace('\n', " ");
                format!("{line}{message} ({})", path.display())
            }
            ConfigError::HostAlerts { path, host, source } => format!(
                "alerts of host {host}: {} ({})",
                source.message().replace('\n', " "),
                path.display()
            ),
            other => other.to_string(),
        }
    }
}

/// Top-level configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// How often the front-ends take a sample.
    pub sampling: SamplingConfig,
    /// Sensor naming and visibility.
    pub sensors: SensorConfig,
    /// SMART result files.
    pub smart: SmartConfig,
    /// btrfs scrub status files.
    pub btrfs: BtrfsConfig,
    /// LibreHardwareMonitor's web server, the source of temperatures, fans
    /// and CPU power on Windows.
    pub lhm: LhmConfig,
    /// Network UPS Tools' upsd, the source of UPS readings.
    pub ups: UpsConfig,
    /// The multi-host overview.
    pub overview: OverviewConfig,
    /// Colors, of both front-ends.
    pub appearance: AppearanceConfig,
    /// The terminal UI.
    pub tui: TuiConfig,
    /// GPU panels and overview cards.
    pub gpu: GpuConfig,
    /// The network panel.
    pub network: NetworkConfig,
    /// When a reading becomes an alert.
    pub alerts: AlertsConfig,
    /// Desktop notifications for new alerts (GUI).
    pub notifications: NotificationsConfig,
    /// Looking for new rigtop releases.
    pub updates: UpdatesConfig,
    /// Alerts sent by `rigtop --watch`.
    pub watch: WatchConfig,
    /// Remote hosts monitored over SSH (`[[hosts]]` tables).
    pub hosts: Vec<HostConfig>,
    /// Extra panels beside the monitor (`[[widgets]]` tables).
    pub widgets: Vec<WidgetConfig>,
}

/// How often `rigtop` and `rigtop-gui` take a sample of every host
/// (`rigtop --watch` has its own interval in `[watch]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SamplingConfig {
    /// Time between samples; `--interval-ms` takes precedence.
    #[serde(with = "duration_text")]
    pub interval: Duration,
}

impl Default for SamplingConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(1),
        }
    }
}

impl SamplingConfig {
    /// Time between samples; at least [`crate::MIN_POLL_INTERVAL`],
    /// whatever the file says.
    pub fn poll_interval(&self) -> Duration {
        self.interval.max(crate::MIN_POLL_INTERVAL)
    }
}

/// Widgets drawn by rigtop itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuiltinWidget {
    /// The date and a large clock.
    Clock,
}

/// One widget: a built-in one, or a command whose output is shown (see
/// [`crate::widget`] for the output format).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WidgetConfig {
    /// Title of the widget.
    pub name: String,
    /// Shell command printing the content.
    pub command: Option<String>,
    /// Or a built-in widget.
    pub builtin: Option<BuiltinWidget>,
    /// Seconds between runs of the command.
    pub interval_secs: u64,
    /// Seconds after which a run is killed.
    pub timeout_secs: u64,
    /// Show a notification when something the command watches gets into a
    /// state that asks for it (see [`crate::widget::WatchItem`]).
    pub notify: bool,
    /// Play a sound then, with or without a notification.
    pub sound: SoundSetting,
    /// Only after the thing was at work for this many seconds.
    pub notify_min_secs: u64,
}

/// `true` for the system's notification sound, or a file to play instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    untagged,
    expecting = "expected true, false or the path of a sound file"
)]
pub enum SoundSetting {
    Enabled(bool),
    File(String),
}

impl SoundSetting {
    /// What to play, if anything. A leading `~/` is the home directory.
    pub fn sound(&self) -> Option<Sound> {
        match self {
            Self::Enabled(enabled) => enabled.then_some(Sound::Standard),
            Self::File(path) if path.is_empty() => None,
            Self::File(path) => Some(Sound::File(
                path.strip_prefix("~/")
                    .and_then(|rest| Some(std::env::home_dir()?.join(rest)))
                    .unwrap_or_else(|| PathBuf::from(path)),
            )),
        }
    }
}

/// A sound to play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sound {
    /// The one the system uses for notifications.
    Standard,
    File(PathBuf),
}

impl Default for WidgetConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            command: None,
            builtin: None,
            interval_secs: 5,
            timeout_secs: 10,
            notify: false,
            sound: SoundSetting::Enabled(false),
            notify_min_secs: 0,
        }
    }
}

/// A block of information on a host card in the overview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OverviewSection {
    Cpu,
    Gpu,
    Memory,
    Processes,
    Network,
    Storage,
}

impl OverviewSection {
    /// All sections in the default priority order.
    pub const ALL: [OverviewSection; 6] = [
        OverviewSection::Cpu,
        OverviewSection::Gpu,
        OverviewSection::Memory,
        OverviewSection::Processes,
        OverviewSection::Network,
        OverviewSection::Storage,
    ];

    /// Name shown in menus.
    pub fn label(self) -> &'static str {
        match self {
            OverviewSection::Cpu => "CPU",
            OverviewSection::Gpu => "GPU",
            OverviewSection::Memory => "Memory",
            OverviewSection::Processes => "Processes",
            OverviewSection::Network => "Network",
            OverviewSection::Storage => "Storage",
        }
    }
}

/// How the process table is sorted and what it shows. Both front-ends
/// keep it between runs: the TUI in `[tui]`, the GUI with its window state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProcessView {
    pub sort: SortKey,
    /// Largest first (or Z to A).
    pub descending: bool,
    /// Processes under their parents.
    pub tree: bool,
    pub kernel_threads: bool,
    /// The per-container summary above the table.
    pub containers: bool,
    /// Processes added up by name.
    pub groups: bool,
}

impl Default for ProcessView {
    fn default() -> Self {
        Self {
            sort: SortKey::Cpu,
            descending: true,
            tree: false,
            kernel_threads: false,
            containers: false,
            groups: false,
        }
    }
}

/// How the terminal UI and the GUI look.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppearanceConfig {
    /// The colors of states, meters and graphs.
    pub palette: Palette,
}

/// Colors that tell good from bad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Palette {
    /// Green, yellow, red.
    #[default]
    Default,
    /// Blue, yellow, pinkish red: apart for every kind of color blindness
    /// (see [`crate::palette`]).
    Colorblind,
}

/// The colors the terminal UI uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Colors {
    /// 24-bit colors.
    #[default]
    #[serde(rename = "truecolor")]
    Truecolor,
    /// The nearest ones of the 256-color palette, for terminals without
    /// 24-bit colors.
    #[serde(rename = "256")]
    Palette256,
}

/// Settings of the terminal UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TuiConfig {
    /// Boxes of the host view not to draw (`v` toggles them and saves the
    /// choice here). The CPU box is always drawn.
    pub hidden_panels: Vec<OverviewSection>,
    /// Whether the widget column is shown (`w`, or `v` then `w`).
    pub show_widgets: bool,
    /// The process table's sort column (`←` `→`, a click on a header).
    pub sort: SortKey,
    /// Its order (`r`); when left out, the column's natural one (largest
    /// first, names A to Z).
    pub sort_descending: Option<bool>,
    /// The process tree (`e`).
    pub tree: bool,
    /// Kernel threads in the process table (`t`).
    pub kernel_threads: bool,
    /// The per-container summary (`C`).
    pub containers: bool,
    /// Processes added up by name (`G`).
    pub groups: bool,
    /// The colors to use (also `--colors`).
    pub colors: Colors,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            hidden_panels: Vec::new(),
            show_widgets: true,
            sort: SortKey::Cpu,
            sort_descending: None,
            tree: false,
            kernel_threads: false,
            containers: false,
            groups: false,
            colors: Colors::Truecolor,
        }
    }
}

impl TuiConfig {
    /// The process table's settings.
    pub fn process_view(&self) -> ProcessView {
        ProcessView {
            sort: self.sort,
            descending: self
                .sort_descending
                .unwrap_or_else(|| self.sort.descending_by_default()),
            tree: self.tree,
            kernel_threads: self.kernel_threads,
            containers: self.containers,
            groups: self.groups,
        }
    }

    /// Keeps `view`; the order only when it is not the column's natural
    /// one, so the file stays short.
    pub fn set_process_view(&mut self, view: ProcessView) {
        self.sort = view.sort;
        self.sort_descending =
            (view.descending != view.sort.descending_by_default()).then_some(view.descending);
        self.tree = view.tree;
        self.kernel_threads = view.kernel_threads;
        self.containers = view.containers;
        self.groups = view.groups;
    }
}

/// A column of the process list on an overview card, next to the
/// program's name (which is always shown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OverviewProcessColumn {
    /// The command line.
    Command,
    User,
    Cpu,
    Memory,
    /// Disk I/O (reads and writes together).
    Disk,
    /// GPU use; on hosts with a GPU only.
    Gpu,
    /// Video memory; on hosts with a GPU only.
    Vram,
}

impl OverviewProcessColumn {
    /// The columns shown unless `[overview] process_columns` says otherwise.
    pub const DEFAULT: [Self; 4] = [Self::Cpu, Self::Memory, Self::Gpu, Self::Vram];
    /// Every column, in the order they are shown in (that of the host
    /// view's table), whatever the order they are listed in.
    pub const ORDER: [Self; 7] = [
        Self::Command,
        Self::User,
        Self::Cpu,
        Self::Memory,
        Self::Disk,
        Self::Gpu,
        Self::Vram,
    ];

    /// The column's heading.
    pub fn title(self) -> &'static str {
        match self {
            Self::Command => "Command",
            Self::User => "User",
            Self::Cpu => "Cpu%",
            Self::Memory => "Mem",
            Self::Disk => "Disk",
            Self::Gpu => "Gpu%",
            Self::Vram => "VRAM",
        }
    }

    /// Width in characters, the gap to the column before it included
    /// ("1234.5", "1023M", "1023K/s"); the command line takes what is left
    /// (see [`crate::view::overview_process_columns`]).
    pub fn chars(self) -> usize {
        match self {
            Self::Command => 0,
            Self::User => 11,
            Self::Cpu | Self::Memory | Self::Vram => 7,
            Self::Disk => 9,
            Self::Gpu => 6,
        }
    }

    /// Numbers are right-aligned, so that their digits line up.
    pub fn right_aligned(self) -> bool {
        !matches!(self, Self::Command | Self::User)
    }

    /// Whether the column is about GPUs (left out on hosts without one).
    pub fn needs_gpu(self) -> bool {
        matches!(self, Self::Gpu | Self::Vram)
    }
}

/// Settings of the multi-host overview.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OverviewConfig {
    /// Sections shown on each host card, most important first. Sections are
    /// dropped from the end when a card is too small; leaving one out of
    /// the list hides it.
    pub sections: Vec<OverviewSection>,
    /// Whether this machine also gets a card (it always has its own tab).
    pub include_local: bool,
    /// Processes listed per card. Hosts not shown in detail only send this
    /// many, to keep SSH traffic small.
    pub processes: usize,
    /// Columns of that list next to the program's name; a card too narrow
    /// for all of them leaves some out.
    pub process_columns: Vec<OverviewProcessColumn>,
    /// Put hosts that need attention first (unreachable or with critical
    /// alerts, then warnings); the others keep their order. Off by default,
    /// so that cards stay where they are.
    pub alerts_first: bool,
}

impl Default for OverviewConfig {
    fn default() -> Self {
        Self {
            sections: OverviewSection::ALL.to_vec(),
            include_local: true,
            processes: 10,
            process_columns: OverviewProcessColumn::DEFAULT.to_vec(),
            alerts_first: false,
        }
    }
}

/// A remote host to monitor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostConfig {
    /// Name shown in tabs and on the overview card.
    pub name: String,
    /// SSH destination (a `~/.ssh/config` host, `user@host`, ...);
    /// defaults to `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
    /// Command that starts the agent; defaults to `rigtop --agent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Overview sections for this host, overriding `[overview] sections`
    /// (e.g. storage first for a file server).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<OverviewSection>>,
    /// Alert thresholds of this host: the keys given replace those of
    /// `[alerts]` (e.g. a higher CPU temperature for a laptop). Checked when
    /// the file is loaded; see [`Config::alerts_for`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alerts: Option<toml::Table>,
}

impl HostConfig {
    /// A host given only by its SSH destination (e.g. on the command line).
    pub fn from_destination(destination: &str) -> Self {
        Self {
            name: destination.to_owned(),
            ssh: None,
            command: None,
            sections: None,
            alerts: None,
        }
    }

    /// The SSH destination.
    pub fn destination(&self) -> &str {
        self.ssh.as_deref().unwrap_or(&self.name)
    }
}

/// Sensor naming and visibility.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SensorConfig {
    /// User-defined names keyed by channel key (`"<chip key>/fan1"`, `"<chip key>/temp3"`).
    /// A `BTreeMap` keeps the saved file in a stable order.
    pub labels: BTreeMap<String, String>,
    /// Channel keys to hide.
    pub hidden: Vec<String>,
}

/// Where to find SMART results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SmartConfig {
    /// Directory containing one smartctl JSON file per device.
    pub dir: PathBuf,
}

impl Default for SmartConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from(DEFAULT_SMART_DIR),
        }
    }
}

/// Which new alerts the GUI announces with a desktop notification.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyLevel {
    /// No notifications.
    Off,
    /// Warnings and critical alerts.
    Warning,
    /// Critical alerts only (data at risk).
    #[default]
    Critical,
}

/// Thresholds that turn readings into alerts (overview cards, status dots
/// and notifications). 0 turns an alert off. Applied by the front-end, so
/// remote hosts are judged by the viewer's settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlertsConfig {
    /// Filesystem usage (%) for a warning.
    pub filesystem_warning_percent: f64,
    /// Filesystem usage (%) for a critical alert.
    pub filesystem_critical_percent: f64,
    /// A filesystem that will be full within this many hours, at the growth
    /// of the last half hour, is a warning.
    pub filesystem_full_warning_hours: f64,
    /// Hottest CPU reading (°C) for a warning. Desktop Ryzen CPUs run up to
    /// 95 °C under full load by design.
    pub cpu_warning_celsius: f32,
    /// GPU temperature (°C) for a warning.
    pub gpu_warning_celsius: f32,
    /// GPU memory (VRAM junction) temperature (°C) for a warning. GDDR6X
    /// is rated up to about 105 °C and slows down at 110 °C.
    pub gpu_memory_warning_celsius: f32,
    /// Drive temperature (°C, from SMART or the NVMe sensor) for a warning.
    pub drive_warning_celsius: f32,
    /// Receive and transmit errors of a network interface in the last hour
    /// (Linux) for a warning: a bad cable, port or transceiver.
    pub network_errors_warning: u64,
    /// Memory in use (%, page cache not counted) for a warning.
    pub memory_warning_percent: f64,
    /// Swap in use (%) for a warning. Off by default: pages that went out
    /// long ago and are never needed fill swap without slowing anything.
    pub swap_warning_percent: f64,
    /// Corrected ECC errors of the system memory since boot for a warning
    /// (a module that keeps needing corrections may be failing).
    /// Uncorrected errors are always critical.
    pub memory_ecc_corrected_warning: u64,
    /// GPU memory in use (%) for a warning. Off by default: PyTorch, JAX
    /// and TensorFlow reserve most of the VRAM up front, so a busy GPU
    /// always looks full.
    pub gpu_memory_warning_percent: f64,
    /// Share of the last minute (%) in which some task waited for memory
    /// (Linux pressure stall information) for a warning: reclaim or swap
    /// is slowing work down.
    pub memory_pressure_warning_percent: f64,
    /// Share of the last minute (%) in which every runnable task waited for
    /// I/O for a warning. Not "some" task: that is near 100% during any
    /// large copy.
    pub io_pressure_warning_percent: f64,
    /// systemd units whose failure is not worth a warning (e.g. a
    /// `systemd-networkd-wait-online.service` that fails on every boot).
    pub ignored_units: Vec<String>,
}

impl Default for AlertsConfig {
    fn default() -> Self {
        Self {
            filesystem_warning_percent: 90.0,
            filesystem_critical_percent: 97.0,
            filesystem_full_warning_hours: 24.0,
            cpu_warning_celsius: 96.0,
            gpu_warning_celsius: 85.0,
            gpu_memory_warning_celsius: 100.0,
            drive_warning_celsius: 70.0,
            network_errors_warning: 1,
            memory_warning_percent: 90.0,
            swap_warning_percent: 0.0,
            memory_ecc_corrected_warning: 1,
            gpu_memory_warning_percent: 0.0,
            memory_pressure_warning_percent: 10.0,
            io_pressure_warning_percent: 30.0,
            ignored_units: Vec::new(),
        }
    }
}

/// The network panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkConfig {
    /// Show the addresses of the interface shown (the TUI's `i` and the
    /// GUI's "IP" switch them for the moment).
    pub show_addresses: bool,
    /// Also look up each host's public IPv4 address with an outside
    /// service (`public_ip_url`); off by default, as it contacts a third
    /// party.
    pub public_ip: bool,
    /// Service answering with the caller's address as plain text.
    pub public_ip_url: String,
    /// Time between lookups, written like "30m" or "1h".
    #[serde(with = "duration_text")]
    pub public_ip_interval: Duration,
}

/// Default service for [`NetworkConfig::public_ip_url`].
pub const DEFAULT_PUBLIC_IP_URL: &str = "https://api.ipify.org";

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            show_addresses: true,
            public_ip: false,
            public_ip_url: DEFAULT_PUBLIC_IP_URL.to_owned(),
            public_ip_interval: Duration::from_secs(30 * 60),
        }
    }
}

impl NetworkConfig {
    /// The lookup to ask every host's data source for, if any.
    pub fn public_ip_lookup(&self) -> Option<crate::public_ip::PublicIpLookup> {
        (self.public_ip && !self.public_ip_url.is_empty()).then(|| {
            crate::public_ip::PublicIpLookup {
                url: self.public_ip_url.clone(),
                interval: self.public_ip_interval,
            }
        })
    }
}

/// GPU panels and overview cards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GpuConfig {
    /// How an integrated GPU is shown on a host that also has a discrete
    /// one.
    pub integrated: IntegratedGpu,
    /// Read the memory and hotspot temperatures of NVIDIA GeForce cards
    /// through NvAPI (Linux). Its thermal queries are undocumented (but
    /// read-only); this turns them off should a driver misbehave.
    pub nvapi: bool,
}

impl Default for GpuConfig {
    fn default() -> Self {
        Self {
            integrated: IntegratedGpu::default(),
            nvapi: true,
        }
    }
}

/// How an integrated GPU is shown next to a discrete GPU. A host with only
/// an integrated GPU (a laptop, say) always shows it in full.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IntegratedGpu {
    /// One line in the host view, none on overview cards.
    #[default]
    Compact,
    /// Not shown at all (its alerts still are).
    Hide,
    /// Like a discrete GPU.
    Full,
}

/// Desktop notification settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationsConfig {
    pub level: NotifyLevel,
}

/// Looking for new rigtop releases on GitHub.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdatesConfig {
    /// Look for new releases (contacts github.com); `false` never does.
    pub check: bool,
    /// Time between checks (also checked at startup), written like "1h",
    /// "30m", "1d" or "1h30m".
    #[serde(with = "duration_text")]
    pub interval: Duration,
    /// Announce a new release with a desktop notification (GUI), besides
    /// the note in the title.
    pub notify: bool,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self {
            check: true,
            interval: Duration::from_secs(3600),
            notify: true,
        }
    }
}

impl UpdatesConfig {
    /// Time between checks; at least a minute, whatever the file says.
    pub fn check_interval(&self) -> Duration {
        self.interval.max(Duration::from_secs(60))
    }
}

/// `rigtop --watch`: watching every host without a screen and running a
/// command when alerts appear or clear.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WatchConfig {
    /// Shell command run for each change ("" runs nothing; changes are
    /// still printed and kept in the alert history).
    pub command: String,
    /// The least severe alerts the command runs for.
    pub level: NotifyLevel,
    /// Also run the command when an alert clears.
    pub cleared: bool,
    /// Time between samples of each host.
    #[serde(with = "duration_text")]
    pub interval: Duration,
    /// A host that sends nothing this long becomes a critical alert.
    #[serde(with = "duration_text")]
    pub offline_after: Duration,
    /// Time a run of the command may take before it is killed.
    #[serde(with = "duration_text")]
    pub timeout: Duration,
    /// Processes to announce the exit of, on every host, by name or by a
    /// file in their command line (`"train.py"`, `"rsync"`); see
    /// [`crate::view::process_matches`].
    pub processes: Vec<String>,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            command: String::new(),
            level: NotifyLevel::Critical,
            cleared: true,
            interval: Duration::from_secs(10),
            offline_after: Duration::from_secs(180),
            timeout: Duration::from_secs(30),
            processes: Vec::new(),
        }
    }
}

/// Durations written as text: a number and a unit (`ms`, `s`, `m`, `h` or
/// `d`), possibly several, as in "1h30m".
mod duration_text {
    use std::time::Duration;

    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    /// Units in milliseconds, largest first.
    const UNITS: [(&str, u64); 5] = [
        ("d", 86_400_000),
        ("h", 3_600_000),
        ("m", 60_000),
        ("s", 1000),
        ("ms", 1),
    ];

    pub fn serialize<S: Serializer>(duration: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format(*duration))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse(&text).ok_or_else(|| {
            D::Error::custom(format!(
                "invalid duration {text:?}: write a number and ms, s, m, h or d, \
                 e.g. \"500ms\", \"30m\" or \"1h30m\""
            ))
        })
    }

    /// "1h30m" -> 90 minutes; `None` for anything else.
    pub fn parse(text: &str) -> Option<Duration> {
        let text: String = text
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let mut rest = text.as_str();
        if rest.is_empty() {
            return None;
        }
        let mut total = 0u64;
        while !rest.is_empty() {
            // A number, then its unit up to the next number. One without
            // the other ("6", "h") is ambiguous and matches no unit.
            let unit_at = rest.find(|c: char| !c.is_ascii_digit())?;
            let (number, tail) = rest.split_at(unit_at);
            let next = tail
                .find(|c: char| c.is_ascii_digit())
                .unwrap_or(tail.len());
            let (unit, tail) = tail.split_at(next);
            let (_, millis) = UNITS.iter().find(|(name, _)| *name == unit)?;
            let value: u64 = number.parse().ok()?;
            total = total.checked_add(value.checked_mul(*millis)?)?;
            rest = tail;
        }
        Some(Duration::from_millis(total))
    }

    /// 90 minutes -> "1h30m"; whole milliseconds only.
    pub fn format(duration: Duration) -> String {
        let mut millis = duration.as_millis() as u64;
        if millis == 0 {
            return "0s".to_owned();
        }
        let mut text = String::new();
        for (unit, size) in UNITS {
            if millis >= size {
                text.push_str(&format!("{}{unit}", millis / size));
                millis %= size;
            }
        }
        text
    }
}

/// Where to read Windows sensors from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LhmConfig {
    /// `data.json` of LibreHardwareMonitor's "Remote Web Server" (plain
    /// HTTP without authentication); empty to disable.
    pub url: String,
}

impl Default for LhmConfig {
    fn default() -> Self {
        Self {
            url: DEFAULT_LHM_URL.to_owned(),
        }
    }
}

/// Where to read UPSes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpsConfig {
    /// Network UPS Tools' upsd (`host:port`, the port 3493 if left out);
    /// empty to disable. Nothing is shown when nothing listens there.
    pub address: String,
}

impl Default for UpsConfig {
    fn default() -> Self {
        Self {
            address: DEFAULT_UPS_ADDRESS.to_owned(),
        }
    }
}

/// Where to find btrfs scrub results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BtrfsConfig {
    /// Directory with world-readable copies of `scrub.status.<fsid>`.
    pub scrub_dir: PathBuf,
}

impl Default for BtrfsConfig {
    fn default() -> Self {
        Self {
            scrub_dir: PathBuf::from(DEFAULT_SCRUB_DIR),
        }
    }
}

/// Creates the configuration file at `path` from [`CONFIG_TEMPLATE`] if
/// there is none yet (with its directory). Returns true when it did.
pub fn create_if_missing(path: &Path) -> io::Result<bool> {
    if path.exists() {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, CONFIG_TEMPLATE)?;
    Ok(true)
}

impl Config {
    /// Default path of the configuration file, if the platform has a config directory.
    /// From the Microsoft Store's package, the package's `LocalState` folder
    /// (see [`crate::package`]).
    pub fn default_path() -> Option<PathBuf> {
        if let Some(dir) = crate::package::local_state() {
            return Some(dir.join("config.toml"));
        }
        dirs::config_dir().map(|dir| dir.join("rigtop").join("config.toml"))
    }

    /// Loads the configuration from `path`. A missing file yields the defaults.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(ConfigError::Io {
                    path: path.to_owned(),
                    source,
                });
            }
        };
        let config: Self = toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })?;
        // A typo in a host's thresholds fails now, like one in [alerts].
        for host in &config.hosts {
            config
                .alerts_for(host)
                .map_err(|source| ConfigError::HostAlerts {
                    path: path.to_owned(),
                    host: host.name.clone(),
                    source: Box::new(source),
                })?;
        }
        Ok(config)
    }

    /// The alert thresholds of `host`: `[alerts]` with the keys of the
    /// host's own `alerts` table in place of its own.
    pub fn alerts_for(&self, host: &HostConfig) -> Result<AlertsConfig, toml::de::Error> {
        let Some(overrides) = &host.alerts else {
            return Ok(self.alerts.clone());
        };
        // Serializing plain numbers and strings cannot fail.
        let mut merged = toml::Table::try_from(&self.alerts).unwrap_or_default();
        merged.extend(overrides.clone());
        merged.try_into()
    }

    /// Loads from [`Config::default_path`], or returns the defaults when the
    /// platform has no config directory.
    pub fn load_default() -> Result<Self, ConfigError> {
        match Self::default_path() {
            Some(path) => Self::load(&path),
            None => Ok(Self::default()),
        }
    }

    /// Writes the configuration to `path`, creating parent directories.
    ///
    /// The file is written to a temporary sibling and renamed into place, so
    /// a crash never leaves a truncated config behind.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = toml::to_string_pretty(self)?;
        let io_err = |source| ConfigError::Io {
            path: path.to_owned(),
            source,
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io_err)?;
        }
        replace_file(path, &text).map_err(io_err)
    }

    /// Replaces the `[[hosts]]` of the configuration file at `path` with
    /// `hosts`, keeping everything else in the file (other settings,
    /// comments, formatting) untouched. Creates the file if needed.
    ///
    /// Used by the GUI's host editor. The edited file is checked to load as
    /// a valid configuration before it replaces the old one.
    pub fn save_hosts(path: &Path, hosts: &[HostConfig]) -> Result<(), ConfigError> {
        edit_file(path, |document| {
            if hosts.is_empty() {
                document.remove("hosts");
                return Ok(());
            }
            let mut tables = toml_edit::ArrayOfTables::new();
            for host in hosts {
                let mut table = toml_edit::Table::new();
                table["name"] = toml_edit::value(host.name.as_str());
                if let Some(ssh) = &host.ssh {
                    table["ssh"] = toml_edit::value(ssh.as_str());
                }
                if let Some(command) = &host.command {
                    table["command"] = toml_edit::value(command.as_str());
                }
                if let Some(sections) = &host.sections {
                    let mut array = toml_edit::Array::new();
                    for section in sections {
                        // Serialized names match the serde representation.
                        let name = toml::Value::try_from(section)?;
                        if let Some(name) = name.as_str() {
                            array.push(name);
                        }
                    }
                    table["sections"] = toml_edit::value(array);
                }
                if let Some(alerts) = &host.alerts {
                    // Written as [hosts.alerts] under the host's keys.
                    let mut sub = toml_edit::Table::new();
                    for (key, value) in alerts {
                        if let Ok(value) = value.to_string().parse::<toml_edit::Value>() {
                            sub[key.as_str()] = toml_edit::value(value);
                        }
                    }
                    table["alerts"] = toml_edit::Item::Table(sub);
                }
                tables.push(table);
            }
            document["hosts"] = toml_edit::Item::ArrayOfTables(tables);
            Ok(())
        })
    }

    /// Replaces the sensor names and hidden sensors (`[sensors]`) of the
    /// configuration file at `path`, keeping the rest of the file as it is,
    /// like [`Config::save_hosts`]. Names stay an inline table if they were
    /// one.
    ///
    /// Used by the GUI's sensor editor.
    /// Writes `[tui]` (keys left at their defaults are removed), leaving
    /// the rest of the file as it is.
    pub fn save_tui(path: &Path, tui: &TuiConfig) -> Result<(), ConfigError> {
        edit_file(path, |document| {
            if !document.contains_key("tui") {
                if *tui == TuiConfig::default() {
                    return Ok(());
                }
                document["tui"] = toml_edit::table();
            }
            let Some(table) = document["tui"].as_table_like_mut() else {
                // Not a table: loading would have failed already.
                return Ok(());
            };
            if tui.hidden_panels.is_empty() {
                table.remove("hidden_panels");
            } else {
                let names: toml_edit::Array = tui
                    .hidden_panels
                    .iter()
                    .filter_map(|section| {
                        serde_json::to_value(section)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_owned))
                    })
                    .collect();
                table.insert("hidden_panels", toml_edit::value(names));
            }
            if tui.show_widgets {
                table.remove("show_widgets");
            } else {
                table.insert("show_widgets", toml_edit::value(false));
            }
            // The process table: only what differs from the default.
            let defaults = TuiConfig::default();
            if tui.sort == defaults.sort {
                table.remove("sort");
            } else if let Some(name) = serde_json::to_value(tui.sort)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
            {
                table.insert("sort", toml_edit::value(name));
            }
            match tui.sort_descending {
                None => {
                    table.remove("sort_descending");
                }
                Some(descending) => {
                    table.insert("sort_descending", toml_edit::value(descending));
                }
            }
            for (key, on) in [
                ("tree", tui.tree),
                ("kernel_threads", tui.kernel_threads),
                ("containers", tui.containers),
                ("groups", tui.groups),
            ] {
                if on {
                    table.insert(key, toml_edit::value(true));
                } else {
                    table.remove(key);
                }
            }
            Ok(())
        })
    }

    pub fn save_sensors(path: &Path, sensors: &SensorConfig) -> Result<(), ConfigError> {
        edit_file(path, |document| {
            if !document.contains_key("sensors") {
                if sensors.labels.is_empty() && sensors.hidden.is_empty() {
                    return Ok(());
                }
                document["sensors"] = toml_edit::table();
            }
            let Some(table) = document["sensors"].as_table_like_mut() else {
                // Not a table: loading would have failed already.
                return Ok(());
            };
            if sensors.hidden.is_empty() {
                table.remove("hidden");
            } else {
                let hidden: toml_edit::Array = sensors.hidden.iter().map(String::as_str).collect();
                table.insert("hidden", toml_edit::value(hidden));
            }
            let inline = table.get("labels").is_some_and(|l| l.is_inline_table());
            if sensors.labels.is_empty() {
                table.remove("labels");
            } else if inline {
                let labels: toml_edit::InlineTable = sensors
                    .labels
                    .iter()
                    .map(|(k, v)| (k.as_str(), toml_edit::Value::from(v.as_str())))
                    .collect();
                table.insert("labels", toml_edit::value(labels));
            } else {
                let mut labels = toml_edit::Table::new();
                for (key, name) in &sensors.labels {
                    labels[key.as_str()] = toml_edit::value(name.as_str());
                }
                table.insert("labels", toml_edit::Item::Table(labels));
            }
            if table.is_empty() {
                document.remove("sensors");
            }
            Ok(())
        })
    }

    /// Display name of a fan: the user-defined label, or the driver/generic label.
    pub fn fan_label<'a>(&'a self, fan: &'a Fan) -> &'a str {
        self.label_for(&fan.key).unwrap_or(&fan.label)
    }

    /// Display name of a temperature channel.
    pub fn temperature_label<'a>(&'a self, temperature: &'a Temperature) -> &'a str {
        self.label_for(&temperature.key)
            .unwrap_or(&temperature.label)
    }

    /// User-defined label for a channel key, if any.
    pub fn label_for(&self, key: &str) -> Option<&str> {
        self.sensors.labels.get(key).map(String::as_str)
    }

    /// Sets (or, with an empty name, removes) the label of a channel.
    pub fn set_label(&mut self, key: &str, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            self.sensors.labels.remove(key);
        } else {
            self.sensors.labels.insert(key.to_owned(), name.to_owned());
        }
    }

    /// Whether the user chose to hide a channel.
    pub fn is_hidden(&self, key: &str) -> bool {
        self.sensors.hidden.iter().any(|k| k == key)
    }
}

/// Reads the configuration file at `path` (or an empty one), lets `edit`
/// change it with comments and formatting kept, and writes it back if it
/// still loads as a configuration (through a temporary file, so a crash
/// never leaves a truncated file behind).
fn edit_file(
    path: &Path,
    edit: impl FnOnce(&mut toml_edit::DocumentMut) -> Result<(), ConfigError>,
) -> Result<(), ConfigError> {
    let io_err = |source| ConfigError::Io {
        path: path.to_owned(),
        source,
    };
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(io_err(err)),
    };
    let mut document: toml_edit::DocumentMut =
        text.parse().map_err(|source| ConfigError::Edit {
            path: path.to_owned(),
            source,
        })?;
    edit(&mut document)?;
    let edited = document.to_string();
    // Never write a file that rigtop itself could not load afterwards.
    toml::from_str::<Config>(&edited).map_err(|source| ConfigError::Parse {
        path: path.to_owned(),
        source,
    })?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(io_err)?;
    }
    replace_file(path, &edited).map_err(io_err)
}

/// Writes `text` to a temporary sibling of `path` and renames it into place.
/// A symlink (e.g. into a dotfiles repository) stays one, with the file it
/// points to replaced, and the file keeps its permissions.
///
/// The temporary file has a name of its own, so that two front-ends saving
/// at once (the GUI, the TUI, `--watch`) never write into the same one.
pub(crate) fn replace_file(path: &Path, text: &str) -> io::Result<()> {
    static SERIAL: AtomicU32 = AtomicU32::new(0);
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(
        ".{}-{}.tmp",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let tmp = path.with_file_name(name);
    let write = || {
        let mut file = fs::File::create(&tmp)?;
        // Before the contents, which others may not be allowed to read.
        if let Ok(metadata) = fs::metadata(&path) {
            fs::set_permissions(&tmp, metadata.permissions())?;
        }
        file.write_all(text.as_bytes())?;
        drop(file);
        fs::rename(&tmp, &path)
    };
    let result = write();
    if result.is_err() {
        // Nobody else will: the next save picks another name.
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// How often [`ConfigWatcher::poll`] looks at the file.
const WATCH_INTERVAL: Duration = Duration::from_secs(1);

/// How long a changed file must stay the same before it is read.
const SETTLE: Duration = Duration::from_millis(200);

/// Modification time and size of a file.
type Stamp = (Option<SystemTime>, u64);

/// Notices when the configuration file changes, so a running rigtop can
/// apply the edits without a restart.
pub struct ConfigWatcher {
    path: PathBuf,
    /// Modification time and size when last seen (`None`: no file).
    stamp: Option<Stamp>,
    /// A change seen but not read yet: many editors empty the file, then
    /// write it, and an empty one would reset every setting.
    changing: Option<Stamp>,
    last_check: Instant,
    interval: Duration,
}

impl ConfigWatcher {
    /// Watches `path`, taking its current state as already loaded.
    pub fn new(path: PathBuf) -> Self {
        Self {
            stamp: file_stamp(&path),
            changing: None,
            path,
            last_check: Instant::now(),
            interval: WATCH_INTERVAL,
        }
    }

    /// The file being watched.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Takes the file as it is now as already loaded, e.g. after rigtop
    /// itself wrote to it.
    pub fn mark_seen(&mut self) {
        self.stamp = file_stamp(&self.path);
        self.changing = None;
    }

    /// When the file changed since the previous call, its new contents (or
    /// why they cannot be used, e.g. a file saved half-way). `None` when
    /// unchanged, still being written, checked less than a second ago, or
    /// removed: a missing file keeps the configuration in use rather than
    /// resetting it.
    pub fn poll(&mut self) -> Option<Result<Config, ConfigError>> {
        let wait = match self.changing {
            Some(_) => self.interval.min(SETTLE),
            None => self.interval,
        };
        if self.last_check.elapsed() < wait {
            return None;
        }
        self.last_check = Instant::now();
        let stamp = file_stamp(&self.path);
        if stamp == self.stamp || stamp.is_none() {
            self.stamp = stamp;
            self.changing = None;
            return None;
        }
        if stamp != self.changing {
            self.changing = stamp;
            return None;
        }
        let config = Config::load(&self.path);
        let after = file_stamp(&self.path);
        if after != stamp {
            // Written while it was read: once more when it settles.
            self.changing = after;
            return None;
        }
        self.stamp = stamp;
        self.changing = None;
        Some(config)
    }
}

/// Modification time and size of `path`, if it exists.
fn file_stamp(path: &Path) -> Option<Stamp> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.modified().ok(), metadata.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_parses_with_every_setting_uncommented() {
        // Settings are commented as "#key", explanations as "# text".
        let settings: String = CONFIG_TEMPLATE
            .lines()
            .filter_map(|line| line.strip_prefix('#'))
            .filter(|line| !line.starts_with(' ') && !line.is_empty())
            .map(|line| format!("{line}\n"))
            .collect();
        let config: Config = toml::from_str(&settings).unwrap();
        assert_eq!(config.hosts[0].name, "nas");
        // The defaults it shows are the real ones.
        assert_eq!(config.alerts, AlertsConfig::default());
        assert_eq!(config.watch, WatchConfig::default());
        assert_eq!(config.sampling, SamplingConfig::default());
        assert_eq!(config.overview, OverviewConfig::default());
        assert_eq!(config.ups, UpsConfig::default());
        // As written, everything is commented out.
        let empty: Config = toml::from_str(CONFIG_TEMPLATE).unwrap();
        assert_eq!(empty, Config::default());

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("rigtop/config.toml");
        assert!(create_if_missing(&path).unwrap());
        assert!(!create_if_missing(&path).unwrap(), "left as it is");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
    }

    #[test]
    fn hidden_panels_are_saved_and_loaded() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(&path, "# mine\n[alerts]\ncpu_warning_celsius = 90\n").unwrap();
        let tui = TuiConfig {
            hidden_panels: vec![OverviewSection::Gpu, OverviewSection::Network],
            show_widgets: false,
            ..Default::default()
        };
        Config::save_tui(&path, &tui).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# mine"), "{text}");
        let config = Config::load(&path).unwrap();
        assert_eq!(
            config.tui.hidden_panels,
            vec![OverviewSection::Gpu, OverviewSection::Network]
        );
        assert!(!config.tui.show_widgets);
        assert_eq!(config.alerts.cpu_warning_celsius, 90.0);
        Config::save_tui(&path, &TuiConfig::default()).unwrap();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.tui, TuiConfig::default());
        assert!(!fs::read_to_string(&path).unwrap().contains("show_widgets"));
    }

    #[test]
    fn the_process_table_is_kept_in_tui() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(&path, "# mine\n[tui]\nshow_widgets = false\n").unwrap();
        let mut tui = Config::load(&path).unwrap().tui;
        assert_eq!(tui.process_view(), ProcessView::default());

        // Sorted by name in its natural order (A to Z), as a tree.
        tui.set_process_view(ProcessView {
            sort: SortKey::Name,
            descending: false,
            tree: true,
            groups: true,
            ..Default::default()
        });
        Config::save_tui(&path, &tui).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("sort = \"name\""), "{text}");
        assert!(text.contains("tree = true"), "{text}");
        assert!(!text.contains("sort_descending"), "natural order: {text}");
        assert!(!text.contains("kernel_threads"), "default: {text}");
        let loaded = Config::load(&path).unwrap().tui;
        assert_eq!(loaded.process_view().sort, SortKey::Name);
        assert!(!loaded.process_view().descending && loaded.tree);
        assert!(loaded.process_view().groups);
        assert!(!loaded.show_widgets, "the rest stays");

        // Memory, smallest first: the order is written down.
        tui.set_process_view(ProcessView {
            sort: SortKey::Memory,
            descending: false,
            ..Default::default()
        });
        Config::save_tui(&path, &tui).unwrap();
        let loaded = Config::load(&path).unwrap().tui;
        assert_eq!(loaded.sort_descending, Some(false));
        assert!(!loaded.process_view().descending);
        assert!(!fs::read_to_string(&path).unwrap().contains("tree"));

        // Back to the default: nothing left of it.
        tui.set_process_view(ProcessView::default());
        Config::save_tui(&path, &tui).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("sort"), "{text}");
    }

    #[test]
    fn terminal_colors_are_chosen_and_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        assert_eq!(TuiConfig::default().colors, Colors::Truecolor);
        fs::write(&path, "[tui]\ncolors = \"256\"\n").unwrap();
        let tui = Config::load(&path).unwrap().tui;
        assert_eq!(tui.colors, Colors::Palette256);
        // What the keys change is saved next to it.
        Config::save_tui(&path, &TuiConfig { tree: true, ..tui }).unwrap();
        let tui = Config::load(&path).unwrap().tui;
        assert!(tui.tree && tui.colors == Colors::Palette256);
        assert!(toml::from_str::<Config>("[tui]\ncolors = \"16\"\n").is_err());
    }

    #[test]
    fn watch_settings() {
        let config: Config = toml::from_str(
            "[watch]\ncommand = \"notify-send x\"\nlevel = \"warning\"\ninterval = \"30s\"\n",
        )
        .unwrap();
        assert_eq!(config.watch.command, "notify-send x");
        assert_eq!(config.watch.level, NotifyLevel::Warning);
        assert!(config.watch.cleared);
        assert_eq!(config.watch.interval, Duration::from_secs(30));
        assert_eq!(config.watch.offline_after, Duration::from_secs(180));
        assert!(toml::from_str::<Config>("[watch]\ncomand = \"x\"\n").is_err());
    }

    #[test]
    fn update_checks_can_be_tuned_or_turned_off() {
        let config: Config =
            toml::from_str("[updates]\ninterval = \"6h\"\nnotify = false\n").unwrap();
        assert!(config.updates.check);
        assert_eq!(
            config.updates.check_interval(),
            Duration::from_secs(6 * 3600)
        );
        assert!(!config.updates.notify);
        let config: Config =
            toml::from_str("[updates]\ncheck = false\ninterval = \"10s\"\n").unwrap();
        assert!(!config.updates.check);
        assert_eq!(
            config.updates.check_interval(),
            Duration::from_secs(60),
            "at least a minute"
        );
        let error = toml::from_str::<Config>("[updates]\ninterval = \"6 hours\"\n").unwrap_err();
        assert!(error.to_string().contains("invalid duration"), "{error}");
    }

    #[test]
    fn the_sampling_interval_is_read_and_kept_above_the_minimum() {
        let interval = |text: &str| {
            toml::from_str::<Config>(text)
                .unwrap()
                .sampling
                .poll_interval()
        };
        assert_eq!(interval(""), Duration::from_secs(1));
        assert_eq!(
            interval("[sampling]\ninterval = \"500ms\"\n"),
            Duration::from_millis(500)
        );
        assert_eq!(
            interval("[sampling]\ninterval = \"1ms\"\n"),
            crate::MIN_POLL_INTERVAL
        );
    }

    #[test]
    fn durations_read_and_write_as_text() {
        let minutes = |m: u64| Some(Duration::from_secs(m * 60));
        assert_eq!(duration_text::parse("30m"), minutes(30));
        assert_eq!(duration_text::parse("1h30m"), minutes(90));
        assert_eq!(duration_text::parse("1h 30m"), minutes(90));
        assert_eq!(duration_text::parse("1d"), minutes(24 * 60));
        assert_eq!(duration_text::parse("2H"), minutes(120));
        let millis = |ms: u64| Some(Duration::from_millis(ms));
        assert_eq!(duration_text::parse("500ms"), millis(500));
        assert_eq!(duration_text::parse("1s 500 ms"), millis(1500));
        assert_eq!(duration_text::parse("1m5s"), millis(65_000));
        for bad in ["", "6", "h", "1.5h", "1w", "-1h", "6 hours", "1h30", "5sm"] {
            assert_eq!(duration_text::parse(bad), None, "{bad:?}");
        }
        assert_eq!(duration_text::format(Duration::from_secs(5400)), "1h30m");
        assert_eq!(duration_text::format(Duration::from_secs(86_400)), "1d");
        assert_eq!(
            duration_text::format(Duration::from_millis(1500)),
            "1s500ms"
        );
        assert_eq!(duration_text::format(Duration::from_millis(250)), "250ms");
        // The defaults survive saving and loading.
        let text = toml::to_string(&Config::default()).unwrap();
        assert!(text.contains("interval = \"1h\""), "{text}");
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), Config::default());
    }

    #[test]
    fn watcher_reports_edits_once() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(&path, "[alerts]\ncpu_warning_celsius = 90\n").unwrap();
        let mut watcher = ConfigWatcher::new(path.clone());
        watcher.interval = Duration::ZERO;
        assert!(
            watcher.poll().is_none(),
            "the initial file counts as loaded"
        );

        // A different size, so the change shows even where file times are coarse.
        fs::write(&path, "[alerts]\ncpu_warning_celsius = 100\n").unwrap();
        assert!(watcher.poll().is_none(), "it may still be being written");
        let config = watcher.poll().unwrap().unwrap();
        assert_eq!(config.alerts.cpu_warning_celsius, 100.0);
        assert!(watcher.poll().is_none(), "reported once");

        fs::write(&path, "[alerts\n").unwrap();
        assert!(watcher.poll().is_none());
        assert!(
            watcher.poll().unwrap().is_err(),
            "a broken file is an error"
        );
        fs::remove_file(&path).unwrap();
        assert!(
            watcher.poll().is_none(),
            "removing the file changes nothing"
        );
    }

    #[test]
    fn watcher_waits_for_an_editor_to_finish_writing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(&path, "[alerts]\ncpu_warning_celsius = 90\n").unwrap();
        let mut watcher = ConfigWatcher::new(path.clone());
        watcher.interval = Duration::ZERO;
        // Emptied first, as editors that write in place do...
        fs::write(&path, "").unwrap();
        assert!(watcher.poll().is_none(), "not the default settings");
        // ...then the beginning, then all of it.
        fs::write(&path, "[alerts]\n").unwrap();
        assert!(watcher.poll().is_none());
        fs::write(&path, "[alerts]\ncpu_warning_celsius = 100\n").unwrap();
        assert!(watcher.poll().is_none());
        let config = watcher.poll().unwrap().unwrap();
        assert_eq!(config.alerts.cpu_warning_celsius, 100.0);

        // A file that stays empty does mean the defaults.
        fs::write(&path, "").unwrap();
        assert!(watcher.poll().is_none());
        assert_eq!(watcher.poll().unwrap().unwrap(), Config::default());
    }

    #[test]
    fn missing_file_gives_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load(&tmp.path().join("none.toml")).unwrap();
        assert_eq!(config, Config::default());
        assert_eq!(config.smart.dir, PathBuf::from(DEFAULT_SMART_DIR));
    }

    #[test]
    fn parses_labels_hidden_and_smart_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(
            &path,
            r#"
[sensors]
labels = { "nct6686:nct6683.2592/fan1" = "CPU fan" }
hidden = ["nct6686:nct6683.2592/temp4"]

[smart]
dir = "/tmp/smart"

[lhm]
url = ""

[notifications]
level = "warning"

[alerts]
drive_warning_celsius = 65
cpu_warning_celsius = 0
gpu_memory_warning_percent = 98
"#,
        )
        .unwrap();
        let config = Config::load(&path).unwrap();
        let fan = Fan {
            key: "nct6686:nct6683.2592/fan1".to_owned(),
            label: "fan1".to_owned(),
            rpm: 900,
        };
        let other = Fan {
            key: "nct6686:nct6683.2592/fan2".to_owned(),
            label: "fan2".to_owned(),
            rpm: 0,
        };
        assert_eq!(config.fan_label(&fan), "CPU fan");
        // Unnamed channels fall back to the generic label.
        assert_eq!(config.fan_label(&other), "fan2");
        assert!(config.is_hidden("nct6686:nct6683.2592/temp4"));
        assert_eq!(config.smart.dir, PathBuf::from("/tmp/smart"));
        assert_eq!(config.lhm.url, "");
        assert_eq!(config.notifications.level, NotifyLevel::Warning);
        assert_eq!(Config::default().notifications.level, NotifyLevel::Critical);
        assert_eq!(Config::default().lhm.url, DEFAULT_LHM_URL);
        assert_eq!(config.alerts.drive_warning_celsius, 65.0);
        assert_eq!(config.alerts.cpu_warning_celsius, 0.0);
        // Unset thresholds keep their defaults.
        assert_eq!(config.alerts.gpu_warning_celsius, 85.0);
        assert_eq!(config.alerts.memory_warning_percent, 90.0);
        assert_eq!(config.alerts.gpu_memory_warning_percent, 98.0);
    }

    #[test]
    fn parses_hosts_and_overview() {
        let config: Config = toml::from_str(
            r#"
[overview]
sections = ["storage", "cpu"]
include_local = false

[[hosts]]
name = "zefat"

[[hosts]]
name = "nas"
ssh = "admin@nas.local"
sections = ["storage"]

[[widgets]]
name = "Clock"
builtin = "clock"

[[widgets]]
name = "Rates"
command = "rates.sh"
interval_secs = 60
"#,
        )
        .unwrap();
        assert_eq!(
            config.overview.sections,
            vec![OverviewSection::Storage, OverviewSection::Cpu]
        );
        assert!(!config.overview.include_local);
        assert_eq!(config.overview.processes, 10, "default kept");
        assert_eq!(config.hosts.len(), 2);
        assert_eq!(config.hosts[0].destination(), "zefat");
        assert_eq!(config.widgets[0].builtin, Some(BuiltinWidget::Clock));
        assert_eq!(config.widgets[1].command.as_deref(), Some("rates.sh"));
        assert_eq!(config.widgets[1].interval_secs, 60);
        assert_eq!(config.widgets[1].timeout_secs, 10, "default kept");
        assert_eq!(config.hosts[1].destination(), "admin@nas.local");
        assert_eq!(
            config.hosts[1].sections,
            Some(vec![OverviewSection::Storage])
        );
        // Defaults: every section in priority order, local included.
        let defaults = Config::default();
        assert_eq!(defaults.overview.sections, OverviewSection::ALL.to_vec());
        assert!(defaults.overview.include_local);
    }

    #[test]
    fn save_hosts_replaces_only_the_hosts() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(
            &path,
            "# my settings\n[sensors]\nlabels = { \"a/fan1\" = \"CPU fan\" } # keep me\n\n[[hosts]]\nname = \"old\"\n",
        )
        .unwrap();
        let hosts = vec![
            HostConfig::from_destination("zefat"),
            HostConfig {
                name: "nas".to_owned(),
                ssh: Some("admin@nas.local".to_owned()),
                command: Some("/opt/rigtop --agent".to_owned()),
                sections: Some(vec![OverviewSection::Storage, OverviewSection::Cpu]),
                alerts: Some(
                    toml::from_str("cpu_warning_celsius = 90.0\nignored_units = [\"a.service\"]")
                        .unwrap(),
                ),
            },
        ];
        Config::save_hosts(&path, &hosts).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("# my settings") && text.contains("# keep me"),
            "{text}"
        );
        assert!(!text.contains("\"old\""), "{text}");
        let config = Config::load(&path).unwrap();
        assert_eq!(config.hosts, hosts);
        assert_eq!(config.label_for("a/fan1"), Some("CPU fan"));

        // Removing every host drops the [[hosts]] tables.
        Config::save_hosts(&path, &[]).unwrap();
        assert!(Config::load(&path).unwrap().hosts.is_empty());
        assert!(fs::read_to_string(&path).unwrap().contains("# keep me"));
    }

    #[test]
    fn host_alerts_replace_the_keys_they_give() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(
            &path,
            "[alerts]\nmemory_warning_percent = 80\n\n\
             [[hosts]]\nname = \"laptop\"\n[hosts.alerts]\ncpu_warning_celsius = 100\n\n\
             [[hosts]]\nname = \"nas\"\n",
        )
        .unwrap();
        let config = Config::load(&path).unwrap();
        let laptop = config.alerts_for(&config.hosts[0]).unwrap();
        assert_eq!(laptop.cpu_warning_celsius, 100.0);
        // The others come from [alerts], set or default.
        assert_eq!(laptop.memory_warning_percent, 80.0);
        assert_eq!(laptop.gpu_warning_celsius, 85.0);
        assert_eq!(config.alerts_for(&config.hosts[1]).unwrap(), config.alerts);

        // A typo fails the load, naming the host.
        fs::write(
            &path,
            "[[hosts]]\nname = \"laptop\"\n[hosts.alerts]\ncpu_warning_celsus = 100\n",
        )
        .unwrap();
        let err = Config::load(&path).unwrap_err().to_string();
        assert!(
            err.contains("laptop") && err.contains("cpu_warning_celsus"),
            "{err}"
        );
    }

    #[test]
    fn save_sensors_replaces_only_names_and_hidden_sensors() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(
            &path,
            "# my settings\n[sensors]\nlabels = { \"a/fan1\" = \"CPU fan\" } # inline\n\n[[hosts]]\nname = \"zefat\"\n",
        )
        .unwrap();
        let mut sensors = SensorConfig::default();
        sensors
            .labels
            .insert("a/fan1".to_owned(), "CPU fan".to_owned());
        sensors
            .labels
            .insert("b:c.1/temp2".to_owned(), "VRM".to_owned());
        sensors.hidden.push("b:c.1/temp4".to_owned());
        Config::save_sensors(&path, &sensors).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# my settings"), "{text}");
        // Inline names stay inline.
        assert!(text.contains("labels = {"), "{text}");
        let config = Config::load(&path).unwrap();
        assert_eq!(config.sensors, sensors);
        assert_eq!(config.hosts[0].name, "zefat");

        // Nothing left: the [sensors] table goes away.
        Config::save_sensors(&path, &SensorConfig::default()).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("[sensors]"), "{text}");
        assert_eq!(Config::load(&path).unwrap().hosts.len(), 1);

        // A new file gets a [sensors.labels] table.
        let fresh = tmp.path().join("new.toml");
        Config::save_sensors(&fresh, &sensors).unwrap();
        let text = fs::read_to_string(&fresh).unwrap();
        assert!(text.contains("[sensors.labels]"), "{text}");
        assert_eq!(Config::load(&fresh).unwrap().sensors, sensors);
    }

    #[test]
    fn save_hosts_creates_a_missing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("new/rigtop/config.toml");
        Config::save_hosts(&path, &[HostConfig::from_destination("zefat")]).unwrap();
        assert_eq!(Config::load(&path).unwrap().hosts[0].name, "zefat");
    }

    #[test]
    fn save_hosts_refuses_to_touch_a_broken_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(&path, "[sensors\n").unwrap();
        let err = Config::save_hosts(&path, &[]).unwrap_err();
        assert!(matches!(err, ConfigError::Edit { .. }), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "[sensors\n");
    }

    #[test]
    fn a_brief_error_starts_with_the_line_and_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let brief = |text: &str| {
            fs::write(&path, text).unwrap();
            Config::load(&path).unwrap_err().brief()
        };
        let error = brief("[tui]\ntree = true\nsrot = \"cpu\"\n");
        assert!(
            error.starts_with("line 3: unknown field `srot`, expected one of"),
            "{error}"
        );
        assert!(error.ends_with("config.toml)"), "{error}");
        let error = brief("[tui\n");
        assert!(error.starts_with("line 1: "), "{error}");
        assert!(!error.contains('\n'), "{error}");
        let error = brief("[[hosts]]\nname = \"nas\"\nalerts = { nope = 1 }\n");
        assert!(
            error.starts_with("alerts of host nas: unknown field `nope`"),
            "{error}"
        );
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        // A typo such as "label" instead of "labels" must not be silently ignored.
        fs::write(&path, "[sensors]\nlabel = {}\n").unwrap();
        assert!(matches!(
            Config::load(&path),
            Err(ConfigError::Parse { .. })
        ));
    }

    #[test]
    fn save_and_reload_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nested/rigtop/config.toml");
        let mut config = Config::default();
        config.set_label("k10temp:0000:00:18.3/temp3", " CCD1 ");
        config.set_label("nct6686:nct6683.2592/fan1", "Rear fan");
        config.set_label("nct6686:nct6683.2592/fan1", "");
        config.save(&path).unwrap();

        let back = Config::load(&path).unwrap();
        assert_eq!(back.label_for("k10temp:0000:00:18.3/temp3"), Some("CCD1"));
        // An empty name removes the label.
        assert_eq!(back.label_for("nct6686:nct6683.2592/fan1"), None);
        let files = fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(files, 1, "no temporary file left");
    }

    // On Windows a rename onto a file somebody has open can be refused.
    #[cfg(unix)]
    #[test]
    fn saving_at_the_same_time_never_mixes_files() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("snoozed.json");
        let texts: Vec<String> = (0..4)
            .map(|i| i.to_string().repeat(100_000 * (i + 1)))
            .collect();
        replace_file(&path, &texts[0]).unwrap();
        std::thread::scope(|scope| {
            for text in &texts {
                scope.spawn(|| {
                    for _ in 0..50 {
                        replace_file(&path, text).unwrap();
                        let read = fs::read_to_string(&path).unwrap();
                        assert!(texts.contains(&read), "half of a file, or two mixed");
                    }
                });
            }
        });
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn saving_keeps_a_symlink_and_the_permissions() {
        use std::os::unix::fs::PermissionsExt;

        // A dotfiles repository: ~/.config/rigtop/config.toml links into it.
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("dotfiles.toml");
        let link = tmp.path().join("config.toml");
        fs::write(&real, "# mine\n").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink("dotfiles.toml", &link).unwrap();
        let tui = TuiConfig {
            show_widgets: false,
            ..Default::default()
        };
        Config::save_tui(&link, &tui).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        let text = fs::read_to_string(&real).unwrap();
        assert!(text.contains("show_widgets = false"), "{text}");
        let mode = fs::metadata(&real).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the file may hold tokens");
    }
}
