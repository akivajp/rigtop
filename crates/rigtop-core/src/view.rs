//! Front-end helpers shared by the TUI and the GUI: graph history, process
//! table sorting/filtering joined with GPU usage, and small naming helpers.
//!
//! Nothing here depends on a UI toolkit.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};
use serde::{Deserialize, Serialize};

use crate::config::{AlertsConfig, IntegratedGpu, OverviewProcessColumn};
use crate::format;
use crate::snapshot::{
    CpuStats, EccErrors, GpuStats, ListeningPort, NetworkStats, OomKill, PcieLink, Pressure,
    ProcessInfo, Snapshot, UpsStats,
};
use crate::source::ProcessSignal;

/// Number of samples kept for graphs: over an hour at the default interval
/// of 1 s, and wider than any realistic terminal in braille dots (2 samples
/// per cell).
pub const HISTORY_LEN: usize = 4096;

/// Interface name prefixes skipped when choosing the default network
/// interface (container bridges and virtual links).
const VIRTUAL_IFACE_PREFIXES: &[&str] = &["lo", "docker", "veth", "br-", "virbr"];

/// Samples averaged into one point of the coarse history (a minute at the
/// default interval of 1 s).
pub const COARSE_FACTOR: usize = 60;
/// Points kept in the coarse history (a day at the default interval).
pub const COARSE_LEN: usize = 1440;

/// Fixed-size history of samples, newest last, plus a coarse history of
/// averages for long time spans.
#[derive(Debug, Default, Clone)]
pub struct History {
    samples: VecDeque<f64>,
    coarse: VecDeque<f64>,
    /// Sum and count of the samples not yet averaged into `coarse`.
    pending: (f64, usize),
    /// Samples pushed so far, dropped ones included: the absolute index of
    /// the next sample. Graph columns are laid out on these indices so that
    /// they stay put while new samples come in.
    pushed: u64,
    /// The same for `coarse`.
    coarse_pushed: u64,
}

impl History {
    /// Appends a sample, dropping the oldest when full.
    pub fn push(&mut self, value: f64) {
        if self.samples.len() == HISTORY_LEN {
            self.samples.pop_front();
        }
        self.samples.push_back(value);
        self.pushed += 1;
        self.pending.0 += value;
        self.pending.1 += 1;
        if self.pending.1 == COARSE_FACTOR {
            if self.coarse.len() == COARSE_LEN {
                self.coarse.pop_front();
            }
            self.coarse.push_back(self.pending.0 / COARSE_FACTOR as f64);
            self.coarse_pushed += 1;
            self.pending = (0.0, 0);
        }
    }

    /// The newest `n` samples (or fewer), oldest first.
    pub fn last(&self, n: usize) -> Vec<f64> {
        let skip = self.samples.len().saturating_sub(n);
        self.samples.iter().skip(skip).copied().collect()
    }

    /// Largest of the newest `n` samples.
    pub fn max_of_last(&self, n: usize) -> f64 {
        self.last(n).into_iter().fold(0.0, f64::max)
    }

    /// Values for a graph `columns` wide, oldest first. [`GraphSpan::Fit`]
    /// gives the newest sample per column; a time span gives the samples of
    /// that span (one every `interval`) spread over the columns, averaged
    /// where several share a column and interpolated where there are fewer
    /// samples than columns. While the history is shorter than the span,
    /// fewer values come back, so the graph fills up from the right.
    ///
    /// The columns are fixed in time (see [`spread`]): a finished column
    /// keeps its value and only moves left, and only the newest one changes
    /// while its samples come in.
    pub fn graph(&self, columns: usize, span: GraphSpan, interval: Duration) -> Vec<f64> {
        let GraphSpan::Secs(secs) = span else {
            return self.last(columns);
        };
        let wanted = ((secs as f64 / interval.as_secs_f64().max(0.001)).round() as usize).max(1);
        if wanted <= HISTORY_LEN {
            spread(&self.samples, self.pushed, wanted, columns)
        } else {
            // Longer than the samples kept: from the averages.
            let wanted = wanted.div_ceil(COARSE_FACTOR);
            spread(&self.coarse, self.coarse_pushed, wanted, columns)
        }
    }
}

/// `samples` (the newest of `total` pushed so far) shown as a span of
/// `wanted` samples over `columns`: averaged where several share a column,
/// interpolated where there are fewer samples than columns. Columns that no
/// kept sample reaches are left out, so the result may be shorter.
///
/// Columns are laid out on absolute sample indices, not on the window that
/// ends at the newest sample. With the window, every new sample moved all
/// the column boundaries (`wanted / columns` is rarely a whole number), so
/// peaks grew and shrank and the whole graph stretched on every update.
/// Exact integer arithmetic keeps the boundaries from drifting.
fn spread(samples: &VecDeque<f64>, total: u64, wanted: usize, columns: usize) -> Vec<f64> {
    if columns == 0 || samples.is_empty() {
        return Vec::new();
    }
    let (wanted, cols, total) = (wanted.max(1) as u128, columns as u128, u128::from(total));
    // Absolute index of `samples[0]`.
    let first = total - samples.len() as u128;
    let at = |index: u128| samples[(index - first) as usize];
    if wanted < cols {
        // Stretched: column j sits at sample position
        // ((2j + 1) * wanted - cols) / (2 * cols) (the centre of the column,
        // as in the averaged case), a straight line between the samples on
        // either side. The newest column is the last one at or before the
        // newest sample.
        let denominator = 2 * cols;
        let newest = (denominator * (total - 1) + cols - wanted) / (2 * wanted);
        let oldest = (newest + 1).saturating_sub(cols);
        return (oldest..=newest)
            .filter_map(|j| {
                // Positions before the first sample clamp to it.
                let position = ((2 * j + 1) * wanted).saturating_sub(cols);
                let below = position / denominator;
                if below < first {
                    return None;
                }
                let frac = (position % denominator) as f64 / denominator as f64;
                let above = (below + 1).min(total - 1);
                Some(at(below) * (1.0 - frac) + at(above) * frac)
            })
            .collect();
    }
    // Averaged: column j holds the samples [j * wanted / cols,
    // (j + 1) * wanted / cols). The newest column is the one holding the
    // newest sample, possibly not full yet.
    let bound = |j: u128| j * wanted / cols;
    let newest = (total * cols - 1) / wanted;
    let oldest = (newest + 1).saturating_sub(cols);
    (oldest..=newest)
        .filter_map(|j| {
            let start = bound(j).max(first);
            let end = bound(j + 1).min(total);
            (start < end).then(|| {
                let sum: f64 = (start..end).map(at).sum();
                sum / (end - start) as f64
            })
        })
        .collect()
}

/// How much time the graphs cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GraphSpan {
    /// One sample per graph column, so the time covered grows with the
    /// width and the interval.
    #[default]
    Fit,
    /// The last this many seconds, spread over the width.
    Secs(u64),
}

impl GraphSpan {
    /// The choices [`GraphSpan::next`] steps through.
    pub const CHOICES: [GraphSpan; 7] = [
        GraphSpan::Fit,
        GraphSpan::Secs(60),
        GraphSpan::Secs(5 * 60),
        GraphSpan::Secs(15 * 60),
        GraphSpan::Secs(60 * 60),
        GraphSpan::Secs(6 * 60 * 60),
        GraphSpan::Secs(24 * 60 * 60),
    ];

    /// The choice after this one, back to the first after the last.
    pub fn next(self) -> Self {
        let index = Self::CHOICES
            .iter()
            .position(|c| *c == self)
            .map_or(0, |i| i + 1);
        Self::CHOICES[index % Self::CHOICES.len()]
    }

    /// Short name: "fit", "1m", "1h".
    pub fn label(self) -> String {
        match self {
            GraphSpan::Fit => "fit".to_owned(),
            GraphSpan::Secs(secs) if secs > 0 && secs % 3600 == 0 => format!("{}h", secs / 3600),
            GraphSpan::Secs(secs) if secs > 0 && secs % 60 == 0 => format!("{}m", secs / 60),
            GraphSpan::Secs(secs) => format!("{secs}s"),
        }
    }

    /// Seconds covered, 0 for [`GraphSpan::Fit`] (for storing the choice).
    pub fn as_secs(self) -> u64 {
        match self {
            GraphSpan::Fit => 0,
            GraphSpan::Secs(secs) => secs,
        }
    }

    /// The inverse of [`GraphSpan::as_secs`].
    pub fn from_secs(secs: u64) -> Self {
        if secs == 0 {
            GraphSpan::Fit
        } else {
            GraphSpan::Secs(secs)
        }
    }
}

/// Columns the process table can be sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    Pid,
    Name,
    Threads,
    User,
    /// Container name; processes outside containers last.
    Container,
    Memory,
    #[default]
    Cpu,
    /// Disk reads plus writes.
    Disk,
    Gpu,
    Vram,
}

impl SortKey {
    /// Sort keys in column order, used to step left/right.
    pub const ALL: [SortKey; 10] = [
        SortKey::Pid,
        SortKey::Name,
        SortKey::Threads,
        SortKey::User,
        SortKey::Container,
        SortKey::Memory,
        SortKey::Cpu,
        SortKey::Disk,
        SortKey::Gpu,
        SortKey::Vram,
    ];

    /// Whether "descending" is the natural order (largest consumers first).
    pub fn descending_by_default(self) -> bool {
        !matches!(
            self,
            SortKey::Pid | SortKey::Name | SortKey::User | SortKey::Container
        )
    }

    /// Whether the table of programs ([`process_groups`]) has this column.
    pub fn applies_to_groups(self) -> bool {
        !matches!(self, SortKey::Pid | SortKey::User | SortKey::Container)
    }
}

/// How [`process_groups`] sorts when the process table is sorted by `key`:
/// the same, or by CPU where programs have no such column.
pub fn group_sort(key: SortKey, descending: bool) -> (SortKey, bool) {
    if key.applies_to_groups() {
        (key, descending)
    } else {
        (SortKey::Cpu, true)
    }
}

/// One row of the process table: the process and what it uses.
#[derive(Debug, Clone)]
pub struct ProcessRow<'a> {
    pub info: &'a ProcessInfo,
    /// What the row shows as used, including GPUs.
    pub usage: Usage,
    /// In the tree view, the lines leading to the process ("│ ├ "), to be
    /// put before its name; empty otherwise.
    pub tree_prefix: String,
    /// In the tree view, whether rows of processes under it follow.
    pub has_children: bool,
}

impl ProcessRow<'_> {
    /// How many processes are folded under this one (tree view); `usage`
    /// then includes theirs.
    pub fn hidden(&self) -> usize {
        self.usage.processes.saturating_sub(1)
    }
}

/// Graph histories of one host, updated from each snapshot.
#[derive(Debug, Default, Clone)]
pub struct MetricHistory {
    /// Total CPU usage (%).
    pub cpu: History,
    /// Used memory (% of total).
    pub memory: History,
    /// Utilization (%) per GPU index.
    pub gpus: Vec<History>,
    /// Receive rate of `net_interface` (bytes/s).
    pub net_rx: History,
    /// Transmit rate of `net_interface` (bytes/s).
    pub net_tx: History,
    /// Interface whose traffic is recorded (`None`: chosen on the next snapshot).
    pub net_interface: Option<String>,
}

impl MetricHistory {
    /// Appends the values of a new snapshot.
    pub fn record(&mut self, snapshot: &Snapshot) {
        self.cpu.push(snapshot.cpu.total_percent as f64);
        let memory = &snapshot.memory;
        if memory.total_bytes > 0 {
            self.memory
                .push(memory.used_bytes as f64 / memory.total_bytes as f64 * 100.0);
        }
        self.gpus.resize_with(snapshot.gpus.len(), History::default);
        for (history, gpu) in self.gpus.iter_mut().zip(&snapshot.gpus) {
            history.push(gpu.utilization_percent.unwrap_or(0.0) as f64);
        }
        if self.net_interface.is_none() {
            self.net_interface = default_interface(snapshot);
        }
        let (rx, tx) = self
            .net_interface
            .as_deref()
            .and_then(|name| snapshot.networks.iter().find(|n| n.name == name))
            .map(|n| (n.rx_bytes_per_sec, n.tx_bytes_per_sec))
            .unwrap_or((0.0, 0.0));
        self.net_rx.push(rx);
        self.net_tx.push(tx);
    }

    /// Switches the recorded network interface, clearing its history.
    pub fn select_interface(&mut self, name: &str) {
        if self.net_interface.as_deref() != Some(name) {
            self.net_interface = Some(name.to_owned());
            // The old samples belong to another interface.
            self.net_rx = History::default();
            self.net_tx = History::default();
        }
    }

    /// Switches to the interface after the current one in `snapshot` and
    /// returns its name.
    pub fn next_interface(&mut self, snapshot: &Snapshot) -> Option<String> {
        let names: Vec<&str> = snapshot.networks.iter().map(|n| n.name.as_str()).collect();
        if names.is_empty() {
            return None;
        }
        let current = self
            .net_interface
            .as_deref()
            .and_then(|name| names.iter().position(|n| *n == name));
        let next = names[current.map_or(0, |i| (i + 1) % names.len())].to_owned();
        self.select_interface(&next);
        Some(next)
    }
}

/// How urgent an [`Alert`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Worth a look (e.g. a filesystem filling up, a RAID resync).
    Warning,
    /// Data at risk (errors, a missing device, a failing drive).
    Critical,
}

/// A condition on a host that needs attention, for overviews.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    pub severity: Severity,
    pub text: String,
}

/// A UPS's alerts: a power failure (on battery, a low battery then,
/// forced shutdown) is critical, as the machines on it go down when the
/// battery runs out; a battery to replace, an overload, the bypass, the
/// output off, a low battery on line power and readings lost are warnings.
/// "On battery" lasts the whole power failure: a low battery is an alert
/// of its own, so that it does not look as if the power came back.
fn ups_alerts(ups: &UpsStats) -> Vec<(Severity, String)> {
    let label = ups.label();
    if let Some(error) = &ups.error {
        return vec![(Severity::Warning, format!("{label}: no data ({error})"))];
    }
    let charge = ups
        .charge_percent
        .map(|c| format!(" ({c:.0}%)"))
        .unwrap_or_default();
    let mut alerts = Vec::new();
    if ups.has("FSD") {
        alerts.push((Severity::Critical, format!("{label}: forced shutdown")));
    }
    let on_battery = ups.has("OB");
    if on_battery {
        alerts.push((Severity::Critical, format!("{label}: on battery{charge}")));
    }
    if ups.has("LB") {
        let severity = if on_battery {
            Severity::Critical
        } else {
            Severity::Warning
        };
        alerts.push((severity, format!("{label}: battery low")));
    }
    for (flag, what) in [
        ("RB", "replace the battery"),
        ("OVER", "overloaded"),
        ("BYPASS", "on bypass"),
        ("OFF", "output off"),
    ] {
        if ups.has(flag) {
            alerts.push((Severity::Warning, format!("{label}: {what}")));
        }
    }
    alerts
}

/// How a UPS's state should be colored: the worst of its alerts.
pub fn ups_severity(ups: &UpsStats) -> Option<Severity> {
    ups_alerts(ups)
        .into_iter()
        .map(|(severity, _)| severity)
        .max()
}

/// Identifies an alert across samples: its severity and text with changing
/// measurements, counts, durations and timestamps masked, so "3 I/O errors"
/// becoming "4 I/O errors" or a temperature changing does not count as a new
/// alert, while identifiers carrying numbers (`GPU 0`, `nvme0n1`, `md0`,
/// `/mnt/disk1`) stay distinct.
pub fn alert_key(alert: &Alert) -> String {
    const ID_PREFIXES: &[&str] = &["GPU ", "UPS ", "devid ", "zfs "];
    let text = alert.text.as_str();
    let mut key = format!("{:?}:", alert.severity);
    let mut i = 0;

    // Mask the changing ETA tail after "full in ~" (e.g. "~1h30m" -> "~#").
    let duration_start = text.find("full in ~").map(|pos| pos + "full in ~".len());

    while i < text.len() {
        if Some(i) == duration_start {
            key.push('#');
            while i < text.len() && !text[i..].starts_with(char::is_whitespace) {
                i += text[i..].chars().next().map_or(1, char::len_utf8);
            }
            continue;
        }

        let ch = text[i..].chars().next().unwrap();
        if !ch.is_ascii_digit() {
            key.push(ch);
            i += ch.len_utf8();
            continue;
        }

        // Consume digits with optional fractional `.digits`.
        let start = i;
        while i < text.len() {
            let b = text.as_bytes()[i];
            let fraction = b == b'.' && text.as_bytes().get(i + 1).is_some_and(u8::is_ascii_digit);
            if !(b.is_ascii_digit() || fraction) {
                break;
            }
            i += 1;
        }
        let end = i;

        let prev = text[..start].chars().next_back();
        let next = text[end..].chars().next();
        let is_id_char =
            |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/' | '@' | '.');
        let touches_identifier = prev.is_some_and(is_id_char) || next.is_some_and(is_id_char);
        let preceded_by_id_label = ID_PREFIXES.iter().any(|p| text[..start].ends_with(p));
        let is_metric_suffix = matches!(next, Some('%' | '°')) && !prev.is_some_and(is_id_char);
        let is_clock_colon = (prev == Some(':')
            && text[..start - 1]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_digit()))
            || (next == Some(':')
                && text[end + 1..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit())
                && !prev.is_some_and(is_id_char));

        if !preceded_by_id_label && (is_metric_suffix || is_clock_colon || !touches_identifier) {
            key.push('#');
        } else {
            key.push_str(&text[start..end]);
        }
    }
    key
}

/// Whether an [`AlertEvent`] is an alert appearing or going away, or
/// something that happened once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlertChange {
    Raised,
    Cleared,
    /// A one-off event, not a lasting condition (a watched process exited):
    /// never cleared. Older rigtops skip these lines of a saved log.
    Notice,
}

/// One entry of the [`AlertLog`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertEvent {
    /// When the change was seen, in milliseconds since the Unix epoch.
    pub at_ms: u64,
    pub host: String,
    pub change: AlertChange,
    /// The alert as raised, or as last seen before it cleared.
    pub alert: Alert,
}

/// Events kept by an [`AlertLog`].
const ALERT_LOG_LEN: usize = 500;

/// The alerts of every host as they appear and clear, so that what
/// happened while nobody watched can be looked up later.
#[derive(Debug, Default)]
pub struct AlertLog {
    /// Newest last.
    events: VecDeque<AlertEvent>,
    /// Each host's alerts at its previous update.
    active: HashMap<String, Vec<Alert>>,
    /// Alerts raised since [`AlertLog::mark_read`], and the worst of them.
    unread: (usize, Option<Severity>),
    /// Where events are kept between runs (JSON lines), if anywhere.
    file: Option<PathBuf>,
}

/// Where a front-end ("tui", "gui") keeps its alert history: the state
/// directory (`~/.local/state/rigtop/` on Linux), else the local data
/// directory (macOS, Windows), or the package's `LocalState` folder from the
/// Microsoft Store.
pub fn alert_log_path(front_end: &str) -> Option<PathBuf> {
    if let Some(dir) = crate::package::local_state() {
        return Some(dir.join(format!("alerts-{front_end}.jsonl")));
    }
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .map(|dir| dir.join("rigtop").join(format!("alerts-{front_end}.jsonl")))
}

impl AlertLog {
    /// A log kept in `path`: the events of earlier runs are loaded, alerts
    /// they left raised count as still present (so a restart does not log
    /// them again), and new events are appended. A file that cannot be
    /// read or written leaves the log working in memory.
    pub fn persistent(path: PathBuf) -> Self {
        let mut log = Self::default();
        let loaded: Vec<AlertEvent> = fs::read_to_string(&path)
            .map(|text| {
                text.lines()
                    .filter_map(|line| serde_json::from_str(line).ok())
                    .collect()
            })
            .unwrap_or_default();
        let keep = loaded.len().saturating_sub(ALERT_LOG_LEN);
        // Where in the file each alert still present was raised.
        let mut raised: HashMap<(&str, String), usize> = HashMap::new();
        for (i, event) in loaded.iter().enumerate() {
            if event.change == AlertChange::Notice {
                continue;
            }
            let active = log.active.entry(event.host.clone()).or_default();
            let key = alert_key(&event.alert);
            active.retain(|a| alert_key(a) != key);
            if event.change == AlertChange::Raised {
                active.push(event.alert.clone());
                raised.insert((&event.host, key), i);
            } else {
                raised.remove(&(event.host.as_str(), key));
            }
        }
        // Rewrite a file grown well past what is shown, but keep where the
        // alerts still present began: without it the next run would take
        // them for new ones and send them again.
        if keep > ALERT_LOG_LEN {
            let mut kept: Vec<usize> = raised.into_values().filter(|&i| i < keep).collect();
            kept.sort_unstable();
            kept.extend(keep..loaded.len());
            let text: String = kept
                .into_iter()
                .map(|i| &loaded[i])
                .filter_map(|e| serde_json::to_string(e).ok())
                .map(|line| line + "\n")
                .collect();
            let _ = crate::config::replace_file(&path, &text);
        }
        log.events = loaded.into_iter().skip(keep).collect();
        log.file = Some(path);
        log
    }

    /// Appends `event` to the file, if the log has one.
    fn save(&self, event: &AlertEvent) {
        let Some(path) = &self.file else {
            return;
        };
        let Ok(line) = serde_json::to_string(event) else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        // One write per line, so that lines from concurrent runs never mix.
        let _ = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()));
    }

    /// Records how the alerts of `host` changed since its previous update,
    /// and returns those changes.
    pub fn update(&mut self, host: &str, alerts: &[Alert], at_ms: u64) -> Vec<AlertEvent> {
        let previous = self.active.remove(host).unwrap_or_default();
        let keys = |list: &[Alert]| -> HashSet<String> { list.iter().map(alert_key).collect() };
        let (before, now) = (keys(&previous), keys(alerts));
        let raised = alerts.iter().filter(|a| !before.contains(&alert_key(a)));
        let cleared = previous.iter().filter(|a| !now.contains(&alert_key(a)));
        let mut changes: Vec<(AlertChange, &Alert)> = raised
            .map(|a| (AlertChange::Raised, a))
            .chain(cleared.map(|a| (AlertChange::Cleared, a)))
            .collect();
        // Cleared first, so that a changed alert reads "went away, came back".
        changes.sort_by_key(|(change, _)| *change == AlertChange::Raised);
        let mut new_events = Vec::with_capacity(changes.len());
        for (change, alert) in changes {
            new_events.push(self.push(AlertEvent {
                at_ms,
                host: host.to_owned(),
                change,
                alert: alert.clone(),
            }));
        }
        self.active.insert(host.to_owned(), alerts.to_vec());
        new_events
    }

    /// [`AlertLog::update`] for `alerts` that leave out `snoozed` ones (see
    /// [`crate::snooze`]): an alert snoozed while it was raised leaves
    /// quietly instead of logging "cleared", and is raised again if it is
    /// still there when the snooze ends.
    pub fn update_snoozed(
        &mut self,
        host: &str,
        alerts: &[Alert],
        snoozed: &[Alert],
        at_ms: u64,
    ) -> Vec<AlertEvent> {
        if let Some(previous) = self.active.get_mut(host) {
            let quiet: HashSet<String> = snoozed.iter().map(alert_key).collect();
            previous.retain(|a| !quiet.contains(&alert_key(a)));
        }
        self.update(host, alerts, at_ms)
    }

    /// Records a one-off event of `host` ([`AlertChange::Notice`]), such as
    /// a watched process exiting, and returns it.
    pub fn record(&mut self, host: &str, alert: Alert, at_ms: u64) -> AlertEvent {
        self.push(AlertEvent {
            at_ms,
            host: host.to_owned(),
            change: AlertChange::Notice,
            alert,
        })
    }

    /// Adds `event` to the log (and its file), counting it as unread unless
    /// it is a clearing.
    fn push(&mut self, event: AlertEvent) -> AlertEvent {
        if event.change != AlertChange::Cleared {
            self.unread.0 += 1;
            self.unread.1 = self.unread.1.max(Some(event.alert.severity));
        }
        if self.events.len() == ALERT_LOG_LEN {
            self.events.pop_front();
        }
        self.save(&event);
        self.events.push_back(event.clone());
        event
    }

    /// All events, oldest first.
    pub fn events(&self) -> impl DoubleEndedIterator<Item = &AlertEvent> {
        self.events.iter()
    }

    /// Alerts raised since the log was last read, and the most severe one.
    pub fn unread(&self) -> (usize, Option<Severity>) {
        self.unread
    }

    /// Marks every event as read.
    pub fn mark_read(&mut self) {
        self.unread = (0, None);
    }
}

/// `time` in the local time zone. A time no calendar can show (from a damaged
/// file or another host) becomes the last one it can.
fn local(time: SystemTime) -> ZonedDateTime {
    Timestamp::try_from(time)
        .unwrap_or(Timestamp::MAX)
        .to_zoned_datetime(TimeZone::system())
}

/// Calendar days from `from` to `to`, whatever the time of day.
fn days_between(from: &ZonedDateTime, to: &ZonedDateTime) -> i64 {
    from.date().duration_until(to.date()).as_hours() / 24
}

/// When an [`AlertEvent`] happened, as short as is clear: "14:03:12"
/// today, "Tue 14:03" this week, "Oct 21 14:03" before.
pub fn event_time(at_ms: u64, now: SystemTime) -> String {
    // Not by way of `SystemTime`: Windows' cannot hold every `at_ms`, and
    // the addition panics.
    let at = i64::try_from(at_ms)
        .ok()
        .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        .unwrap_or(Timestamp::MAX)
        .to_zoned_datetime(TimeZone::system());
    let days = days_between(&at, &local(now));
    if days == 0 {
        at.strftime("%H:%M:%S").to_string()
    } else if (1..6).contains(&days) {
        at.strftime("%a %H:%M").to_string()
    } else {
        at.strftime("%b %d %H:%M").to_string()
    }
}

/// Whether `process` is one `pattern` names: its name, or the file name
/// of a word of its command line (`train.py` for `python3 jobs/train.py`).
pub fn process_matches(process: &ProcessInfo, pattern: &str) -> bool {
    let pattern = pattern.trim();
    !pattern.is_empty()
        && (process.name == pattern
            || process
                .command
                .split_whitespace()
                .any(|word| word == pattern || word.rsplit(['/', '\\']).next() == Some(pattern)))
}

/// A process to announce when it exits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedProcess {
    pub pid: u32,
    /// Its name when the watch began; another name under the same pid
    /// means it exited and the pid was reused.
    pub name: String,
    /// What the exit names it by, when not `name` (e.g. the script).
    pub label: Option<String>,
    /// When it started (milliseconds since the Unix epoch, by the host's
    /// run time).
    pub started_ms: u64,
}

/// What is known about a [`WatchedProcess`] from a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchState {
    Running,
    Exited,
    /// The source does not report it (yet): an agent before 0.19, or the
    /// request has not reached the source.
    Unknown,
}

/// The processes of one host to announce when they exit. The front-end
/// passes [`ExitWatch::pids`] to the source
/// ([`crate::DataSource::watch_processes`]), which then keeps them in
/// snapshots whatever the process limit.
#[derive(Debug, Clone, Default)]
pub struct ExitWatch {
    processes: Vec<WatchedProcess>,
}

impl ExitWatch {
    /// Whether `pid` is watched.
    pub fn contains(&self, pid: u32) -> bool {
        self.processes.iter().any(|w| w.pid == pid)
    }

    /// Starts or stops watching `process`; true when it is now watched.
    pub fn toggle(&mut self, process: &ProcessInfo, now_ms: u64) -> bool {
        if self.contains(process.pid) {
            self.processes.retain(|w| w.pid != process.pid);
            return false;
        }
        self.watch_as(process, None, now_ms);
        true
    }

    /// Starts watching `process` unless it is watched already, naming it
    /// `label` when it exits. True when it was not watched before.
    pub fn watch_as(&mut self, process: &ProcessInfo, label: Option<&str>, now_ms: u64) -> bool {
        if self.contains(process.pid) {
            return false;
        }
        self.processes.push(WatchedProcess {
            pid: process.pid,
            name: process.name.clone(),
            label: label.map(str::to_owned),
            started_ms: now_ms.saturating_sub(process.run_time_secs.saturating_mul(1000)),
        });
        true
    }

    /// The watched pids, for the source.
    pub fn pids(&self) -> Vec<u32> {
        self.processes.iter().map(|w| w.pid).collect()
    }

    /// What `snapshot` says about the watched process `pid`.
    pub fn state(&self, snapshot: &Snapshot, pid: u32) -> WatchState {
        match self.processes.iter().find(|w| w.pid == pid) {
            Some(watched) => watch_state(snapshot, watched),
            None => WatchState::Unknown,
        }
    }

    /// Stops watching the processes that exited by `snapshot` and returns
    /// an alert for each: "train.py (pid 1234) exited after 3h12m".
    pub fn check(&mut self, snapshot: &Snapshot, now_ms: u64) -> Vec<Alert> {
        let mut exited = Vec::new();
        self.processes.retain(|watched| {
            if watch_state(snapshot, watched) != WatchState::Exited {
                return true;
            }
            let ran = now_ms.saturating_sub(watched.started_ms) / 1000;
            exited.push(Alert {
                severity: Severity::Warning,
                text: format!(
                    "{} (pid {}) exited after {}",
                    watched.label.as_deref().unwrap_or(&watched.name),
                    watched.pid,
                    format::duration(ran)
                ),
            });
            false
        });
        exited
    }
}

/// Whether `watched` still runs according to `snapshot`. Running only
/// when the source reports it, since only then will its exit be seen.
fn watch_state(snapshot: &Snapshot, watched: &WatchedProcess) -> WatchState {
    let reported = snapshot.watched_pids.contains(&watched.pid);
    match snapshot.processes.iter().find(|p| p.pid == watched.pid) {
        // The pid now belongs to another program.
        Some(process) if process.name != watched.name => WatchState::Exited,
        Some(_) if reported => WatchState::Running,
        None if reported => WatchState::Exited,
        _ => WatchState::Unknown,
    }
}

/// What a process detail view shows, as label and value rows: who started
/// it, who runs it, since when, what it uses, and its whole command line.
/// `None` once the process is gone.
pub fn process_details(
    snapshot: &Snapshot,
    pid: u32,
    now: SystemTime,
) -> Option<Vec<(&'static str, String)>> {
    let by_pid: HashMap<u32, &ProcessInfo> =
        snapshot.processes.iter().map(|p| (p.pid, p)).collect();
    let process = by_pid.get(&pid)?;
    let mut rows = vec![("Program", format!("{} (pid {})", process.name, process.pid))];

    // Parents up to the first process, oldest first; bounded in case of a
    // loop in inconsistent data.
    let mut chain = Vec::new();
    let mut parent = process.parent_pid;
    while let Some(ppid) = parent.filter(|_| chain.len() < 32) {
        match by_pid.get(&ppid) {
            Some(p) => {
                chain.push(format!("{} ({})", p.name, p.pid));
                parent = p.parent_pid.filter(|&next| next != p.pid);
            }
            None => {
                chain.push(ppid.to_string());
                break;
            }
        }
    }
    if !chain.is_empty() {
        chain.reverse();
        rows.push(("Parents", chain.join(" › ")));
    }
    let children = snapshot
        .processes
        .iter()
        .filter(|p| p.parent_pid == Some(pid))
        .count();
    if children > 0 {
        rows.push(("Children", children.to_string()));
    }
    rows.push(("User", process.user.clone()));
    if let Some(container) = &process.container {
        rows.push(("Container", container.clone()));
    }
    if let Some(model) = crate::serving::served_models(&snapshot.processes).remove(&pid) {
        rows.push(("Serves", model));
    }
    if !process.state.is_empty() {
        rows.push(("State", process.state.clone()));
    }
    if let Some(nice) = process.nice {
        rows.push(("Nice", nice.to_string()));
    }
    // A broken value from another host's agent must not take the viewer down.
    let started = now
        .checked_sub(Duration::from_secs(process.run_time_secs))
        .filter(|started| *started > SystemTime::UNIX_EPOCH)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    rows.push(("Running", since_note(started, now)));
    rows.push(("CPU", format!("{:.1}%", process.cpu_percent)));
    rows.push(("Memory", format::bytes(process.memory_bytes)));
    if let Some(threads) = process.threads {
        rows.push(("Threads", threads.to_string()));
    }
    if !process.kernel_thread {
        rows.push(("Listening", listening_text(snapshot, process)));
    }
    rows.push((
        "Disk",
        format!(
            "read {}, write {}",
            format::rate(process.read_bytes_per_sec),
            format::rate(process.write_bytes_per_sec)
        ),
    ));
    for gpu in &snapshot.gpus {
        if let Some(usage) = gpu.processes.iter().find(|p| p.pid == pid) {
            let mut text = format!("GPU {}", gpu.index);
            if let Some(sm) = usage.sm_percent {
                text.push_str(&format!(" {sm:.0}%"));
            }
            if let Some(memory) = usage.memory_bytes {
                text.push_str(&format!(", {} VRAM", format::bytes(memory)));
            }
            rows.push(("GPU", text));
        }
    }
    let command = if process.command.is_empty() {
        format!("[{}]", process.name)
    } else {
        process.command.clone()
    };
    rows.push(("Command", command));
    Some(rows)
}

/// The ports `process` listens on: "tcp 127.0.0.1:8080, udp 0.0.0.0:53",
/// "none", or why they are not known.
fn listening_text(snapshot: &Snapshot, process: &ProcessInfo) -> String {
    // Enough for servers; browsers can have dozens of UDP sockets.
    const SHOWN: usize = 12;
    match &process.listening {
        Some(ports) if ports.is_empty() => "none".to_owned(),
        Some(ports) => {
            let mut text = ports
                .iter()
                .take(SHOWN)
                .map(port_text)
                .collect::<Vec<_>>()
                .join(", ");
            if ports.len() > SHOWN {
                text.push_str(&format!(", {} more", ports.len() - SHOWN));
            }
            text
        }
        None if snapshot.unowned_ports.is_some() => {
            "unknown (needs root, or it has its own network, as in a container)".to_owned()
        }
        None => format!("unknown ({PORTS_NOT_REPORTED})"),
    }
}

/// Why a host's snapshots have no ports.
const PORTS_NOT_REPORTED: &str = "only Linux hosts with rigtop 0.40 or later report ports";

/// "tcp 127.0.0.1:8080", "udp [::]:53".
fn port_text(port: &ListeningPort) -> String {
    let ListeningPort {
        protocol,
        address,
        port,
    } = port;
    if address.contains(':') {
        format!("{protocol} [{address}]:{port}")
    } else {
        format!("{protocol} {address}:{port}")
    }
}

/// The port a filter like ":8080" asks for.
fn port_filter(filter: &str) -> Option<u16> {
    let digits = filter.strip_prefix(':')?;
    // Not "+80", which `parse` would take.
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|port| *port > 0)
}

/// What to say next to a filter like ":8080" when no process listens there
/// as far as rigtop can tell: that the process is not known, or that there
/// is none. `None` for other filters, and when a process was found.
pub fn port_filter_note(snapshot: &Snapshot, filter: &str) -> Option<String> {
    let port = port_filter(filter)?;
    let Some(unowned) = &snapshot.unowned_ports else {
        return Some(PORTS_NOT_REPORTED.to_owned());
    };
    // Also next to a process that was found: another one can have the same
    // port on another address or protocol.
    let open: Vec<String> = unowned
        .iter()
        .filter(|p| p.port == port)
        .map(port_text)
        .collect();
    if !open.is_empty() {
        return Some(format!(
            "process not known (root may see it): {}",
            open.join(", ")
        ));
    }
    let found = snapshot.processes.iter().any(|p| listens_on(p, port));
    (!found).then(|| format!("nothing listens on {port} (containers' own networks not seen)"))
}

/// Whether `process` is known to listen on `port`.
fn listens_on(process: &ProcessInfo, port: u16) -> bool {
    process.listening.iter().flatten().any(|p| p.port == port)
}

/// How old a host's latest data may get before the host counts as stale:
/// ten seconds, or longer when samples are further apart than that.
pub fn stale_after(interval: Duration) -> Duration {
    const STALE_AFTER: Duration = Duration::from_secs(10);
    STALE_AFTER.max(interval.saturating_mul(2))
}

/// Where a host goes in an overview sorted by attention: 0 for one that is
/// unreachable or has a critical alert, 1 for one with stale data or a
/// warning, 2 for the rest.
pub fn attention_rank(alerts: &[Alert], unreachable: bool, stale: bool) -> u8 {
    let worst = alerts.iter().map(|a| a.severity).max();
    if unreachable || worst == Some(Severity::Critical) {
        0
    } else if stale || worst == Some(Severity::Warning) {
        1
    } else {
        2
    }
}

/// The CPU clock as "1.9/5.7GHz": the average over the cores, then the
/// fastest core (idle cores sit low and pull the average down, so the
/// fastest one tells whether the CPU boosts). `None` without readings.
pub fn cpu_clock_text(cpu: &CpuStats) -> Option<String> {
    let cores: Vec<u64> = cpu
        .per_core_mhz
        .iter()
        .copied()
        .filter(|&m| m > 0)
        .collect();
    let max = *cores.iter().max()?;
    let average = cores.iter().map(|&m| m as f64).sum::<f64>() / cores.len() as f64;
    Some(format!(
        "{:.1}/{:.1}GHz",
        average / 1000.0,
        max as f64 / 1000.0
    ))
}

/// What [`cpu_clock_text`] shows, for a tooltip.
pub const CPU_CLOCK_HINT: &str = "average over the cores / fastest core";

/// The addresses line of the network panel for interface `net`: its IPv4
/// addresses, the public one, then the first IPv6 address with how many
/// more there are (SLAAC and temporary addresses add up):
/// "192.168.1.10/24 · public 203.0.113.7 · 2001:db8::10/64 +2". `None`
/// when there is nothing to show. [`NetworkStats::addresses`] has them all.
pub fn address_text(net: Option<&NetworkStats>, public_ip: Option<&str>) -> Option<String> {
    let addresses = net.map_or(&[][..], |n| n.addresses.as_slice());
    let (v6, v4): (Vec<&String>, Vec<&String>) = addresses.iter().partition(|a| a.contains(':'));
    let mut parts: Vec<String> = v4.into_iter().cloned().collect();
    if let Some(public) = public_ip {
        parts.push(format!("public {public}"));
    }
    if let Some(first) = v6.first() {
        parts.push(match v6.len() - 1 {
            0 => (*first).clone(),
            more => format!("{first} +{more}"),
        });
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Whether `gpu` is an integrated GPU on a host that also has a discrete
/// one: then it mostly sits idle or draws the desktop, and the discrete
/// GPU is the one worth watching.
pub fn is_secondary_gpu(snapshot: &Snapshot, gpu: &GpuStats) -> bool {
    gpu.integrated && snapshot.gpus.iter().any(|g| !g.integrated)
}

/// How a GPU is drawn in the host view's GPU panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuRow {
    /// Name, meters and history graph.
    Full,
    /// A single line.
    Compact,
}

/// The GPUs of the host view's GPU panel, each with its position in
/// `snapshot.gpus` (the index of its history) and how it is drawn:
/// integrated GPUs next to a discrete one as `mode` says.
pub fn panel_gpus(snapshot: &Snapshot, mode: IntegratedGpu) -> Vec<(usize, &GpuStats, GpuRow)> {
    snapshot
        .gpus
        .iter()
        .enumerate()
        .filter_map(|(i, gpu)| {
            let row = match (is_secondary_gpu(snapshot, gpu), mode) {
                (false, _) | (true, IntegratedGpu::Full) => GpuRow::Full,
                (true, IntegratedGpu::Compact) => GpuRow::Compact,
                (true, IntegratedGpu::Hide) => return None,
            };
            Some((i, gpu, row))
        })
        .collect()
}

/// The GPUs worth a line on an overview card: those with a utilization or
/// memory reading (an Intel iGPU, whose utilization needs perf, would only
/// say "--%"), and no integrated GPU next to a discrete one unless `mode`
/// is [`IntegratedGpu::Full`].
pub fn card_gpus(snapshot: &Snapshot, mode: IntegratedGpu) -> impl Iterator<Item = &GpuStats> {
    snapshot
        .gpus
        .iter()
        .filter(|g| g.utilization_percent.is_some() || g.memory_used_bytes.is_some())
        .filter(move |g| mode == IntegratedGpu::Full || !is_secondary_gpu(snapshot, g))
}

/// A GPU's name with its power draw and memory temperature, for a card's
/// detail line: "NVIDIA GeForce RTX 4090 · 52/450W · mem 70°C".
pub fn gpu_detail(gpu: &GpuStats) -> String {
    let mut text = gpu.name.clone();
    match (gpu.power_w, gpu.power_limit_w) {
        (Some(w), Some(limit)) => text.push_str(&format!(" · {w:.0}/{limit:.0}W")),
        (Some(w), None) => text.push_str(&format!(" · {w:.0}W")),
        _ => {}
    }
    if let Some(t) = gpu.memory_temperature_c {
        text.push_str(&format!(" · mem {t:.0}°C"));
    }
    text
}

/// Temperature (°C) at which a GPU's memory reading is drawn fully hot
/// (GDDR6X is rated up to about 105 °C).
pub const GPU_MEMORY_HOT_CELSIUS: f32 = 105.0;
/// Temperature (°C) at which a GPU's hotspot reading is drawn fully hot
/// (it runs 10-20 °C above the core reading).
pub const GPU_HOTSPOT_HOT_CELSIUS: f32 = 100.0;
/// Temperature (°C) at which a CPU or GPU core reading is drawn fully hot.
pub const CORE_HOT_CELSIUS: f32 = 85.0;

/// Where a temperature sits between 40 °C (0) and `hot` (1), for colors.
pub fn heat_ratio(celsius: f32, hot: f32) -> f32 {
    (celsius - 40.0) / (hot - 40.0)
}

/// Short notes for a GPU's title line, with how much attention each needs
/// (`None`: just information): running at its power limit, slowed down by
/// the hardware, ECC memory errors.
pub fn gpu_notes(gpu: &GpuStats) -> Vec<(String, Option<Severity>)> {
    let mut notes = Vec::new();
    let slowdown: Vec<&str> = gpu.slowdown_reasons().collect();
    if !slowdown.is_empty() {
        notes.push((
            format!("slowed: {}", slowdown.join(", ")),
            Some(Severity::Warning),
        ));
    } else if !gpu.throttle_reasons.is_empty() {
        notes.push(("power cap".to_owned(), None));
    }
    if let Some(ecc) = gpu.ecc {
        if ecc.uncorrected > 0 {
            notes.push((
                format!("ECC {} uncorrected", ecc.uncorrected),
                Some(Severity::Critical),
            ));
        } else if ecc.corrected > 0 {
            notes.push((format!("ECC {} corrected", ecc.corrected), None));
        }
    }
    notes
}

/// The system memory's ECC state for the memory panel's title: "ECC ok",
/// "ECC 3 corrected" (a warning) or "ECC 1 uncorrected" (critical).
pub fn memory_ecc_note(ecc: EccErrors) -> (String, Option<Severity>) {
    if ecc.uncorrected > 0 {
        (
            format!("ECC {} uncorrected", ecc.uncorrected),
            Some(Severity::Critical),
        )
    } else if ecc.corrected > 0 {
        (
            format!("ECC {} corrected", ecc.corrected),
            Some(Severity::Warning),
        )
    } else {
        ("ECC ok".to_owned(), None)
    }
}

/// A GPU's PCIe link for a tooltip: "PCIe gen 4 x8 (up to gen 4 x16)".
pub fn pcie_text(link: &PcieLink) -> String {
    let now = format!("PCIe gen {} x{}", link.generation, link.width);
    if (link.generation, link.width) == (link.max_generation, link.max_width) {
        now
    } else {
        format!(
            "{now} (up to gen {} x{}; the link slows down when idle)",
            link.max_generation, link.max_width
        )
    }
}

/// How long it has been since `since` (e.g. a host's last data) and when
/// that was, in local time: "5m (since 14:03)", "2d03h (since Tue 14:03)".
pub fn since_note(since: SystemTime, now: SystemTime) -> String {
    let secs = now.duration_since(since).map_or(0, |d| d.as_secs());
    let span = match secs {
        0..60 => format!("{secs}s"),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h{:02}m", secs / 3_600, secs % 3_600 / 60),
        _ => format!("{}d{:02}h", secs / 86_400, secs % 86_400 / 3_600),
    };
    let at = local(since);
    let clock = if at.date() == local(now).date() {
        at.strftime("%H:%M")
    } else if secs < 6 * 86_400 {
        at.strftime("%a %H:%M")
    } else {
        at.strftime("%b %d %H:%M")
    };
    format!("{span} (since {clock})")
}

/// "agent 0.8.2" when `snapshot` comes from a rigtop of another version
/// than this one (an agent not updated yet), else `None`.
pub fn version_note(snapshot: &Snapshot) -> Option<String> {
    let version = &snapshot.host.rigtop_version;
    (!version.is_empty() && version != env!("CARGO_PKG_VERSION"))
        .then(|| format!("agent {version}"))
}

/// Hover text explaining a [`version_note`].
pub fn version_hint(snapshot: &Snapshot) -> String {
    format!(
        "this host runs rigtop {}, this machine {}: install the same version on both \
         for every reading",
        snapshot.host.rigtop_version,
        env!("CARGO_PKG_VERSION")
    )
}

/// Shown next to the uptime of a host that needs a reboot to finish an
/// update ([`crate::snapshot::HostInfo::reboot_required`]).
pub const REBOOT_NOTE: &str = "reboot needed";

/// Hover text for [`REBOOT_NOTE`], with the reason when known.
pub fn reboot_hint(reason: &str) -> String {
    let mut hint = "a reboot is needed to finish an update".to_owned();
    if !reason.is_empty() {
        hint.push_str(&format!(" ({reason})"));
    }
    hint
}

/// How a disk's request time looks: yellow from 100 ms, red from 500 ms
/// (an SSD answers in well under a millisecond, a busy hard disk in tens).
pub fn latency_severity(ms: f32) -> Option<Severity> {
    if ms >= 500.0 {
        Some(Severity::Critical)
    } else if ms >= 100.0 {
        Some(Severity::Warning)
    } else {
        None
    }
}

/// Round trips at least this long (milliseconds) are shown as slow.
pub const SLOW_LINK_MS: f32 = 500.0;

/// The round trip of a remote host's link, for its title ("12ms"), and
/// whether it is slow.
pub fn link_rtt_text(snapshot: &Snapshot) -> Option<(String, bool)> {
    let ms = snapshot.link_rtt_ms?;
    Some((format::latency(ms), ms >= SLOW_LINK_MS))
}

/// Hover text for [`link_rtt_text`].
pub const LINK_RTT_HINT: &str = "round trip to the agent over SSH (every 5 s)";

/// The "42.1%" of a running scan's "42.12% done".
fn scan_percent(scan: &str) -> Option<String> {
    let done = scan.find("% done")?;
    let start = scan[..done].rfind(' ').map_or(0, |i| i + 1);
    let value: f32 = scan[start..done].parse().ok()?;
    Some(format!("{value:.1}%"))
}

/// A ZFS pool's `scan:` line made short, with how much attention it needs:
/// "scrub Oct 31, repaired 27.7M" (warning), "scrub Oct 31, 442 errors"
/// (critical), "resilver 42.1% done", "no scrub yet" (warning).
pub fn zfs_scan_summary(scan: &str) -> (String, Option<Severity>) {
    // "... on Sat Oct 31 19:33:41 2026" -> "Oct 31".
    let date = scan.rsplit_once(" on ").map(|(_, when)| {
        let words: Vec<&str> = when.split_whitespace().collect();
        match words.as_slice() {
            [_, month, day, ..] => format!("{month} {day}"),
            _ => when.to_owned(),
        }
    });
    let errors = scan
        .split_once(" with ")
        .and_then(|(_, rest)| rest.split_whitespace().next()?.parse::<u64>().ok())
        .unwrap_or(0);
    let repaired = scan
        .split_once("repaired ")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .filter(|amount| *amount != "0B");
    if scan.starts_with("none requested") {
        return ("no scrub yet".to_owned(), Some(Severity::Warning));
    }
    if scan.contains("in progress") || scan.starts_with("scrub paused") {
        let what = scan.split_whitespace().next().unwrap_or("scan");
        let state = if scan.starts_with("scrub paused") {
            "paused"
        } else {
            "running"
        };
        let done = scan_percent(scan).map_or(String::new(), |p| format!(" {p}"));
        let severity = (what == "resilver").then_some(Severity::Warning);
        return (format!("{what} {state}{done}"), severity);
    }
    let what = if scan.starts_with("resilvered") {
        "resilver"
    } else {
        "scrub"
    };
    let mut text = match &date {
        Some(date) => format!("{what} {date}"),
        None => what.to_owned(),
    };
    let severity = if errors > 0 {
        text.push_str(&format!(", {errors} errors"));
        Some(Severity::Critical)
    } else if let (Some(amount), "scrub") = (repaired, what) {
        text.push_str(&format!(", repaired {amount}"));
        Some(Severity::Warning)
    } else {
        text.push_str(", ok");
        None
    };
    (text, severity)
}

/// Label before the pressure readings ("Stall cpu 3% mem 0% io 6%").
pub const PRESSURE_LABEL: &str = "Stall";

/// One pressure reading for display: the share of the last 10 seconds in
/// which some task waited for the resource.
#[derive(Debug, Clone, PartialEq)]
pub struct PressureItem {
    /// "cpu", "mem" or "io".
    pub name: &'static str,
    /// e.g. "6%".
    pub value: String,
    /// Its alert threshold is reached.
    pub warn: bool,
}

/// The readings shown next to the load average: those of at least 1%, or
/// raising an alert under `limits` (marked). Empty while nothing waits.
///
/// A reading shows the 10-second "some" figure, which follows the load
/// quickly; while its alert is raised it shows the figure the alert is on
/// instead (memory: "some" over 60 s, I/O: "full" over 60 s), so that the
/// number matches the alert and a marked reading never reads "0%".
pub fn pressure_items(pressure: &Pressure, limits: &AlertsConfig) -> Vec<PressureItem> {
    let item = |name, now: f32, alerted: Option<(f32, f64)>| {
        // `alerted`: the alert's figure and threshold (0 turns it off).
        let warn = alerted.filter(|&(value, limit)| limit > 0.0 && value as f64 >= limit);
        let value = warn.map_or(now, |(value, _)| value);
        PressureItem {
            name,
            value: format!("{value:.0}%"),
            warn: warn.is_some(),
        }
    };
    let items = [
        item("cpu", pressure.cpu.some_avg10, None),
        item(
            "mem",
            pressure.memory.some_avg10,
            Some((
                pressure.memory.some_avg60,
                limits.memory_pressure_warning_percent,
            )),
        ),
        item(
            "io",
            pressure.io.some_avg10,
            Some((pressure.io.full_avg60, limits.io_pressure_warning_percent)),
        ),
    ];
    items
        .into_iter()
        .filter(|item| item.warn || item.value != "0%")
        .collect()
}

/// Hover text for the pressure readings: what they mean, with the "full"
/// figures and the minute averages.
pub fn pressure_details(pressure: &Pressure) -> String {
    let line = |name: &str, levels: &crate::snapshot::PressureLevels| {
        format!(
            "{name}: some {:.0}% / {:.0}%, full {:.0}% / {:.0}%",
            levels.some_avg10, levels.some_avg60, levels.full_avg10, levels.full_avg60
        )
    };
    [
        "Share of time tasks waited (10 s / 60 s averages); some: at least one \
         task, full: all of them"
            .to_owned(),
        line("cpu", &pressure.cpu),
        line("memory", &pressure.memory),
        line("io", &pressure.io),
    ]
    .join("\n")
}

/// [`alerts_with`] the default thresholds.
pub fn alerts(snapshot: &Snapshot) -> Vec<Alert> {
    alerts_with(snapshot, &AlertsConfig::default())
}

/// Conditions in `snapshot` that need attention, most severe first:
/// storage errors and failing drives, degraded RAID, full filesystems, OOM
/// kills, full memory, hot CPUs, GPUs and drives, judged by `limits` (0
/// turns a threshold off).
pub fn alerts_with(snapshot: &Snapshot, limits: &AlertsConfig) -> Vec<Alert> {
    // A threshold of 0 (or less) is turned off.
    let reached = |value: f64, limit: f64| limit > 0.0 && value >= limit;
    let mut alerts = Vec::new();
    let mut add = |severity, text: String| alerts.push(Alert { severity, text });
    for fs in &snapshot.raid.btrfs {
        let name = fs
            .mount_points
            .first()
            .map_or(fs.fsid.as_str(), String::as_str);
        let missing = fs.device_stats.iter().filter(|d| d.missing).count();
        if missing > 0 {
            add(
                Severity::Critical,
                format!("btrfs {name}: {missing} device(s) missing"),
            );
        }
        let errors: u64 = fs
            .device_stats
            .iter()
            .map(|d| d.total_errors())
            .fold(0, u64::saturating_add);
        if errors > 0 {
            // Which drives: the one to replace.
            let devices: Vec<String> = fs
                .device_stats
                .iter()
                .filter(|d| d.total_errors() > 0)
                .map(|d| d.label())
                .collect();
            add(
                Severity::Critical,
                format!("btrfs {name}: {errors} I/O errors ({})", devices.join(", ")),
            );
        }
        if let Some(scrub) = &fs.scrub {
            if scrub.uncorrectable > 0 {
                add(
                    Severity::Critical,
                    format!(
                        "btrfs {name}: scrub found {} uncorrectable errors",
                        scrub.uncorrectable
                    ),
                );
            } else if scrub.errors > 0 {
                let detail = if scrub.corrected > 0 {
                    format!("scrub corrected {} errors", scrub.corrected)
                } else {
                    format!("scrub found {} errors", scrub.errors)
                };
                add(Severity::Warning, format!("btrfs {name}: {detail}"));
            }
        }
    }
    for md in &snapshot.raid.md {
        if md.active && md.is_degraded() {
            add(
                Severity::Critical,
                format!("{} ({}) degraded", md.name, md.level),
            );
        } else if !md.active {
            add(Severity::Warning, format!("{} inactive", md.name));
        }
        if let Some(sync) = &md.sync {
            add(
                Severity::Warning,
                format!("{} {} {:.0}%", md.name, sync.action, sync.percent),
            );
        }
    }
    for pool in &snapshot.raid.zfs {
        if pool.is_failing() {
            add(
                Severity::Critical,
                format!("zfs {} {}", pool.name, pool.state),
            );
        } else if !pool.is_online() {
            add(
                Severity::Warning,
                format!("zfs {} {}", pool.name, pool.state),
            );
        }
        if let Some(errors) = pool.data_errors.filter(|e| *e > 0) {
            add(
                Severity::Critical,
                format!("zfs {}: {errors} data errors", pool.name),
            );
        }
        for device in pool.troubled_devices() {
            let text = if device.is_unhealthy() {
                format!("zfs {}: {} {}", pool.name, device.name, device.state)
            } else {
                format!(
                    "zfs {}: {} has {} errors",
                    pool.name,
                    device.name,
                    device.errors()
                )
            };
            add(Severity::Warning, text);
        }
        if let Some(scan) = &pool.scan
            && scan.starts_with("resilver in progress")
        {
            let done = scan_percent(scan).unwrap_or_default();
            add(
                Severity::Warning,
                format!("zfs {} resilver {done}", pool.name),
            );
        }
    }
    for unit in &snapshot.failed_units {
        if !limits.ignored_units.contains(unit) {
            add(Severity::Warning, format!("systemd: {unit} failed"));
        }
    }
    for ups in &snapshot.ups {
        for (severity, text) in ups_alerts(ups) {
            add(severity, text);
        }
    }
    for smart in &snapshot.smart {
        if let Some(error) = &smart.error {
            add(
                Severity::Warning,
                format!("{}: SMART unreadable ({error})", smart.device),
            );
        } else if smart.passed == Some(false) {
            add(
                Severity::Critical,
                format!("{}: SMART failed", smart.device),
            );
        } else if smart.needs_attention() {
            add(
                Severity::Critical,
                format!("{}: SMART warning", smart.device),
            );
        }
    }
    for fs in &snapshot.filesystems {
        let used = fs.total_bytes.saturating_sub(fs.available_bytes);
        let percent = used as f64 / fs.total_bytes.max(1) as f64 * 100.0;
        let name = fs
            .mount_points
            .first()
            .map_or(fs.device.as_str(), String::as_str);
        if reached(percent, limits.filesystem_critical_percent) {
            add(Severity::Critical, format!("{name} {percent:.0}% full"));
        } else if reached(percent, limits.filesystem_warning_percent) {
            add(Severity::Warning, format!("{name} {percent:.0}% full"));
        }
        let soon = limits.filesystem_full_warning_hours * 3600.0;
        if let Some(secs) = fs.full_in_secs
            && soon > 0.0
            && secs as f64 <= soon
        {
            add(
                Severity::Warning,
                format!("{name} full in ~{}", format::duration(secs)),
            );
        }
    }
    if let Some(text) = oom_alert(&snapshot.memory.oom_kills) {
        add(Severity::Critical, text);
    }
    let memory = &snapshot.memory;
    let percent = memory.used_bytes as f64 / memory.total_bytes.max(1) as f64 * 100.0;
    if memory.total_bytes > 0 && reached(percent, limits.memory_warning_percent) {
        add(Severity::Warning, format!("memory {percent:.0}% used"));
    }
    let percent = memory.swap_used_bytes as f64 / memory.swap_total_bytes.max(1) as f64 * 100.0;
    if memory.swap_total_bytes > 0 && reached(percent, limits.swap_warning_percent) {
        add(Severity::Warning, format!("swap {percent:.0}% used"));
    }
    if let Some(ecc) = memory.ecc {
        if ecc.uncorrected > 0 {
            add(
                Severity::Critical,
                format!("memory: {} uncorrected ECC errors", ecc.uncorrected),
            );
        }
        let limit = limits.memory_ecc_corrected_warning;
        if limit > 0 && ecc.corrected >= limit {
            add(
                Severity::Warning,
                format!("memory: {} corrected ECC errors", ecc.corrected),
            );
        }
    }
    if let Some(pressure) = &snapshot.pressure {
        let memory = pressure.memory.some_avg60 as f64;
        if reached(memory, limits.memory_pressure_warning_percent) {
            add(Severity::Warning, format!("memory pressure {memory:.0}%"));
        }
        let io = pressure.io.full_avg60 as f64;
        if reached(io, limits.io_pressure_warning_percent) {
            add(Severity::Warning, format!("I/O pressure {io:.0}%"));
        }
    }
    let hottest_cpu = snapshot
        .cpu
        .temperatures
        .iter()
        .map(|t| t.celsius)
        .chain(snapshot.cpu.per_core_celsius.iter().flatten().copied())
        .fold(f32::NAN, f32::max);
    if reached(hottest_cpu as f64, limits.cpu_warning_celsius as f64) {
        add(Severity::Warning, format!("CPU at {hottest_cpu:.0}°C"));
    }
    for gpu in &snapshot.gpus {
        if let Some(t) = gpu
            .temperature_c
            .filter(|t| reached(*t as f64, limits.gpu_warning_celsius as f64))
        {
            add(Severity::Warning, format!("GPU {} at {t:.0}°C", gpu.index));
        }
        if let Some(t) = gpu
            .memory_temperature_c
            .filter(|t| reached(*t as f64, limits.gpu_memory_warning_celsius as f64))
        {
            add(
                Severity::Warning,
                format!("GPU {} memory at {t:.0}°C", gpu.index),
            );
        }
        if let (Some(used), Some(total)) = (gpu.memory_used_bytes, gpu.memory_total_bytes)
            && total > 0
        {
            let percent = used as f64 / total as f64 * 100.0;
            if reached(percent, limits.gpu_memory_warning_percent) {
                add(
                    Severity::Warning,
                    format!("GPU {} memory {percent:.0}% used", gpu.index),
                );
            }
        }
        let slowdown: Vec<&str> = gpu.slowdown_reasons().collect();
        if !slowdown.is_empty() {
            add(
                Severity::Warning,
                format!("GPU {} slowed down ({})", gpu.index, slowdown.join(", ")),
            );
        }
        if let Some(ecc) = gpu.ecc.filter(|e| e.uncorrected > 0) {
            add(
                Severity::Critical,
                format!(
                    "GPU {}: {} uncorrected ECC errors",
                    gpu.index, ecc.uncorrected
                ),
            );
        }
    }
    for (device, celsius) in drive_temperatures(snapshot) {
        if reached(celsius as f64, limits.drive_warning_celsius as f64) {
            add(Severity::Warning, format!("{device} at {celsius:.0}°C"));
        }
    }
    for net in &snapshot.networks {
        if reached(
            net.recent_errors as f64,
            limits.network_errors_warning as f64,
        ) {
            add(
                Severity::Warning,
                format!(
                    "{}: {} errors in the last hour",
                    net.name, net.recent_errors
                ),
            );
        }
    }
    // Stable sort keeps the order above within each severity.
    alerts.sort_by_key(|a| std::cmp::Reverse(a.severity));
    alerts
}

/// The alert for processes the OOM killer stopped: the likely ones by
/// name ("OOM killer stopped python3 (likely)"), so that another victim is
/// a new alert.
fn oom_alert(kills: &[OomKill]) -> Option<String> {
    let mut names: Vec<&str> = Vec::new();
    for name in kills
        .iter()
        .rev()
        .filter_map(|k| k.likely_process.as_deref())
    {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let likely = if names.is_empty() {
        String::new()
    } else {
        format!(" (likely {})", names.join(", "))
    };
    match kills.len() {
        0 => None,
        1 => Some(match names.first() {
            Some(name) => format!("OOM killer stopped {name} (likely)"),
            None => "OOM killer stopped a process".to_owned(),
        }),
        n => Some(format!("OOM killer stopped {n} processes{likely}")),
    }
}

/// (device, °C) of each drive: SMART results, then NVMe drives without
/// them from their hwmon sensor ("Composite", the drive's own summary).
fn drive_temperatures(snapshot: &Snapshot) -> Vec<(String, f32)> {
    let mut drives: Vec<(String, f32)> = snapshot
        .smart
        .iter()
        .filter_map(|s| Some((s.device.clone(), s.temperature_c?)))
        .collect();
    for chip in snapshot.sensors.iter().filter(|c| c.name == "nvme") {
        // The chip key is "nvme:<device>".
        let device = chip.key.split_once(':').map_or(chip.key.as_str(), |k| k.1);
        if drives.iter().any(|(d, _)| d == device) {
            continue;
        }
        let composite = chip
            .temperatures
            .iter()
            .find(|t| t.label == "Composite")
            .or(chip.temperatures.first());
        if let Some(t) = composite {
            drives.push((device.to_owned(), t.celsius));
        }
    }
    drives
}

/// The columns of an overview card's process list: see
/// [`overview_process_columns`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewProcessColumns {
    /// Width of the program names, in characters.
    pub program: usize,
    /// The other columns, in the order they are shown in, and their widths
    /// (the gap to the column before included).
    pub columns: Vec<(OverviewProcessColumn, usize)>,
}

/// Narrowest the program names get next to CPU, memory and VRAM.
const OVERVIEW_PROGRAM_MIN_CHARS: usize = 16;
/// The program names the other columns must leave.
const OVERVIEW_PROGRAM_GOOD_CHARS: usize = 20;
/// The program names next to command lines.
const OVERVIEW_PROGRAM_WITH_COMMAND_CHARS: usize = 24;
/// Narrowest command lines worth showing.
const OVERVIEW_COMMAND_MIN_CHARS: usize = 12;

/// The columns of an overview card's process list, for a card `chars`
/// characters wide: those of `wanted` (`[overview] process_columns`) that
/// fit, GPU columns only on a host with `gpus`.
///
/// They depend on the card's width and the host, never on the names shown,
/// so that nothing moves from one update to the next. The numbers have
/// fixed widths at the right edge, and the program names take the rest
/// (or, with command lines, a fixed width next to them).
pub fn overview_process_columns(
    chars: usize,
    gpus: bool,
    wanted: &[OverviewProcessColumn],
) -> OverviewProcessColumns {
    use OverviewProcessColumn::{Command, Cpu, Disk, Gpu, Memory, User, Vram};
    // Kept first when the card is narrow, with the names each must leave.
    let by_priority = [
        (Cpu, 8),
        (Memory, 8),
        (Vram, OVERVIEW_PROGRAM_MIN_CHARS),
        (Gpu, OVERVIEW_PROGRAM_GOOD_CHARS),
        (Disk, OVERVIEW_PROGRAM_GOOD_CHARS),
        (User, OVERVIEW_PROGRAM_GOOD_CHARS),
    ];
    let mut shown = Vec::new();
    let mut fixed = 0;
    for (column, program) in by_priority {
        let fits = chars >= fixed + column.chars() + program;
        if wanted.contains(&column) && (gpus || !column.needs_gpu()) && fits {
            shown.push(column);
            fixed += column.chars();
        }
    }
    let rest = chars.saturating_sub(fixed).max(8);
    let command_fits = rest >= OVERVIEW_PROGRAM_WITH_COMMAND_CHARS + OVERVIEW_COMMAND_MIN_CHARS;
    let (program, command) = if wanted.contains(&Command) && command_fits {
        let program = OVERVIEW_PROGRAM_WITH_COMMAND_CHARS;
        (program, Some(rest - program))
    } else {
        (rest, None)
    };
    let columns = OverviewProcessColumn::ORDER
        .into_iter()
        .filter_map(|column| match column {
            Command => command.map(|width| (column, width)),
            _ => shown.contains(&column).then(|| (column, column.chars())),
        })
        .collect();
    OverviewProcessColumns { program, columns }
}

/// What `column` shows for `process` on an overview card (`gpu`: its
/// entry of [`gpu_usage_by_pid`]); empty where there is nothing to say.
pub fn overview_process_text(
    column: OverviewProcessColumn,
    process: &ProcessInfo,
    gpu: (Option<f32>, Option<u64>),
) -> String {
    match column {
        OverviewProcessColumn::Command => match crate::serving::served_model(process) {
            Some(model) => format!("{model}  {}", process.command),
            None => process.command.clone(),
        },
        OverviewProcessColumn::User => process.user.clone(),
        OverviewProcessColumn::Cpu => format!("{:.1}", process.cpu_percent),
        OverviewProcessColumn::Memory => format::bytes(process.memory_bytes),
        OverviewProcessColumn::Disk => disk_rate_text(process),
        OverviewProcessColumn::Gpu => gpu.0.map_or(String::new(), |g| format!("{g:.0}")),
        OverviewProcessColumn::Vram => gpu
            .1
            .filter(|v| *v > 0)
            .map_or(String::new(), format::bytes),
    }
}

/// pid -> (highest SM %, total VRAM) across the GPUs.
pub fn gpu_usage_by_pid(snapshot: &Snapshot) -> HashMap<u32, (Option<f32>, Option<u64>)> {
    let mut gpu_usage: HashMap<u32, (Option<f32>, Option<u64>)> = HashMap::new();
    for gpu in &snapshot.gpus {
        for p in &gpu.processes {
            let entry = gpu_usage.entry(p.pid).or_default();
            if let Some(sm) = p.sm_percent {
                entry.0 = Some(entry.0.map_or(sm, |v| v.max(sm)));
            }
            if let Some(mem) = p.memory_bytes {
                entry.1 = Some(entry.1.unwrap_or(0) + mem);
            }
        }
    }
    gpu_usage
}

/// What one process, or several together, use.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    /// How many processes this adds up.
    pub processes: usize,
    /// Where known for any of them.
    pub threads: Option<u32>,
    pub cpu_percent: f32,
    /// Resident memory. A sum counts memory the processes share once for
    /// each of them, so it is more than they really take.
    pub memory_bytes: u64,
    pub read_bytes_per_sec: f64,
    pub write_bytes_per_sec: f64,
    /// The highest per-GPU SM utilization of each process, summed, where
    /// any uses a GPU.
    pub gpu_percent: Option<f32>,
    /// VRAM across all GPUs.
    pub vram_bytes: Option<u64>,
}

impl Usage {
    /// What `process` uses, with its entry of [`gpu_usage_by_pid`].
    fn of(process: &ProcessInfo, gpu: Option<&(Option<f32>, Option<u64>)>) -> Self {
        let (gpu_percent, vram_bytes) = gpu.copied().unwrap_or_default();
        Self {
            processes: 1,
            threads: process.threads,
            cpu_percent: process.cpu_percent,
            memory_bytes: process.memory_bytes,
            read_bytes_per_sec: process.read_bytes_per_sec,
            write_bytes_per_sec: process.write_bytes_per_sec,
            gpu_percent,
            vram_bytes,
        }
    }

    /// Adds what `other` uses. Saturating: the numbers may come from
    /// another host.
    fn add(&mut self, other: &Usage) {
        fn sum<T>(a: Option<T>, b: Option<T>, add: fn(T, T) -> T) -> Option<T> {
            match (a, b) {
                (Some(a), Some(b)) => Some(add(a, b)),
                (a, b) => a.or(b),
            }
        }
        self.processes += other.processes;
        self.threads = sum(self.threads, other.threads, u32::saturating_add);
        self.cpu_percent += other.cpu_percent;
        self.memory_bytes = self.memory_bytes.saturating_add(other.memory_bytes);
        self.read_bytes_per_sec += other.read_bytes_per_sec;
        self.write_bytes_per_sec += other.write_bytes_per_sec;
        self.gpu_percent = sum(self.gpu_percent, other.gpu_percent, |a, b| a + b);
        self.vram_bytes = sum(self.vram_bytes, other.vram_bytes, u64::saturating_add);
    }

    /// Disk reads plus writes (bytes/s), the Disk column.
    pub fn disk_rate(&self) -> f64 {
        self.read_bytes_per_sec + self.write_bytes_per_sec
    }

    /// Order by the column `key`; `None` for columns that are not usage.
    fn compare(&self, other: &Usage, key: SortKey) -> Option<std::cmp::Ordering> {
        Some(match key {
            SortKey::Threads => self.threads.cmp(&other.threads),
            SortKey::Memory => self.memory_bytes.cmp(&other.memory_bytes),
            SortKey::Cpu => self.cpu_percent.total_cmp(&other.cpu_percent),
            SortKey::Disk => self.disk_rate().total_cmp(&other.disk_rate()),
            SortKey::Gpu => self
                .gpu_percent
                .unwrap_or(-1.0)
                .total_cmp(&other.gpu_percent.unwrap_or(-1.0)),
            SortKey::Vram => self.vram_bytes.cmp(&other.vram_bytes),
            SortKey::Pid | SortKey::Name | SortKey::User | SortKey::Container => return None,
        })
    }
}

/// Adds up what `processes` use under the name `name_of` gives each;
/// processes without one are left out.
fn usage_by_name<'a>(
    snapshot: &Snapshot,
    processes: impl Iterator<Item = &'a ProcessInfo>,
    name_of: impl Fn(&'a ProcessInfo) -> Option<&'a str>,
) -> HashMap<&'a str, Usage> {
    let gpu_usage = gpu_usage_by_pid(snapshot);
    let mut by_name: HashMap<&str, Usage> = HashMap::new();
    for process in processes {
        if let Some(name) = name_of(process) {
            by_name
                .entry(name)
                .or_default()
                .add(&Usage::of(process, gpu_usage.get(&process.pid)));
        }
    }
    by_name
}

/// What the processes of one container use together.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerUsage {
    pub name: String,
    pub processes: usize,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    /// Summed over its processes, where any uses a GPU.
    pub gpu_percent: Option<f32>,
    pub vram_bytes: Option<u64>,
}

/// The containers of `snapshot`'s processes with what they use, the
/// busiest (CPU, then memory) first. Empty when no process runs in one.
pub fn container_usage(snapshot: &Snapshot) -> Vec<ContainerUsage> {
    let by_name = usage_by_name(snapshot, snapshot.processes.iter(), |p| {
        p.container.as_deref()
    });
    let mut list: Vec<ContainerUsage> = by_name
        .into_iter()
        .map(|(name, usage)| ContainerUsage {
            name: name.to_owned(),
            processes: usage.processes,
            cpu_percent: usage.cpu_percent,
            memory_bytes: usage.memory_bytes,
            gpu_percent: usage.gpu_percent,
            vram_bytes: usage.vram_bytes,
        })
        .collect();
    list.sort_by(|a, b| {
        b.cpu_percent
            .total_cmp(&a.cpu_percent)
            .then(b.memory_bytes.cmp(&a.memory_bytes))
            .then(a.name.cmp(&b.name))
    });
    list
}

/// The processes of one name and what they use together.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessGroup {
    pub name: String,
    pub usage: Usage,
}

/// The processes `query` shows, added up by name and sorted like the
/// process table (see [`group_sort`]).
pub fn process_groups(snapshot: &Snapshot, query: &ProcessQuery<'_>) -> Vec<ProcessGroup> {
    let filter = query.filter.to_lowercase();
    let shown = query
        .candidates(snapshot)
        .filter(|p| filter_matches(p, &filter));
    let mut groups: Vec<ProcessGroup> = usage_by_name(snapshot, shown, |p| Some(p.name.as_str()))
        .into_iter()
        .map(|(name, usage)| ProcessGroup {
            name: name.to_owned(),
            usage,
        })
        .collect();
    let (key, descending) = group_sort(query.sort_key, query.descending);
    groups.sort_by_cached_key(|g| (g.name.to_lowercase(), g.name.clone()));
    if key == SortKey::Name {
        if descending {
            groups.reverse();
        }
    } else {
        // Stable: programs using the same stay in the order of their names.
        groups.sort_by(|a, b| {
            let ordering = a
                .usage
                .compare(&b.usage, key)
                .unwrap_or(std::cmp::Ordering::Equal);
            if descending {
                ordering.reverse()
            } else {
                ordering
            }
        });
    }
    groups
}

/// The first process, the parent of nearly all others on Unix.
const INIT_PID: u32 = 1;

/// Which processes of the tree are folded: shown as one row, with what the
/// processes under them use added to their own.
///
/// Folding is by pid. [`Folds::follow`] has to see every snapshot, to
/// notice when a pid went to another process.
#[derive(Debug, Clone, Default)]
pub struct Folds {
    /// Every process but the first one starts out folded.
    all: bool,
    /// Processes set the other way than `all` says, with when each was
    /// last seen (the host's clock, milliseconds since the Unix epoch).
    toggled: HashMap<u32, u64>,
}

impl Folds {
    /// Whether the process `pid` is folded, if it has any under it.
    pub fn is_folded(&self, pid: u32) -> bool {
        (self.all && pid != INIT_PID) != self.toggled.contains_key(&pid)
    }

    /// Whether everything is unfolded.
    pub fn is_empty(&self) -> bool {
        !self.all && self.toggled.is_empty()
    }

    /// Folds or unfolds the process `pid` of `snapshot`.
    pub fn toggle(&mut self, pid: u32, snapshot: &Snapshot) {
        if self.toggled.remove(&pid).is_none() {
            self.toggled.insert(pid, snapshot.timestamp_ms);
        }
    }

    /// Folds every process, also ones to come, but the first one (pid 1),
    /// which would leave a single row.
    pub fn fold_all(&mut self) {
        self.all = true;
        self.toggled.clear();
    }

    /// Unfolds every process.
    pub fn unfold_all(&mut self) {
        *self = Self::default();
    }

    /// Whether [`Folds::fold_all`] is in effect.
    pub fn all(&self) -> bool {
        self.all
    }

    /// Forgets the processes whose pid belongs to another one in
    /// `snapshot`: one that started after the process was last seen.
    /// Processes that are missing are kept, as a source may leave some out.
    pub fn follow(&mut self, snapshot: &Snapshot) {
        // Run times are whole seconds.
        const ROUNDING_MS: u64 = 1000;
        if self.toggled.is_empty() {
            return;
        }
        for process in &snapshot.processes {
            let Some(seen_ms) = self.toggled.get_mut(&process.pid) else {
                continue;
            };
            let started_ms = snapshot
                .timestamp_ms
                .saturating_sub(process.run_time_secs.saturating_mul(1000));
            if started_ms > seen_ms.saturating_add(ROUNDING_MS) {
                self.toggled.remove(&process.pid);
            } else {
                *seen_ms = snapshot.timestamp_ms;
            }
        }
    }
}

/// Says that an action on a folded process leaves out the `hidden` ones
/// under it.
pub fn folded_note(hidden: usize) -> String {
    format!("only this process, not the {hidden} folded under it")
}

/// The row of a folded process's details with what its row adds up.
pub fn folded_details(usage: &Usage) -> (&'static str, String) {
    let hidden = usage.processes.saturating_sub(1);
    let mut text = format!(
        "{hidden} under it, together CPU {:.1}%, memory {}",
        usage.cpu_percent,
        format::bytes(usage.memory_bytes)
    );
    if let Some(vram) = usage.vram_bytes {
        text.push_str(&format!(", {} VRAM", format::bytes(vram)));
    }
    ("Folded", text)
}

/// The row standing for the process `pid` in `rows`: its own, or that of
/// the process it is folded under.
pub fn row_of(snapshot: &Snapshot, rows: &[ProcessRow<'_>], pid: u32) -> Option<usize> {
    if let Some(index) = rows.iter().position(|r| r.info.pid == pid) {
        return Some(index);
    }
    if rows.iter().all(|r| r.hidden() == 0) {
        return None;
    }
    let parents: HashMap<u32, Option<u32>> = snapshot
        .processes
        .iter()
        .map(|p| (p.pid, p.parent_pid))
        .collect();
    let mut current = pid;
    // Bounded in case of a loop in inconsistent data.
    for _ in 0..parents.len() {
        current = (*parents.get(&current)?)?;
        if let Some(index) = rows.iter().position(|r| r.info.pid == current) {
            // Shown and unfolded: `pid` is hidden for another reason.
            return (rows[index].hidden() > 0).then_some(index);
        }
    }
    None
}

/// How the process table is filtered and sorted.
#[derive(Debug, Clone, Copy)]
pub struct ProcessQuery<'q> {
    /// Column to sort by.
    pub sort_key: SortKey,
    /// Largest first when true.
    pub descending: bool,
    /// Case-insensitive substring of name, command, user or container, an
    /// exact pid, or ":8080" for what listens on that port (besides what
    /// has that text). A leading "!" leaves out what the rest finds.
    pub filter: &'q str,
    /// Include kernel threads (`kworker` and friends).
    pub show_kernel_threads: bool,
    /// Children under their parents, siblings sorted by `sort_key`. A
    /// filter keeps the ancestors of what it matches.
    pub tree: bool,
    /// Processes folded in the tree. A filter shows it unfolded, so that
    /// what it finds is on the screen.
    pub folds: Option<&'q Folds>,
    /// Only processes of exactly this name (one of [`process_groups`]).
    pub name: Option<&'q str>,
}

impl ProcessQuery<'_> {
    /// The processes to choose from, before the filter.
    fn candidates<'a>(&self, snapshot: &'a Snapshot) -> impl Iterator<Item = &'a ProcessInfo> {
        let (kernel_threads, name) = (self.show_kernel_threads, self.name);
        snapshot
            .processes
            .iter()
            .filter(move |p| kernel_threads || !p.kernel_thread)
            .filter(move |p| name.is_none_or(|name| p.name == name))
    }
}

/// Whether `process` is one `filter` (in lower case) finds: with a leading
/// "!", those the rest does not find.
fn filter_matches(process: &ProcessInfo, filter: &str) -> bool {
    match filter.strip_prefix('!') {
        // Nothing to leave out yet: still typing.
        Some("") => true,
        Some(excluded) => !filter_finds(process, excluded),
        None => filter.is_empty() || filter_finds(process, filter),
    }
}

/// Whether `text` (in lower case, not empty) is in what is known about
/// `process`, or names its pid or port.
fn filter_finds(process: &ProcessInfo, text: &str) -> bool {
    process.name.to_lowercase().contains(text)
        || process.command.to_lowercase().contains(text)
        || process.user.to_lowercase().contains(text)
        || process
            .container
            .as_ref()
            .is_some_and(|c| c.to_lowercase().contains(text))
        || process.pid.to_string() == text
        || port_filter(text).is_some_and(|port| listens_on(process, port))
}

/// Processes of `snapshot` after filtering and sorting, joined with GPU usage.
pub fn process_rows<'a>(snapshot: &'a Snapshot, query: &ProcessQuery<'_>) -> Vec<ProcessRow<'a>> {
    let gpu_usage = gpu_usage_by_pid(snapshot);

    let filter = query.filter.to_lowercase();
    let matches = |p: &ProcessInfo| filter_matches(p, &filter);
    let candidates = query.candidates(snapshot);
    let shown: Vec<&ProcessInfo> = if query.tree && !filter.is_empty() {
        with_ancestors(candidates.collect(), matches)
    } else {
        candidates.filter(|p| matches(p)).collect()
    };
    let mut rows: Vec<ProcessRow<'a>> = shown
        .into_iter()
        .map(|info| ProcessRow {
            info,
            usage: Usage::of(info, gpu_usage.get(&info.pid)),
            tree_prefix: String::new(),
            has_children: false,
        })
        .collect();
    if query.tree
        && filter.is_empty()
        && let Some(folds) = query.folds.filter(|f| !f.is_empty())
    {
        // Before sorting: a folded process sorts by the sums it shows.
        rows = fold(rows, folds);
    }

    let key = query.sort_key;
    rows.sort_by(|a, b| {
        let ordering = match key {
            SortKey::Pid => a.info.pid.cmp(&b.info.pid),
            SortKey::Name => a.info.name.to_lowercase().cmp(&b.info.name.to_lowercase()),
            SortKey::User => a.info.user.cmp(&b.info.user),
            SortKey::Container => match (&a.info.container, &b.info.container) {
                (Some(a), Some(b)) => a.cmp(b),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            },
            _ => a
                .usage
                .compare(&b.usage, key)
                .unwrap_or(std::cmp::Ordering::Equal),
        }
        // Stable tie-breaker so rows do not jump between frames.
        .then(a.info.pid.cmp(&b.info.pid));
        if query.descending {
            ordering.reverse()
        } else {
            ordering
        }
    });
    if query.tree { into_tree(rows) } else { rows }
}

/// The processes `matches` accepts, plus their ancestors among `processes`
/// (so a filtered tree keeps its shape), in the order of `processes`.
fn with_ancestors(
    processes: Vec<&ProcessInfo>,
    matches: impl Fn(&ProcessInfo) -> bool,
) -> Vec<&ProcessInfo> {
    let by_pid: HashMap<u32, &ProcessInfo> = processes.iter().map(|p| (p.pid, *p)).collect();
    let mut keep: HashSet<u32> = HashSet::new();
    for process in processes.iter().filter(|p| matches(p)) {
        let mut current = Some(*process);
        // Stops at a process already kept, which also ends parent loops.
        while let Some(p) = current
            && keep.insert(p.pid)
        {
            current = p.parent_pid.and_then(|pid| by_pid.get(&pid).copied());
        }
    }
    processes
        .into_iter()
        .filter(|p| keep.contains(&p.pid))
        .collect()
}

/// The rows without a parent among `rows`, and those under each row (by
/// position). Processes in a parent loop are under each other only.
fn roots_and_children(rows: &[ProcessRow<'_>]) -> (Vec<usize>, Vec<Vec<usize>>) {
    let index: HashMap<u32, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| (row.info.pid, i))
        .collect();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); rows.len()];
    let mut roots = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        match row.info.parent_pid.and_then(|pid| index.get(&pid)) {
            Some(&parent) if parent != i => children[parent].push(i),
            _ => roots.push(i),
        }
    }
    (roots, children)
}

/// Leaves out the rows under folded processes, whose usage is added to the
/// row of the topmost folded one.
fn fold<'a>(mut rows: Vec<ProcessRow<'a>>, folds: &Folds) -> Vec<ProcessRow<'a>> {
    // By pid, so that a parent loop always folds under the same process.
    rows.sort_by_key(|row| row.info.pid);
    let (roots, children) = roots_and_children(&rows);
    let mut visited = vec![false; rows.len()];
    let mut hidden = vec![false; rows.len()];
    for start in roots.into_iter().chain(0..rows.len()) {
        let mut open = vec![start];
        while let Some(i) = open.pop() {
            if std::mem::replace(&mut visited[i], true) {
                continue;
            }
            if !folds.is_folded(rows[i].info.pid) {
                open.extend(&children[i]);
                continue;
            }
            let mut under = children[i].clone();
            while let Some(k) = under.pop() {
                if std::mem::replace(&mut visited[k], true) {
                    continue;
                }
                hidden[k] = true;
                let usage = rows[k].usage;
                rows[i].usage.add(&usage);
                under.extend(&children[k]);
            }
        }
    }
    let mut hidden = hidden.into_iter();
    rows.retain(|_| !hidden.next().unwrap_or(false));
    rows
}

/// Reorders sorted `rows` depth-first under their parents, keeping the
/// sorted order among siblings, and fills in [`ProcessRow::tree_prefix`]
/// and [`ProcessRow::has_children`].
/// Processes whose parent is not among the rows are roots.
fn into_tree(rows: Vec<ProcessRow<'_>>) -> Vec<ProcessRow<'_>> {
    let (roots, children) = roots_and_children(&rows);
    let mut order: Vec<(usize, String)> = Vec::with_capacity(rows.len());
    let mut visited = vec![false; rows.len()];
    // Processes in a parent loop have no root; they start trees of their own.
    let starts: Vec<usize> = roots.into_iter().chain(0..rows.len()).collect();
    for start in starts {
        // (row, lines of the ancestors, whether it is its parent's last child)
        let mut stack: Vec<(usize, String, Option<bool>)> = vec![(start, String::new(), None)];
        while let Some((i, lead, last)) = stack.pop() {
            if std::mem::replace(&mut visited[i], true) {
                continue;
            }
            let (prefix, child_lead) = match last {
                None => (String::new(), String::new()),
                Some(true) => (format!("{lead}└ "), format!("{lead}  ")),
                Some(false) => (format!("{lead}├ "), format!("{lead}│ ")),
            };
            order.push((i, prefix));
            let kids = &children[i];
            for (k, &child) in kids.iter().enumerate().rev() {
                stack.push((child, child_lead.clone(), Some(k + 1 == kids.len())));
            }
        }
    }
    let mut rows: Vec<Option<ProcessRow<'_>>> = rows.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|(i, prefix)| {
            let mut row = rows[i].take()?;
            row.tree_prefix = prefix;
            row.has_children = !children[i].is_empty();
            Some(row)
        })
        .collect()
}

/// Disk reads plus writes of a process (bytes/s), the Disk column.
pub fn disk_rate(process: &ProcessInfo) -> f64 {
    process.read_bytes_per_sec + process.write_bytes_per_sec
}

/// The Disk column's text: the total rate, blank when idle (also where the
/// counters cannot be read, e.g. other users' processes on Linux).
pub fn disk_rate_text(process: &ProcessInfo) -> String {
    rate_text(disk_rate(process))
}

/// A throughput (bytes/s) for a table, blank when idle.
pub fn rate_text(rate: f64) -> String {
    if rate > 0.0 {
        format::rate(rate)
    } else {
        String::new()
    }
}

/// Shown where the CPU temperatures go when LibreHardwareMonitor cannot be
/// read (Windows; see [`Snapshot::lhm_error`]).
pub const LHM_HINT: &str = "temperatures need LibreHardwareMonitor";

/// Explanation behind [`LHM_HINT`], given the reason it could not be read.
pub fn lhm_help(error: &str) -> String {
    format!(
        "Windows needs LibreHardwareMonitor for temperatures, fans and CPU power.\n\
         Start it and turn on Options → Remote Web Server → Run.\n\
         ([lhm] url = \"\" in the configuration hides this note.)\n\n\
         {error}"
    )
}

/// Name of a signal as shown to the user ("renice" for a priority; see
/// [`action_text`] for the value).
pub fn signal_name(signal: ProcessSignal) -> &'static str {
    match signal {
        ProcessSignal::Terminate => "SIGTERM",
        ProcessSignal::Kill => "SIGKILL",
        ProcessSignal::Stop => "SIGSTOP",
        ProcessSignal::Continue => "SIGCONT",
        ProcessSignal::Nice(_) => "renice",
    }
}

/// What was done, for status lines: "SIGSTOP", "nice 10".
pub fn action_text(signal: ProcessSignal) -> String {
    match signal {
        ProcessSignal::Nice(nice) => format!("nice {nice}"),
        other => signal_name(other).to_owned(),
    }
}

/// Steps of the priority keys and menu items.
pub const NICE_STEP: i32 = 5;

/// The nice value one step lower (`later`) or higher in priority than
/// `process`'s (0 when unknown), within -20..=19; `None` at the end.
pub fn nice_step(process: &ProcessInfo, later: bool) -> Option<i32> {
    let current = process.nice.unwrap_or(0);
    let next = if later {
        (current + NICE_STEP).min(19)
    } else {
        (current - NICE_STEP).max(-20)
    };
    (next != current).then_some(next)
}

/// Whether `process` is paused (SIGSTOP, or stopped by a debugger).
pub fn is_stopped(process: &ProcessInfo) -> bool {
    process.state == "Stopped" || process.state == "Tracing"
}

/// Returns true for container bridges, veth pairs and loopback, which are
/// skipped when choosing and listing interfaces.
pub fn is_virtual_interface(name: &str) -> bool {
    VIRTUAL_IFACE_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Picks the physical interface with the most traffic so far.
pub fn default_interface(snapshot: &Snapshot) -> Option<String> {
    snapshot
        .networks
        .iter()
        .filter(|n| !is_virtual_interface(&n.name))
        .max_by_key(|n| n.rx_total_bytes.saturating_add(n.tx_total_bytes))
        .or_else(|| snapshot.networks.first())
        .map(|n| n.name.clone())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_host_is_stale_only_when_a_sample_is_late() {
        let seconds = std::time::Duration::from_secs;
        assert_eq!(stale_after(seconds(1)), seconds(10));
        assert_eq!(stale_after(seconds(30)), seconds(60));
    }

    #[test]
    fn overview_process_columns_depend_on_the_width_only() {
        use OverviewProcessColumn::{Command, Cpu, Disk, Gpu, Memory, User, Vram};
        let default = OverviewProcessColumn::DEFAULT;
        let names = |chars, gpus, wanted: &[OverviewProcessColumn]| -> Vec<_> {
            overview_process_columns(chars, gpus, wanted)
                .columns
                .into_iter()
                .map(|(c, _)| c)
                .collect()
        };
        // By default: CPU and memory, and GPU use and VRAM where there is
        // a GPU; the names take everything else.
        assert_eq!(names(56, false, &default), [Cpu, Memory]);
        assert_eq!(names(56, true, &default), [Cpu, Memory, Gpu, Vram]);
        assert_eq!(
            overview_process_columns(56, true, &default).program,
            56 - 27
        );
        // A narrow card leaves GPU use out before squeezing the names.
        assert_eq!(names(40, true, &default), [Cpu, Memory, Vram]);
        // What the configuration lists, in the host view's order ...
        let all = [Vram, Gpu, Disk, User, Command, Memory, Cpu];
        assert_eq!(
            names(110, true, &all),
            [Command, User, Cpu, Memory, Disk, Gpu, Vram]
        );
        let wide = overview_process_columns(110, true, &all);
        assert_eq!(wide.program, OVERVIEW_PROGRAM_WITH_COMMAND_CHARS);
        // ... as far as there is room.
        assert_eq!(names(62, true, &all), [Cpu, Memory, Disk, Gpu, Vram]);
        assert_eq!(names(30, false, &[]), []);
        // Every width is used up, whatever the card's.
        for chars in 30..200 {
            for gpus in [false, true] {
                for wanted in [&default[..], &all[..]] {
                    let layout = overview_process_columns(chars, gpus, wanted);
                    let total =
                        layout.program + layout.columns.iter().map(|(_, w)| w).sum::<usize>();
                    assert_eq!(total, chars, "{chars} characters, GPUs: {gpus}");
                }
            }
        }
    }

    use super::*;
    use crate::snapshot::{EccErrors, GpuProcess, NetworkStats};

    #[test]
    fn process_details_rows() {
        let mut snapshot = Snapshot::default();
        let mut shell = process(20, "zsh", 0.0, false);
        shell.parent_pid = Some(1);
        let mut python = process(30, "python", 99.5, false);
        python.parent_pid = Some(20);
        python.command = "python train.py --epochs 10".to_owned();
        python.container = Some("trainer".to_owned());
        python.run_time_secs = 3_660;
        snapshot.processes = vec![process(1, "systemd", 0.0, false), shell, python];
        snapshot.gpus = vec![GpuStats {
            index: 0,
            processes: vec![GpuProcess {
                pid: 30,
                memory_bytes: Some(2 << 30),
                sm_percent: Some(97.0),
            }],
            ..Default::default()
        }];
        let now = SystemTime::now();
        let rows = process_details(&snapshot, 30, now).unwrap();
        let get = |label: &str| {
            rows.iter()
                .find(|(l, _)| *l == label)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("Program"), Some("python (pid 30)"));
        assert_eq!(get("Parents"), Some("systemd (1) › zsh (20)"));
        assert_eq!(get("Children"), None);
        assert_eq!(get("Container"), Some("trainer"));
        assert!(get("Running").unwrap().starts_with("1h01m (since "));
        assert_eq!(get("GPU"), Some("GPU 0 97%, 2.0G VRAM"));
        assert_eq!(get("Command"), Some("python train.py --epochs 10"));
        let shell = process_details(&snapshot, 20, now).unwrap();
        assert!(shell.contains(&("Children", "1".to_owned())));
        assert!(process_details(&snapshot, 99, now).is_none());
        // A run time that cannot be is shown as something, not a panic.
        snapshot.processes[2].run_time_secs = u64::MAX;
        assert!(process_details(&snapshot, 30, now).is_some());
    }

    fn port(protocol: &str, address: &str, port: u16) -> ListeningPort {
        ListeningPort {
            protocol: protocol.to_owned(),
            address: address.to_owned(),
            port,
        }
    }

    /// A server on 8080, a client that mentions the port, a shell, another
    /// user's process and a kernel thread.
    fn listening_snapshot() -> Snapshot {
        let mut server = process(10, "node", 0.0, false);
        server.listening = Some(vec![port("tcp", "127.0.0.1", 8080), port("tcp", "::", 80)]);
        let mut client = process(20, "curl", 0.0, false);
        client.command = "curl http://localhost:8080/".to_owned();
        client.listening = Some(Vec::new());
        Snapshot {
            processes: vec![
                server,
                client,
                process(30, "sshd", 0.0, false),
                process(40, "kworker", 0.0, true),
            ],
            unowned_ports: Some(vec![port("tcp", "0.0.0.0", 22), port("tcp", "::", 22)]),
            ..Default::default()
        }
    }

    #[test]
    fn details_tell_no_ports_from_unknown_ones() {
        let mut snapshot = listening_snapshot();
        let listening = |snapshot: &Snapshot, pid| {
            let rows = process_details(snapshot, pid, SystemTime::now()).unwrap();
            rows.into_iter()
                .find(|(label, _)| *label == "Listening")
                .map(|(_, text)| text)
        };
        assert_eq!(
            listening(&snapshot, 10).unwrap(),
            "tcp 127.0.0.1:8080, tcp [::]:80"
        );
        assert_eq!(listening(&snapshot, 20).unwrap(), "none");
        let unknown = listening(&snapshot, 30).unwrap();
        assert!(unknown.starts_with("unknown (needs root"), "{unknown}");
        assert_eq!(listening(&snapshot, 40), None);
        // Long lists are cut short.
        snapshot.processes[1].listening =
            Some((1..=15).map(|n| port("udp", "0.0.0.0", n)).collect());
        let many = listening(&snapshot, 20).unwrap();
        assert!(many.ends_with("udp 0.0.0.0:12, 3 more"), "{many}");
        // A host that does not report ports.
        snapshot.processes[0].listening = None;
        snapshot.unowned_ports = None;
        let unknown = listening(&snapshot, 10).unwrap();
        assert!(unknown.contains("rigtop 0.40 or later"), "{unknown}");
    }

    #[test]
    fn a_port_in_the_filter_finds_its_process() {
        let snapshot = listening_snapshot();
        let pids = |filter: &str| -> Vec<u32> {
            let query = ProcessQuery {
                filter,
                descending: false,
                ..query(SortKey::Pid)
            };
            process_rows(&snapshot, &query)
                .iter()
                .map(|row| row.info.pid)
                .collect()
        };
        // Besides what has the text, as before.
        assert_eq!(pids(":8080"), [10, 20]);
        assert_eq!(pids(":80"), [10, 20], "\":80\" is in the command too");
        // The whole port, with its colon.
        assert_eq!(pids(":808"), [20]);
        assert_eq!(pids("8080"), [20]);
        assert_eq!(pids(":22"), [0; 0]);
        // Left out instead; processes whose ports are not known stay.
        assert_eq!(pids("!:8080"), [30]);
        assert_eq!(port_filter_note(&snapshot, "!:22"), None);
        for text in [":", ":0", ":+80", ":99999", ":80/", ": 80", "80"] {
            assert_eq!(port_filter(text), None, "{text}");
        }
        let groups = process_groups(
            &snapshot,
            &ProcessQuery {
                filter: ":8080",
                ..query(SortKey::Name)
            },
        );
        assert_eq!(groups.len(), 2);
    }

    #[test]
    fn a_leading_exclamation_mark_leaves_processes_out() {
        let mut snapshot = listening_snapshot();
        snapshot.processes[1].command = "curl http://example.org/!node".to_owned();
        let pids = |filter: &str, tree| -> Vec<u32> {
            let query = ProcessQuery {
                filter,
                descending: false,
                tree,
                ..query(SortKey::Pid)
            };
            process_rows(&snapshot, &query)
                .iter()
                .map(|row| row.info.pid)
                .collect()
        };
        assert_eq!(pids("!SSH", false), [10, 20], "case does not matter");
        assert_eq!(pids("!30", false), [10, 20], "a pid");
        assert_eq!(pids("!3", false), [10, 20, 30], "part of a pid");
        // Typed so far: "!" hides nothing.
        assert_eq!(pids("!", false), [10, 20, 30]);
        // Only the first one means "not".
        assert_eq!(pids("!!node", false), [10, 30]);
        assert_eq!(pids("/!node", false), [20]);
        assert_eq!(pids("!ssh", true), [10, 20]);
        let groups = process_groups(
            &snapshot,
            &ProcessQuery {
                filter: "!curl",
                ..query(SortKey::Name)
            },
        );
        assert!(groups.iter().all(|group| group.name != "curl"));
        assert_eq!(groups.len(), 2);
    }

    #[test]
    fn a_port_without_a_known_process_is_explained() {
        let mut snapshot = listening_snapshot();
        let note = |snapshot: &Snapshot, filter| port_filter_note(snapshot, filter);
        assert_eq!(note(&snapshot, ":8080"), None);
        assert_eq!(note(&snapshot, "sshd"), None);
        assert_eq!(
            note(&snapshot, ":22").unwrap(),
            "process not known (root may see it): tcp 0.0.0.0:22, tcp [::]:22"
        );
        assert!(
            note(&snapshot, ":23")
                .unwrap()
                .starts_with("nothing listens on 23")
        );
        snapshot.unowned_ports = None;
        assert_eq!(note(&snapshot, ":22").unwrap(), PORTS_NOT_REPORTED);
    }

    #[test]
    fn attention_ranks() {
        let alert = |severity| Alert {
            severity,
            text: String::new(),
        };
        assert_eq!(attention_rank(&[], false, false), 2);
        assert_eq!(attention_rank(&[alert(Severity::Warning)], false, false), 1);
        assert_eq!(attention_rank(&[], false, true), 1);
        assert_eq!(
            attention_rank(
                &[alert(Severity::Warning), alert(Severity::Critical)],
                false,
                false
            ),
            0
        );
        assert_eq!(attention_rank(&[], true, false), 0);
    }

    #[test]
    fn gpu_notes_and_pcie() {
        let mut gpu = GpuStats {
            throttle_reasons: vec!["power cap".to_owned()],
            ..Default::default()
        };
        assert_eq!(gpu_notes(&gpu), [("power cap".to_owned(), None)]);
        gpu.throttle_reasons.push("thermal".to_owned());
        gpu.ecc = Some(EccErrors {
            corrected: 3,
            uncorrected: 0,
        });
        assert_eq!(
            gpu_notes(&gpu),
            [
                ("slowed: thermal".to_owned(), Some(Severity::Warning)),
                ("ECC 3 corrected".to_owned(), None)
            ]
        );
        let full = PcieLink {
            generation: 4,
            width: 16,
            max_generation: 4,
            max_width: 16,
        };
        assert_eq!(pcie_text(&full), "PCIe gen 4 x16");
        let idle = PcieLink {
            generation: 1,
            width: 8,
            ..full
        };
        assert!(pcie_text(&idle).starts_with("PCIe gen 1 x8 (up to gen 4 x16;"));
    }

    fn process(pid: u32, name: &str, cpu: f32, kernel: bool) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: name.to_owned(),
            cpu_percent: cpu,
            kernel_thread: kernel,
            ..Default::default()
        }
    }

    fn query(sort_key: SortKey) -> ProcessQuery<'static> {
        ProcessQuery {
            sort_key,
            descending: sort_key.descending_by_default(),
            filter: "",
            show_kernel_threads: false,
            tree: false,
            folds: None,
            name: None,
        }
    }

    #[test]
    fn history_keeps_newest_samples() {
        let mut history = History::default();
        for i in 0..(HISTORY_LEN + 5) {
            history.push(i as f64);
        }
        assert_eq!(
            history.last(2),
            vec![(HISTORY_LEN + 3) as f64, (HISTORY_LEN + 4) as f64]
        );
        assert_eq!(history.last(HISTORY_LEN * 2).len(), HISTORY_LEN);
        assert_eq!(history.max_of_last(3), (HISTORY_LEN + 4) as f64);
    }

    #[test]
    fn graph_spans_spread_samples_over_the_width() {
        let second = Duration::from_secs(1);
        let mut history = History::default();
        for i in 0..120 {
            history.push(i as f64);
        }
        // Fit: one sample per column, the newest ones.
        assert_eq!(
            history.graph(3, GraphSpan::Fit, second),
            vec![117.0, 118.0, 119.0]
        );
        // A minute on 30 columns: two samples averaged per column.
        let minute = history.graph(30, GraphSpan::Secs(60), second);
        assert_eq!(minute.len(), 30);
        assert_eq!(minute[0], 60.5);
        assert_eq!(minute[29], 118.5);
        // Fewer samples than columns: interpolated between them.
        let stretched = history.graph(120, GraphSpan::Secs(60), Duration::from_secs(2));
        // (30 samples, 4 columns each, at fixed positions: the newest column
        // is the last one at or before the newest sample.)
        assert_eq!(stretched.len(), 120);
        assert_eq!(&stretched[..2], &[89.125, 89.375]);
        assert_eq!(stretched[119], 118.875);
        assert!(stretched.windows(2).all(|w| w[0] <= w[1]));
        // An hour with two minutes recorded fills the right 1/30.
        let hour = history.graph(300, GraphSpan::Secs(3600), second);
        assert_eq!(hour.len(), 10);
        assert_eq!(hour[0], 5.5);
        assert!(
            History::default()
                .graph(10, GraphSpan::Secs(60), second)
                .is_empty()
        );
    }

    #[test]
    fn graph_columns_stay_put_as_samples_come_in() {
        // Spans whose samples per column are not whole numbers, averaged and
        // stretched: between two updates the finished columns keep their
        // values and only move left (by one when averaged, by a few when
        // stretched). Only the newest column may change.
        let second = Duration::from_secs(1);
        for (columns, span) in [(7, 60), (211, 900), (130, 60), (97, 60)] {
            let mut history = History::default();
            let mut previous: Option<Vec<f64>> = None;
            for i in 0..3000u64 {
                history.push((i * i % 97) as f64);
                let graph = history.graph(columns, GraphSpan::Secs(span), second);
                if let Some(previous) = previous.filter(|p| p.len() == columns) {
                    assert_eq!(graph.len(), columns);
                    let moved = (0..columns / 2)
                        .any(|shift| graph[..columns - 1 - shift] == previous[shift..columns - 1]);
                    assert!(
                        moved,
                        "{columns} columns over {span}s changed at sample {i}"
                    );
                }
                previous = Some(graph);
            }
        }
    }

    #[test]
    fn long_spans_draw_from_the_averages() {
        let second = Duration::from_secs(1);
        let mut history = History::default();
        // Two hours: the first at 0, the second at 100.
        for i in 0..7200 {
            history.push(if i < 3600 { 0.0 } else { 100.0 });
        }
        // 6 hours with 2 recorded: the right third, half low and half high.
        let six = history.graph(90, GraphSpan::Secs(6 * 3600), second);
        assert_eq!(six.len(), 30);
        assert_eq!((six[0], six[29]), (0.0, 100.0));
        // An hour still comes from the samples themselves.
        let hour = history.graph(60, GraphSpan::Secs(3600), second);
        assert!(hour.iter().all(|v| *v == 100.0));
        // The averages stay bounded.
        for i in 0..(COARSE_LEN * COARSE_FACTOR + 500) {
            history.push(i as f64);
        }
        assert_eq!(history.coarse.len(), COARSE_LEN);
    }

    #[test]
    fn graph_span_choices_cycle() {
        let labels: Vec<String> = std::iter::successors(Some(GraphSpan::Fit), |s| Some(s.next()))
            .take(6)
            .map(GraphSpan::label)
            .collect();
        assert_eq!(labels, ["fit", "1m", "5m", "15m", "1h", "6h"]);
        assert_eq!(GraphSpan::Secs(86_400).label(), "24h");
        assert_eq!(GraphSpan::Secs(86_400).next(), GraphSpan::Fit);
        assert_eq!(
            GraphSpan::from_secs(GraphSpan::Secs(300).as_secs()),
            GraphSpan::Secs(300)
        );
        assert_eq!(GraphSpan::from_secs(0), GraphSpan::Fit);
        // A stored span that is not a choice starts over.
        assert_eq!(GraphSpan::Secs(7).next(), GraphSpan::Fit);
    }

    #[test]
    fn rows_filter_sort_and_join_gpu_usage() {
        let snapshot = Snapshot {
            processes: vec![
                process(10, "bash", 5.0, false),
                process(2, "kworker/0:1", 50.0, true),
                process(30, "python", 1.0, false),
            ],
            gpus: vec![GpuStats {
                processes: vec![GpuProcess {
                    pid: 30,
                    memory_bytes: Some(1 << 30),
                    sm_percent: Some(70.0),
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let pids = |q: &ProcessQuery| {
            process_rows(&snapshot, q)
                .iter()
                .map(|r| r.info.pid)
                .collect::<Vec<_>>()
        };
        assert_eq!(pids(&query(SortKey::Cpu)), vec![10, 30]);
        assert_eq!(pids(&query(SortKey::Vram)), vec![30, 10]);
        assert_eq!(
            pids(&ProcessQuery {
                show_kernel_threads: true,
                ..query(SortKey::Cpu)
            }),
            vec![2, 10, 30]
        );
        assert_eq!(
            pids(&ProcessQuery {
                filter: "PYT",
                ..query(SortKey::Pid)
            }),
            vec![30]
        );
        let rows = process_rows(&snapshot, &query(SortKey::Pid));
        assert_eq!(rows[1].usage.vram_bytes, Some(1 << 30));
        assert_eq!(rows[1].usage.gpu_percent, Some(70.0));
    }

    #[test]
    fn since_notes_say_how_long_and_since_when() {
        let now = SystemTime::now();
        let ago = |secs: u64| now - Duration::from_secs(secs);
        assert!(since_note(ago(42), now).starts_with("42s (since "));
        assert!(since_note(ago(5 * 60), now).starts_with("5m (since "));
        assert!(since_note(ago(3 * 3600 + 7 * 60), now).starts_with("3h07m (since "));
        assert!(since_note(ago(2 * 86_400 + 3 * 3600), now).starts_with("2d03h (since "));
        // A clock that moved backwards does not underflow.
        assert!(since_note(now + Duration::from_secs(5), now).starts_with("0s"));
    }

    #[test]
    fn tree_puts_children_under_parents() {
        let child = |pid: u32, parent: u32, name: &str, cpu: f32| ProcessInfo {
            parent_pid: Some(parent),
            ..process(pid, name, cpu, false)
        };
        let snapshot = Snapshot {
            processes: vec![
                process(1, "init", 0.0, false),
                child(10, 1, "sshd", 1.0),
                child(11, 10, "bash", 2.0),
                child(12, 11, "python", 50.0),
                child(20, 1, "cron", 3.0),
                // Parent not listed (e.g. not readable): a root of its own.
                child(30, 999, "orphan", 4.0),
                // A parent loop must not hang or drop the processes.
                child(40, 41, "loop-a", 0.0),
                child(41, 40, "loop-b", 0.0),
            ],
            ..Default::default()
        };
        let tree = |filter| {
            process_rows(
                &snapshot,
                &ProcessQuery {
                    filter,
                    tree: true,
                    ..query(SortKey::Cpu)
                },
            )
            .iter()
            .map(|r| format!("{}{}", r.tree_prefix, r.info.name))
            .collect::<Vec<_>>()
        };
        // Roots and siblings by CPU, largest first (ties: higher pid first).
        assert_eq!(
            tree(""),
            vec![
                "orphan",
                "init",
                "├ cron",
                "└ sshd",
                "  └ bash",
                "    └ python",
                "loop-b",
                "└ loop-a",
            ]
        );
        // A filter keeps the ancestors of what it matches.
        assert_eq!(
            tree("pyth"),
            vec!["init", "└ sshd", "  └ bash", "    └ python"]
        );
    }

    /// init ─┬─ shell ─┬─ make ─┬─ cc (90%)
    ///       │         │        └─ cc (80%, on a GPU)
    ///       │         └─ vi
    ///       └─ cron (100%)
    fn family() -> Snapshot {
        let process = |pid, parent, name: &str, cpu, mib: u64| ProcessInfo {
            parent_pid: parent,
            memory_bytes: mib << 20,
            threads: Some(2),
            read_bytes_per_sec: 1000.0,
            run_time_secs: 100,
            ..process(pid, name, cpu, false)
        };
        Snapshot {
            timestamp_ms: 1_000_000,
            processes: vec![
                process(1, None, "init", 0.0, 10),
                process(10, Some(1), "shell", 1.0, 20),
                process(11, Some(10), "make", 2.0, 30),
                process(12, Some(11), "cc", 90.0, 400),
                process(13, Some(11), "cc", 80.0, 500),
                process(14, Some(10), "vi", 0.0, 40),
                process(20, Some(1), "cron", 100.0, 5),
            ],
            gpus: vec![GpuStats {
                processes: vec![GpuProcess {
                    pid: 13,
                    memory_bytes: Some(1 << 30),
                    sm_percent: Some(70.0),
                }],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn folded(folds: &Folds, sort_key: SortKey) -> ProcessQuery<'_> {
        ProcessQuery {
            tree: true,
            folds: Some(folds),
            ..query(sort_key)
        }
    }

    /// The rows of the tree: lines, name, and how many are folded under it.
    fn tree_lines(snapshot: &Snapshot, query: &ProcessQuery) -> Vec<String> {
        process_rows(snapshot, query)
            .iter()
            .map(|r| match r.hidden() {
                0 => format!("{}{}", r.tree_prefix, r.info.name),
                n => format!("{}{} +{n}", r.tree_prefix, r.info.name),
            })
            .collect()
    }

    #[test]
    fn a_folded_process_adds_up_what_is_under_it() {
        let snapshot = family();
        let mut folds = Folds::default();
        folds.toggle(11, &snapshot);
        assert_eq!(
            tree_lines(&snapshot, &folded(&folds, SortKey::Cpu)),
            ["init", "├ cron", "└ shell", "  ├ make +2", "  └ vi"]
        );
        let rows = process_rows(&snapshot, &folded(&folds, SortKey::Cpu));
        let make = &rows[3];
        assert_eq!(make.info.pid, 11, "still the process itself");
        assert_eq!(make.usage.cpu_percent, 172.0);
        assert_eq!(make.usage.memory_bytes, 930 << 20);
        assert_eq!(make.usage.threads, Some(6));
        assert_eq!(make.usage.disk_rate(), 3000.0);
        assert_eq!(make.usage.gpu_percent, Some(70.0));
        assert_eq!(make.usage.vram_bytes, Some(1 << 30));
        assert!(!make.has_children && rows[2].has_children);
        assert_eq!(rows[2].usage.cpu_percent, 1.0, "open ones show their own");

        // Folded further up, everything adds up there, and the row sorts by
        // the sum it shows (the shell itself uses less than cron).
        folds.toggle(10, &snapshot);
        assert_eq!(
            tree_lines(&snapshot, &folded(&folds, SortKey::Cpu)),
            ["init", "├ shell +4", "└ cron"]
        );
        // Opening it again finds what was folded below as it was.
        folds.toggle(10, &snapshot);
        assert_eq!(
            tree_lines(&snapshot, &folded(&folds, SortKey::Cpu)).len(),
            5
        );
        // Folding a process with nothing under it changes nothing.
        folds.toggle(20, &snapshot);
        assert_eq!(
            tree_lines(&snapshot, &folded(&folds, SortKey::Cpu)).len(),
            5
        );
        // The list has no folds.
        let list = ProcessQuery {
            tree: false,
            ..folded(&folds, SortKey::Cpu)
        };
        assert_eq!(process_rows(&snapshot, &list).len(), 7);
    }

    #[test]
    fn a_filter_shows_the_tree_unfolded() {
        let snapshot = family();
        let mut folds = Folds::default();
        folds.toggle(10, &snapshot);
        let filtered = ProcessQuery {
            tree: true,
            folds: Some(&folds),
            filter: "make",
            ..query(SortKey::Cpu)
        };
        assert_eq!(
            tree_lines(&snapshot, &filtered),
            ["init", "└ shell", "  └ make"]
        );
    }

    #[test]
    fn folding_all_leaves_the_children_of_init() {
        let mut snapshot = family();
        // Not under init, and a parent loop.
        snapshot.processes.extend([
            process(30, "orphan", 0.0, false),
            ProcessInfo {
                parent_pid: Some(30),
                ..process(31, "child", 0.0, false)
            },
            ProcessInfo {
                parent_pid: Some(41),
                ..process(40, "loop-a", 0.0, false)
            },
            ProcessInfo {
                parent_pid: Some(40),
                ..process(41, "loop-b", 0.0, false)
            },
        ]);
        let mut folds = Folds::default();
        folds.fold_all();
        assert_eq!(
            tree_lines(&snapshot, &folded(&folds, SortKey::Pid)),
            ["init", "├ shell +4", "└ cron", "orphan +1", "loop-a +1"]
        );
        // One can be opened, and the first one folded as well.
        folds.toggle(10, &snapshot);
        assert_eq!(
            tree_lines(&snapshot, &folded(&folds, SortKey::Pid))[1..4],
            ["├ shell", "│ ├ make +2", "│ └ vi"]
        );
        folds.toggle(1, &snapshot);
        assert_eq!(
            tree_lines(&snapshot, &folded(&folds, SortKey::Pid))[0],
            "init +6"
        );
        folds.unfold_all();
        assert_eq!(
            process_rows(&snapshot, &folded(&folds, SortKey::Pid)).len(),
            11
        );
    }

    #[test]
    fn a_reused_pid_is_not_folded() {
        let mut snapshot = family();
        let mut folds = Folds::default();
        folds.toggle(11, &snapshot);
        let later = |snapshot: &mut Snapshot, secs: u64| {
            snapshot.timestamp_ms += secs * 1000;
            for process in &mut snapshot.processes {
                process.run_time_secs += secs;
            }
        };
        later(&mut snapshot, 60);
        folds.follow(&snapshot);
        assert!(folds.is_folded(11));
        // Left out of a snapshot (a host in the overview sends only its
        // busiest processes), then back.
        let mut some = snapshot.clone();
        some.processes.retain(|p| p.pid != 11);
        later(&mut some, 60);
        folds.follow(&some);
        later(&mut snapshot, 120);
        folds.follow(&snapshot);
        assert!(folds.is_folded(11), "the same process");
        // The host's clock was set back, then forward: still the same.
        for clock in [500_000, 2_000_000] {
            snapshot.timestamp_ms = clock;
            snapshot.processes[2].run_time_secs = 1600;
            folds.follow(&snapshot);
            assert!(folds.is_folded(11), "clock at {clock}");
        }
        // Another process with that pid, started 10 s ago.
        later(&mut snapshot, 60);
        snapshot.processes[2].run_time_secs = 10;
        folds.follow(&snapshot);
        assert!(!folds.is_folded(11));
    }

    #[test]
    fn a_folded_process_stands_for_those_under_it() {
        let snapshot = family();
        let mut folds = Folds::default();
        folds.toggle(11, &snapshot);
        let tree = ProcessQuery {
            tree: true,
            folds: Some(&folds),
            ..query(SortKey::Pid)
        };
        let rows = process_rows(&snapshot, &tree);
        let stands = |pid| row_of(&snapshot, &rows, pid).map(|i| rows[i].info.pid);
        assert_eq!(stands(14), Some(14));
        assert_eq!(stands(13), Some(11));
        assert_eq!(stands(999), None, "gone");
        // Missing without being folded (here: another name asked for).
        let named = process_rows(
            &snapshot,
            &ProcessQuery {
                name: Some("shell"),
                ..tree
            },
        );
        assert_eq!(row_of(&snapshot, &named, 13), None);
    }

    #[test]
    fn processes_add_up_by_name() {
        let mut snapshot = family();
        snapshot
            .processes
            .push(process(2, "kworker/0:1", 50.0, true));
        let names = |q: &ProcessQuery| {
            process_groups(&snapshot, q)
                .iter()
                .map(|g| format!("{} {}", g.name, g.usage.processes))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(&query(SortKey::Cpu)),
            ["cc 2", "cron 1", "make 1", "shell 1", "init 1", "vi 1"]
        );
        let cc = process_groups(&snapshot, &query(SortKey::Cpu))[0].usage;
        assert_eq!(cc.cpu_percent, 170.0);
        assert_eq!(cc.memory_bytes, 900 << 20);
        assert_eq!(cc.gpu_percent, Some(70.0));
        assert_eq!(cc.vram_bytes, Some(1 << 30));
        assert_eq!(names(&query(SortKey::Name))[0], "cc 2");
        assert_eq!(names(&query(SortKey::Name))[5], "vi 1");
        // Programs have no pid, user or container: sorted by CPU instead.
        assert_eq!(names(&query(SortKey::Pid)), names(&query(SortKey::Cpu)));
        // Only what the filter and the kernel thread switch let through.
        assert_eq!(
            names(&ProcessQuery {
                filter: "13",
                ..query(SortKey::Cpu)
            }),
            ["cc 1"]
        );
        assert_eq!(
            names(&ProcessQuery {
                show_kernel_threads: true,
                ..query(SortKey::Cpu)
            })
            .len(),
            7
        );
        // The processes of one name: exactly that one.
        let c = ProcessQuery {
            name: Some("c"),
            ..query(SortKey::Cpu)
        };
        assert!(process_rows(&snapshot, &c).is_empty());
        let cc = ProcessQuery {
            name: Some("cc"),
            ..query(SortKey::Cpu)
        };
        assert_eq!(process_rows(&snapshot, &cc).len(), 2);
    }

    #[test]
    fn absurd_sums_do_not_overflow() {
        let huge = |pid| ProcessInfo {
            memory_bytes: u64::MAX,
            threads: Some(u32::MAX),
            ..process(pid, "huge", 1.0, false)
        };
        let snapshot = Snapshot {
            processes: vec![huge(1), huge(2)],
            ..Default::default()
        };
        let groups = process_groups(&snapshot, &query(SortKey::Memory));
        assert_eq!(groups[0].usage.memory_bytes, u64::MAX);
        assert_eq!(groups[0].usage.threads, Some(u32::MAX));
    }

    #[test]
    fn disk_column_sums_reads_and_writes() {
        let reader = ProcessInfo {
            read_bytes_per_sec: 3.0 * 1024.0 * 1024.0,
            ..process(10, "reader", 0.0, false)
        };
        let writer = ProcessInfo {
            read_bytes_per_sec: 1024.0 * 1024.0,
            write_bytes_per_sec: 4.0 * 1024.0 * 1024.0,
            ..process(20, "writer", 0.0, false)
        };
        let idle = process(30, "idle", 0.0, false);
        assert_eq!(disk_rate_text(&writer), "5.0M/s");
        assert_eq!(disk_rate_text(&idle), "");
        let snapshot = Snapshot {
            processes: vec![idle, reader, writer],
            ..Default::default()
        };
        let pids: Vec<u32> = process_rows(&snapshot, &query(SortKey::Disk))
            .iter()
            .map(|r| r.info.pid)
            .collect();
        assert_eq!(pids, vec![20, 10, 30]);
    }

    #[test]
    fn metric_history_records_and_switches_interfaces() {
        let snapshot = Snapshot {
            networks: vec![
                NetworkStats {
                    name: "enp9s0".to_owned(),
                    rx_total_bytes: 10,
                    rx_bytes_per_sec: 100.0,
                    ..Default::default()
                },
                NetworkStats {
                    name: "wlp7s0".to_owned(),
                    tx_bytes_per_sec: 5.0,
                    ..Default::default()
                },
            ],
            gpus: vec![GpuStats {
                utilization_percent: Some(40.0),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut history = MetricHistory::default();
        history.record(&snapshot);
        assert_eq!(history.net_interface.as_deref(), Some("enp9s0"));
        assert_eq!(history.net_rx.last(1), vec![100.0]);
        assert_eq!(history.gpus[0].last(1), vec![40.0]);
        assert_eq!(history.next_interface(&snapshot).as_deref(), Some("wlp7s0"));
        // Switching clears the samples of the previous interface.
        assert!(history.net_rx.last(10).is_empty());
        history.record(&snapshot);
        assert_eq!(history.net_tx.last(1), vec![5.0]);
    }

    #[test]
    fn alerts_flag_storage_problems_first() {
        use crate::snapshot::{
            BtrfsDeviceStats, BtrfsFilesystem, FilesystemUsage, MdArray, RaidStats, SmartDevice,
            ZfsPool,
        };
        let snapshot = Snapshot {
            filesystems: vec![FilesystemUsage {
                mount_points: vec!["/data".to_owned()],
                total_bytes: 100,
                available_bytes: 8,
                ..Default::default()
            }],
            raid: RaidStats {
                btrfs: vec![BtrfsFilesystem {
                    mount_points: vec!["/".to_owned()],
                    device_stats: vec![BtrfsDeviceStats {
                        devid: 1,
                        corruption_errs: 2,
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                md: vec![MdArray {
                    name: "md0".to_owned(),
                    active: true,
                    level: "raid1".to_owned(),
                    expected_devices: Some(2),
                    working_devices: Some(1),
                    ..Default::default()
                }],
                zfs: vec![
                    ZfsPool {
                        name: "tank".to_owned(),
                        state: "DEGRADED".to_owned(),
                        ..Default::default()
                    },
                    ZfsPool {
                        name: "cold".to_owned(),
                        state: "OFFLINE".to_owned(),
                        ..Default::default()
                    },
                    ZfsPool {
                        name: "fast".to_owned(),
                        state: "ONLINE".to_owned(),
                        ..Default::default()
                    },
                ],
            },
            smart: vec![SmartDevice {
                device: "sda".to_owned(),
                passed: Some(true),
                ..Default::default()
            }],
            ..Default::default()
        };
        let alerts = alerts(&snapshot);
        let texts: Vec<&str> = alerts.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "btrfs /: 2 I/O errors (devid 1)",
                "md0 (raid1) degraded",
                "zfs tank DEGRADED",
                "zfs cold OFFLINE",
                "/data 92% full"
            ]
        );
        assert_eq!(alerts[0].severity, Severity::Critical);
        assert_eq!(alerts[2].severity, Severity::Critical);
        assert_eq!(alerts[3].severity, Severity::Warning);
        assert!(super::alerts(&Snapshot::default()).is_empty());
    }

    #[test]
    fn event_times_are_as_short_as_is_clear() {
        let now = SystemTime::now();
        let ms = |t: SystemTime| {
            t.duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64
        };
        // "14:03:12" today; a weekday this week; a date before.
        assert_eq!(event_time(ms(now), now).len(), 8);
        let week_ago = now - Duration::from_secs(10 * 86_400);
        assert!(event_time(ms(week_ago), now).contains(' '));
        assert_ne!(event_time(ms(week_ago), now).len(), 8);
        // A damaged log must not stop the program.
        for at_ms in [u64::MAX, i64::MAX as u64, 0] {
            assert!(!event_time(at_ms, now).is_empty());
        }
    }

    #[test]
    fn snoozing_a_raised_alert_logs_no_clearing() {
        let disk = Alert {
            severity: Severity::Warning,
            text: "sdc: SMART warning".to_owned(),
        };
        let mut log = AlertLog::default();
        assert_eq!(log.update("nas", std::slice::from_ref(&disk), 1).len(), 1);
        // Snoozed: it leaves quietly.
        assert!(
            log.update_snoozed("nas", &[], std::slice::from_ref(&disk), 2)
                .is_empty()
        );
        assert!(
            log.update_snoozed("nas", &[], std::slice::from_ref(&disk), 3)
                .is_empty()
        );
        // The snooze ended with the alert still there: raised again.
        let events = log.update_snoozed("nas", std::slice::from_ref(&disk), &[], 4);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].change, AlertChange::Raised);
        // A real clearing is still logged.
        assert_eq!(
            log.update_snoozed("nas", &[], &[], 5)[0].change,
            AlertChange::Cleared
        );
    }

    #[test]
    fn trimming_the_history_keeps_what_is_still_raised() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("alerts-watch.jsonl");
        let alert = |text: &str| Alert {
            severity: Severity::Critical,
            text: text.to_owned(),
        };
        let mut log = AlertLog::persistent(path.clone());
        log.update("nas", &[alert("md0 degraded"), alert("sdc failed")], 1);
        log.update("nas", &[alert("md0 degraded")], 2);
        for i in 0..1_100 {
            let flapping = [alert("unreachable")];
            log.update("pi", if i % 2 == 0 { &flapping } else { &[] }, 3 + i);
        }
        // The first restart trims the file, the second one reads it.
        for _ in 0..2 {
            let mut log = AlertLog::persistent(path.clone());
            assert_eq!(log.events().count(), ALERT_LOG_LEN);
            let events = log.update("nas", &[alert("md0 degraded")], 5_000);
            assert!(events.is_empty(), "sent again: {events:?}");
        }
        let lines = fs::read_to_string(&path).unwrap().lines().count();
        assert_eq!(lines, ALERT_LOG_LEN + 1, "only md0's beginning is kept");
    }

    #[test]
    fn alert_history_survives_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state/alerts-tui.jsonl");
        let degraded = Alert {
            severity: Severity::Critical,
            text: "md0 (raid1) degraded".to_owned(),
        };
        let full = Alert {
            severity: Severity::Warning,
            text: "/srv 92% full".to_owned(),
        };
        let mut log = AlertLog::persistent(path.clone());
        log.update("nas", &[degraded.clone(), full.clone()], 1_000);
        log.update("nas", std::slice::from_ref(&degraded), 2_000);
        assert_eq!(log.events().count(), 3);

        // The next run sees the same events, and the alert still present
        // is not logged again.
        let mut log = AlertLog::persistent(path.clone());
        assert_eq!(log.events().count(), 3);
        assert_eq!(log.unread(), (0, None));
        assert!(
            log.update("nas", std::slice::from_ref(&degraded), 3_000)
                .is_empty()
        );
        assert_eq!(log.events().count(), 3);
        let changes = log.update("nas", &[], 4_000);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].alert, degraded);
        let last = log.events().last().unwrap();
        assert_eq!((last.change, last.at_ms), (AlertChange::Cleared, 4_000));
        assert_eq!(AlertLog::persistent(path.clone()).events().count(), 4);

        // A one-off notice is unread, kept, and not taken for a lasting
        // alert by the next run (which would log it cleared).
        let exited = Alert {
            severity: Severity::Warning,
            text: "train.py (pid 7) exited after 3h".to_owned(),
        };
        let mut log = AlertLog::persistent(path.clone());
        log.record("nas", exited.clone(), 5_000);
        assert_eq!(log.unread(), (1, Some(Severity::Warning)));
        let mut log = AlertLog::persistent(path);
        assert!(log.update("nas", &[], 6_000).is_empty());
        let last = log.events().last().unwrap();
        assert_eq!((last.change, &last.alert), (AlertChange::Notice, &exited));
    }

    #[test]
    fn zfs_devices_data_errors_and_scans() {
        use crate::snapshot::{RaidStats, ZfsDevice, ZfsPool};
        let device = |name: &str, depth, state: &str, checksum| ZfsDevice {
            name: name.to_owned(),
            depth,
            state: state.to_owned(),
            checksum_errors: checksum,
            ..Default::default()
        };
        let snapshot = Snapshot {
            raid: RaidStats {
                zfs: vec![ZfsPool {
                    name: "tank".to_owned(),
                    state: "DEGRADED".to_owned(),
                    devices: vec![
                        device("raidz1-0", 0, "DEGRADED", 0),
                        device("sda", 1, "ONLINE", 491),
                        device("sdb", 1, "OFFLINE", 0),
                        device("sdc", 1, "ONLINE", 0),
                    ],
                    scan: Some(
                        "resilver in progress since Sat Oct 31 19:33:41 2026 · 42.12% done"
                            .to_owned(),
                    ),
                    data_errors: Some(3),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let texts: Vec<String> = alerts(&snapshot).into_iter().map(|a| a.text).collect();
        for expected in [
            "zfs tank DEGRADED",
            "zfs tank: 3 data errors",
            "zfs tank: sda has 491 errors",
            "zfs tank: sdb OFFLINE",
            "zfs tank resilver 42.1%",
        ] {
            assert!(
                texts.iter().any(|t| t == expected),
                "{expected} in {texts:?}"
            );
        }

        let summary = |s| zfs_scan_summary(s);
        assert_eq!(
            summary("scrub repaired 0B in 00:00:00 with 0 errors on Sat Oct 31 19:33:21 2026"),
            ("scrub Oct 31, ok".to_owned(), None)
        );
        assert_eq!(
            summary("scrub repaired 27.7M in 00:00:00 with 0 errors on Sat Oct 31 19:33:41 2026"),
            (
                "scrub Oct 31, repaired 27.7M".to_owned(),
                Some(Severity::Warning)
            )
        );
        assert_eq!(
            summary("scrub repaired 22K in 00:00:00 with 442 errors on Sat Oct 31 19:33:54 2026").1,
            Some(Severity::Critical)
        );
        assert_eq!(
            summary("resilvered 36K in 00:00:00 with 0 errors on Sat Oct 31 19:33:54 2026").0,
            "resilver Oct 31, ok"
        );
        assert_eq!(
            summary("scrub paused since Sat Oct 31 19:34:09 2026 · 0B repaired, 75.76% done").0,
            "scrub paused 75.8%"
        );
        assert_eq!(summary("none requested").0, "no scrub yet");
    }

    #[test]
    fn cards_skip_gpus_without_readings() {
        let snapshot = Snapshot {
            gpus: vec![
                GpuStats {
                    index: 0,
                    name: "Intel UHD Graphics".to_owned(),
                    temperature_c: Some(50.0),
                    ..Default::default()
                },
                GpuStats {
                    index: 1,
                    utilization_percent: Some(3.0),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let shown: Vec<u32> = card_gpus(&snapshot, IntegratedGpu::Compact)
            .map(|g| g.index)
            .collect();
        assert_eq!(shown, [1]);
    }

    #[test]
    fn cpu_clock_shows_the_average_and_the_fastest_core() {
        let cpu = CpuStats {
            per_core_mhz: vec![600, 600, 5_700, 0],
            ..Default::default()
        };
        // Cores reading 0 (unknown) are left out of the average.
        assert_eq!(cpu_clock_text(&cpu).as_deref(), Some("2.3/5.7GHz"));
        assert_eq!(cpu_clock_text(&CpuStats::default()), None);
    }

    #[test]
    fn address_line_lists_the_interface_then_the_public_address() {
        let net = NetworkStats {
            addresses: vec!["192.0.2.10/24".to_owned(), "2001:db8::10/64".to_owned()],
            ..Default::default()
        };
        assert_eq!(
            address_text(Some(&net), Some("203.0.113.7")).as_deref(),
            Some("192.0.2.10/24 · public 203.0.113.7 · 2001:db8::10/64")
        );
        let many = NetworkStats {
            addresses: vec![
                "192.0.2.10/24".to_owned(),
                "2001:db8::10/64".to_owned(),
                "2001:db8::a/64".to_owned(),
                "2001:db8::b/64".to_owned(),
            ],
            ..Default::default()
        };
        assert_eq!(
            address_text(Some(&many), None).as_deref(),
            Some("192.0.2.10/24 · 2001:db8::10/64 +2")
        );
        assert_eq!(
            address_text(Some(&net), None).as_deref(),
            Some("192.0.2.10/24 · 2001:db8::10/64")
        );
        assert_eq!(address_text(None, None), None);
        assert_eq!(
            address_text(Some(&NetworkStats::default()), None),
            None,
            "an interface without addresses"
        );
    }

    #[test]
    fn integrated_gpus_step_aside_for_a_discrete_one() {
        let gpu = |index, integrated| GpuStats {
            index,
            integrated,
            utilization_percent: Some(1.0),
            memory_used_bytes: Some(1 << 30),
            ..Default::default()
        };
        let desktop = Snapshot {
            gpus: vec![gpu(0, false), gpu(1, false), gpu(2, true)],
            ..Default::default()
        };
        let rows = |snapshot, mode| -> Vec<(usize, GpuRow)> {
            panel_gpus(snapshot, mode)
                .into_iter()
                .map(|(i, _, row)| (i, row))
                .collect()
        };
        assert_eq!(
            rows(&desktop, IntegratedGpu::Compact),
            [(0, GpuRow::Full), (1, GpuRow::Full), (2, GpuRow::Compact)]
        );
        assert_eq!(
            rows(&desktop, IntegratedGpu::Hide),
            [(0, GpuRow::Full), (1, GpuRow::Full)]
        );
        assert_eq!(rows(&desktop, IntegratedGpu::Full).len(), 3);
        let cards =
            |snapshot, mode| -> Vec<u32> { card_gpus(snapshot, mode).map(|g| g.index).collect() };
        assert_eq!(cards(&desktop, IntegratedGpu::Compact), [0, 1]);
        assert_eq!(cards(&desktop, IntegratedGpu::Full), [0, 1, 2]);

        // A laptop with only its APU shows it in full, whatever the mode.
        let laptop = Snapshot {
            gpus: vec![gpu(0, true)],
            ..Default::default()
        };
        assert_eq!(rows(&laptop, IntegratedGpu::Hide), [(0, GpuRow::Full)]);
        assert_eq!(cards(&laptop, IntegratedGpu::Compact), [0]);
    }

    #[test]
    fn containers_add_up_their_processes() {
        use crate::snapshot::GpuProcess;
        let process = |pid, container: Option<&str>, cpu, mem| ProcessInfo {
            pid,
            container: container.map(str::to_owned),
            cpu_percent: cpu,
            memory_bytes: mem,
            ..Default::default()
        };
        let snapshot = Snapshot {
            processes: vec![
                process(1, None, 50.0, 100),
                process(2, Some("db"), 3.0, 500),
                process(3, Some("web"), 10.0, 200),
                process(4, Some("web"), 5.0, 300),
            ],
            gpus: vec![GpuStats {
                processes: vec![GpuProcess {
                    pid: 3,
                    sm_percent: Some(40.0),
                    memory_bytes: Some(1 << 30),
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let usage = container_usage(&snapshot);
        assert_eq!(usage.len(), 2, "processes outside containers are left out");
        assert_eq!(usage[0].name, "web");
        assert_eq!(usage[0].processes, 2);
        assert_eq!(usage[0].cpu_percent, 15.0);
        assert_eq!(usage[0].memory_bytes, 500);
        assert_eq!(usage[0].gpu_percent, Some(40.0));
        assert_eq!(usage[0].vram_bytes, Some(1 << 30));
        assert_eq!(usage[1].gpu_percent, None);
        assert!(container_usage(&Snapshot::default()).is_empty());
    }

    #[test]
    fn processes_match_by_name_or_file() {
        let process = ProcessInfo {
            name: "python3".to_owned(),
            command: "/usr/bin/python3 /home/me/jobs/train.py --epochs 3".to_owned(),
            ..Default::default()
        };
        assert!(process_matches(&process, "python3"));
        assert!(process_matches(&process, "train.py"));
        assert!(process_matches(&process, " train.py "));
        assert!(process_matches(&process, "/home/me/jobs/train.py"));
        assert!(!process_matches(&process, "train"));
        assert!(!process_matches(&process, "epochs"));
        assert!(!process_matches(&process, ""));
    }

    #[test]
    fn exit_watch_reports_exits_it_can_tell() {
        let process = |pid: u32, name: &str| ProcessInfo {
            pid,
            name: name.to_owned(),
            run_time_secs: 3_600,
            ..Default::default()
        };
        let mut watch = ExitWatch::default();
        assert!(watch.toggle(&process(7, "train.py"), 10_000_000));
        assert!(watch.toggle(&process(8, "make"), 10_000_000));
        assert!(!watch.toggle(&process(8, "make"), 10_000_000));
        assert_eq!(watch.pids(), [7]);

        // An agent that does not watch (before 0.19): gone from a limited
        // list says nothing.
        let mut snapshot = Snapshot::default();
        assert_eq!(watch.state(&snapshot, 7), WatchState::Unknown);
        assert!(watch.check(&snapshot, 10_000_000).is_empty());
        // Listed but not reported: its exit would go unnoticed.
        snapshot.processes = vec![process(7, "train.py")];
        assert_eq!(watch.state(&snapshot, 7), WatchState::Unknown);

        snapshot.watched_pids = vec![7];
        snapshot.processes = vec![process(7, "train.py")];
        assert_eq!(watch.state(&snapshot, 7), WatchState::Running);
        assert!(watch.check(&snapshot, 10_000_000).is_empty());

        // Gone while watched: exited, after its run time plus the wait.
        snapshot.processes.clear();
        assert_eq!(watch.state(&snapshot, 7), WatchState::Exited);
        let alerts = watch.check(&snapshot, 10_000_000 + 1_800_000);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].text, "train.py (pid 7) exited after 1h30m");
        assert_eq!(watch.pids(), Vec::<u32>::new(), "reported once");

        // The pid taken by another program also means it exited.
        watch.toggle(&process(9, "rsync"), 0);
        snapshot.processes = vec![process(9, "bash")];
        assert_eq!(watch.check(&snapshot, 0).len(), 1);

        // Watched under another name (the script, not the interpreter).
        let python = process(12, "python3");
        assert!(watch.watch_as(&python, Some("train.py"), 0));
        assert!(!watch.watch_as(&python, Some("train.py"), 0), "once");
        snapshot.processes.clear();
        snapshot.watched_pids = vec![12];
        assert_eq!(
            watch.check(&snapshot, 60_000)[0].text,
            "train.py (pid 12) exited after 01:00"
        );
    }

    #[test]
    fn ups_power_failures_are_critical() {
        let ups = |status: &str, charge: Option<f32>| UpsStats {
            name: "ups".to_owned(),
            status: status.split_whitespace().map(str::to_owned).collect(),
            charge_percent: charge,
            ..Default::default()
        };
        let texts = |ups: UpsStats| -> Vec<(Severity, String)> {
            let snapshot = Snapshot {
                ups: vec![ups],
                ..Default::default()
            };
            alerts(&snapshot)
                .into_iter()
                .map(|a| (a.severity, a.text))
                .collect()
        };
        assert!(texts(ups("OL CHRG", Some(100.0))).is_empty());
        assert_eq!(
            texts(ups("OB DISCHRG", Some(72.0))),
            [(Severity::Critical, "UPS: on battery (72%)".to_owned())]
        );
        assert_eq!(
            texts(ups("OB LB", Some(8.0))),
            [
                (Severity::Critical, "UPS: on battery (8%)".to_owned()),
                (Severity::Critical, "UPS: battery low".to_owned())
            ]
        );
        // Low while charging after a power failure: not urgent.
        assert_eq!(
            texts(ups("OL CHRG LB", Some(9.0))),
            [(Severity::Warning, "UPS: battery low".to_owned())]
        );
        assert_eq!(
            texts(ups("OL RB", None)),
            [(Severity::Warning, "UPS: replace the battery".to_owned())]
        );
        // The charge going down is the same alert.
        let a = alerts(&Snapshot {
            ups: vec![ups("OB", Some(72.0))],
            ..Default::default()
        });
        let b = alerts(&Snapshot {
            ups: vec![ups("OB", Some(9.0))],
            ..Default::default()
        });
        assert_eq!(alert_key(&a[0]), alert_key(&b[0]));
        // A second UPS goes by its name; lost readings are a warning.
        let rack = UpsStats {
            name: "rack".to_owned(),
            error: Some("data stale".to_owned()),
            ..Default::default()
        };
        assert_eq!(
            texts(rack.clone()),
            [(
                Severity::Warning,
                "UPS rack: no data (data stale)".to_owned()
            )]
        );
        assert_eq!(ups_severity(&rack), Some(Severity::Warning));
        assert_eq!(ups_severity(&ups("OL", Some(100.0))), None);
    }

    #[test]
    fn failed_units_warn_unless_ignored() {
        let snapshot = Snapshot {
            failed_units: vec!["nginx.service".to_owned(), "wait-online.service".to_owned()],
            ..Default::default()
        };
        let limits = AlertsConfig {
            ignored_units: vec!["wait-online.service".to_owned()],
            ..Default::default()
        };
        let alerts = alerts_with(&snapshot, &limits);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].text, "systemd: nginx.service failed");
        assert_eq!(alerts[0].severity, Severity::Warning);
    }

    #[test]
    fn version_notes_only_for_other_versions() {
        let mut snapshot = Snapshot::default();
        assert_eq!(version_note(&snapshot), None);
        snapshot.host.rigtop_version = env!("CARGO_PKG_VERSION").to_owned();
        assert_eq!(version_note(&snapshot), None);
        snapshot.host.rigtop_version = "0.1.0".to_owned();
        assert_eq!(version_note(&snapshot).as_deref(), Some("agent 0.1.0"));
        assert!(version_hint(&snapshot).contains("rigtop 0.1.0"));
    }

    #[test]
    fn alert_log_records_alerts_appearing_and_clearing() {
        let alert = |severity, text: &str| Alert {
            severity,
            text: text.to_owned(),
        };
        let full = alert(Severity::Warning, "/data 91% full");
        let errors = alert(Severity::Critical, "btrfs /: 2 I/O errors (nvme1n1)");
        let mut log = AlertLog::default();
        log.update("nas", std::slice::from_ref(&full), 1_000);
        // Numbers changing is the same alert.
        log.update(
            "nas",
            &[alert(Severity::Warning, "/data 92% full"), errors.clone()],
            2_000,
        );
        log.update("zefat", &[], 2_000);
        assert_eq!(log.unread(), (2, Some(Severity::Critical)));
        log.mark_read();
        log.update("nas", std::slice::from_ref(&errors), 3_000);
        assert_eq!(log.unread(), (0, None));
        let summary: Vec<(u64, AlertChange, &str)> = log
            .events()
            .map(|e| (e.at_ms, e.change, e.alert.text.as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                (1_000, AlertChange::Raised, "/data 91% full"),
                (
                    2_000,
                    AlertChange::Raised,
                    "btrfs /: 2 I/O errors (nvme1n1)"
                ),
                (3_000, AlertChange::Cleared, "/data 92% full"),
            ]
        );
        for i in 0..(ALERT_LOG_LEN as u64 + 10) {
            log.update(
                "flappy",
                &[alert(Severity::Warning, if i % 2 == 0 { "a" } else { "b" })],
                i,
            );
        }
        assert_eq!(log.events().count(), ALERT_LOG_LEN);
    }

    #[test]
    fn filesystems_filling_up_warn() {
        use crate::snapshot::FilesystemUsage;
        let filling = |full_in_secs| Snapshot {
            filesystems: vec![FilesystemUsage {
                mount_points: vec!["/srv".to_owned()],
                total_bytes: 100,
                available_bytes: 50,
                full_in_secs,
                ..Default::default()
            }],
            ..Default::default()
        };
        let texts = |snapshot: &Snapshot, limits: &AlertsConfig| -> Vec<String> {
            alerts_with(snapshot, limits)
                .into_iter()
                .map(|a| a.text)
                .collect()
        };
        let defaults = AlertsConfig::default();
        assert_eq!(
            texts(&filling(Some(5 * 3600)), &defaults),
            ["/srv full in ~5h00m"]
        );
        assert!(texts(&filling(Some(30 * 3600)), &defaults).is_empty());
        assert!(texts(&filling(None), &defaults).is_empty());
        let off = AlertsConfig {
            filesystem_full_warning_hours: 0.0,
            ..Default::default()
        };
        assert!(texts(&filling(Some(60)), &off).is_empty());
    }

    #[test]
    fn network_errors_are_alerts() {
        let snapshot = Snapshot {
            networks: vec![NetworkStats {
                name: "eno1".to_owned(),
                recent_errors: 12,
                ..Default::default()
            }],
            ..Default::default()
        };
        let alerts = alerts_with(&snapshot, &AlertsConfig::default());
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].text, "eno1: 12 errors in the last hour");
        assert_eq!(alerts[0].severity, Severity::Warning);
        let off = AlertsConfig {
            network_errors_warning: 0,
            ..Default::default()
        };
        assert!(alerts_with(&snapshot, &off).is_empty());
    }

    #[test]
    fn memory_ecc_errors_are_alerts() {
        let mut snapshot = Snapshot::default();
        let texts = |snapshot: &Snapshot, limits: &AlertsConfig| -> Vec<(String, Severity)> {
            alerts_with(snapshot, limits)
                .into_iter()
                .map(|a| (a.text, a.severity))
                .collect()
        };
        snapshot.memory.ecc = Some(EccErrors::default());
        assert!(texts(&snapshot, &AlertsConfig::default()).is_empty());
        assert_eq!(
            memory_ecc_note(EccErrors::default()),
            ("ECC ok".to_owned(), None)
        );
        snapshot.memory.ecc = Some(EccErrors {
            corrected: 3,
            uncorrected: 1,
        });
        assert_eq!(
            texts(&snapshot, &AlertsConfig::default()),
            [
                (
                    "memory: 1 uncorrected ECC errors".to_owned(),
                    Severity::Critical
                ),
                (
                    "memory: 3 corrected ECC errors".to_owned(),
                    Severity::Warning
                ),
            ]
        );
        // Corrected errors under the threshold, or with it off, are not.
        for limit in [0, 4] {
            let limits = AlertsConfig {
                memory_ecc_corrected_warning: limit,
                ..Default::default()
            };
            assert_eq!(texts(&snapshot, &limits).len(), 1);
        }
        assert_eq!(
            memory_ecc_note(snapshot.memory.ecc.unwrap()).1,
            Some(Severity::Critical)
        );
    }

    #[test]
    fn alert_thresholds_come_from_the_configuration() {
        use crate::snapshot::{FilesystemUsage, GpuStats, SensorChip, SmartDevice, Temperature};
        let temp = |label: &str, celsius| Temperature {
            label: label.to_owned(),
            celsius,
            ..Default::default()
        };
        let mut snapshot = Snapshot {
            filesystems: vec![FilesystemUsage {
                mount_points: vec!["/data".to_owned()],
                total_bytes: 100,
                available_bytes: 8,
                ..Default::default()
            }],
            gpus: vec![GpuStats {
                index: 0,
                temperature_c: Some(80.0),
                memory_temperature_c: Some(96.0),
                ..Default::default()
            }],
            smart: vec![SmartDevice {
                device: "nvme0".to_owned(),
                temperature_c: Some(72.0),
                ..Default::default()
            }],
            // nvme0 also has SMART (reported once); nvme1 only its sensor.
            sensors: vec![
                SensorChip {
                    key: "nvme:nvme0".to_owned(),
                    name: "nvme".to_owned(),
                    temperatures: vec![temp("Composite", 71.0)],
                    ..Default::default()
                },
                SensorChip {
                    key: "nvme:nvme1".to_owned(),
                    name: "nvme".to_owned(),
                    temperatures: vec![temp("Sensor 1", 90.0), temp("Composite", 74.0)],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        snapshot.cpu.temperatures = vec![temp("Tctl", 97.0), temp("Tccd1", 90.0)];
        let texts_of = |snapshot: &Snapshot| -> Vec<String> {
            alerts_with(snapshot, &AlertsConfig::default())
                .into_iter()
                .map(|a| a.text)
                .collect()
        };
        let texts = |limits: &AlertsConfig| -> Vec<String> {
            alerts_with(&snapshot, limits)
                .into_iter()
                .map(|a| a.text)
                .collect()
        };
        assert_eq!(
            texts(&AlertsConfig::default()),
            [
                "/data 92% full",
                "CPU at 97°C",
                "nvme0 at 72°C",
                "nvme1 at 74°C"
            ]
        );
        let custom = AlertsConfig {
            filesystem_warning_percent: 0.0,
            cpu_warning_celsius: 0.0,
            gpu_warning_celsius: 75.0,
            drive_warning_celsius: 73.0,
            ..Default::default()
        };
        assert_eq!(texts(&custom), ["GPU 0 at 80°C", "nvme1 at 74°C"]);
        let memory = AlertsConfig {
            gpu_memory_warning_celsius: 95.0,
            ..custom.clone()
        };
        assert_eq!(
            texts(&memory),
            ["GPU 0 at 80°C", "GPU 0 memory at 96°C", "nvme1 at 74°C"]
        );

        // Hardware slowdowns warn; running at the power limit does not.
        let mut gpu = snapshot.gpus[0].clone();
        gpu.throttle_reasons = vec!["power cap".to_owned()];
        let mut capped = snapshot.clone();
        capped.gpus = vec![gpu.clone()];
        assert!(!texts_of(&capped).iter().any(|t| t.contains("slowed")));
        gpu.throttle_reasons.push("hw thermal".to_owned());
        gpu.ecc = Some(EccErrors {
            corrected: 5,
            uncorrected: 2,
        });
        capped.gpus = vec![gpu];
        let alerts = alerts_with(&capped, &AlertsConfig::default());
        assert_eq!(alerts[0].text, "GPU 0: 2 uncorrected ECC errors");
        assert_eq!(alerts[0].severity, Severity::Critical);
        assert!(
            alerts
                .iter()
                .any(|a| a.text == "GPU 0 slowed down (hw thermal)")
        );
        let critical = AlertsConfig {
            filesystem_critical_percent: 90.0,
            ..custom
        };
        assert_eq!(
            alerts_with(&snapshot, &critical)[0],
            Alert {
                severity: Severity::Critical,
                text: "/data 92% full".to_owned()
            }
        );
    }

    #[test]
    fn pressure_alerts_and_readings() {
        use crate::snapshot::PressureLevels;
        let levels = |some: f32, full: f32| PressureLevels {
            some_avg10: some,
            some_avg60: some,
            full_avg10: full,
            full_avg60: full,
        };
        let mut snapshot = Snapshot {
            pressure: Some(Pressure {
                cpu: levels(40.0, 0.0),
                memory: levels(0.2, 0.1),
                io: levels(80.0, 12.0),
            }),
            ..Default::default()
        };
        let limits = AlertsConfig::default();
        // A busy CPU and a long copy (some I/O, little full) are fine.
        assert!(alerts_with(&snapshot, &limits).is_empty());
        let names = |snapshot: &Snapshot| -> Vec<(&'static str, String, bool)> {
            pressure_items(snapshot.pressure.as_ref().unwrap(), &limits)
                .into_iter()
                .map(|i| (i.name, i.value, i.warn))
                .collect()
        };
        // Memory under 1% is left out.
        assert_eq!(
            names(&snapshot),
            [
                ("cpu", "40%".to_owned(), false),
                ("io", "80%".to_owned(), false)
            ]
        );

        snapshot.pressure = Some(Pressure {
            cpu: levels(0.0, 0.0),
            memory: levels(25.0, 4.0),
            io: levels(90.0, 45.0),
        });
        let texts: Vec<String> = alerts_with(&snapshot, &limits)
            .into_iter()
            .map(|a| a.text)
            .collect();
        assert_eq!(texts, ["memory pressure 25%", "I/O pressure 45%"]);
        assert_eq!(
            names(&snapshot),
            [
                ("mem", "25%".to_owned(), true),
                // The figure of the alert, not the 10-second "some".
                ("io", "45%".to_owned(), true)
            ]
        );
        assert!(
            pressure_details(snapshot.pressure.as_ref().unwrap())
                .contains("io: some 90% / 90%, full 45% / 45%")
        );

        // The stall just ended: the 10-second figures are back to 0, the
        // minute averages are still over the thresholds. The marked
        // readings do not read "0%".
        let after = |avg60: f32| PressureLevels {
            some_avg10: 0.0,
            some_avg60: avg60,
            full_avg10: 0.0,
            full_avg60: avg60,
        };
        snapshot.pressure = Some(Pressure {
            cpu: levels(0.0, 0.0),
            memory: after(15.0),
            io: after(35.0),
        });
        assert_eq!(
            names(&snapshot),
            [
                ("mem", "15%".to_owned(), true),
                ("io", "35%".to_owned(), true)
            ]
        );
    }

    #[test]
    fn memory_alerts() {
        use crate::snapshot::{MemoryStats, OomKill};
        let kill = |name: Option<&str>| OomKill {
            at_ms: 1,
            likely_process: name.map(str::to_owned),
        };
        let mut snapshot = Snapshot {
            memory: MemoryStats {
                total_bytes: 100,
                used_bytes: 93,
                oom_kills: vec![kill(Some("python3"))],
                ..Default::default()
            },
            gpus: vec![GpuStats {
                index: 1,
                memory_used_bytes: Some(99),
                memory_total_bytes: Some(100),
                ..Default::default()
            }],
            ..Default::default()
        };
        let texts = |snapshot: &Snapshot, limits: &AlertsConfig| -> Vec<(Severity, String)> {
            alerts_with(snapshot, limits)
                .into_iter()
                .map(|a| (a.severity, a.text))
                .collect()
        };
        // VRAM is off by default (frameworks reserve it all).
        assert_eq!(
            texts(&snapshot, &AlertsConfig::default()),
            [
                (
                    Severity::Critical,
                    "OOM killer stopped python3 (likely)".to_owned()
                ),
                (Severity::Warning, "memory 93% used".to_owned()),
            ]
        );
        let vram = AlertsConfig {
            memory_warning_percent: 0.0,
            gpu_memory_warning_percent: 98.0,
            ..Default::default()
        };
        snapshot.memory.oom_kills = vec![kill(Some("bash")), kill(None), kill(Some("python3"))];
        assert_eq!(
            texts(&snapshot, &vram),
            [
                (
                    Severity::Critical,
                    "OOM killer stopped 3 processes (likely python3, bash)".to_owned()
                ),
                (Severity::Warning, "GPU 1 memory 99% used".to_owned()),
            ]
        );
        snapshot.memory.oom_kills = vec![kill(None)];
        assert_eq!(texts(&snapshot, &vram)[0].1, "OOM killer stopped a process");
    }

    #[test]
    fn swap_alert_is_off_until_a_threshold_is_set() {
        use crate::snapshot::MemoryStats;
        let with_swap = |used, total| Snapshot {
            memory: MemoryStats {
                swap_used_bytes: used,
                swap_total_bytes: total,
                ..Default::default()
            },
            ..Default::default()
        };
        let config: AlertsConfig = toml::from_str("swap_warning_percent = 80").unwrap();
        assert!(alerts_with(&with_swap(100, 100), &AlertsConfig::default()).is_empty());
        assert!(alerts_with(&with_swap(79, 100), &config).is_empty());
        let alerts = alerts_with(&with_swap(80, 100), &config);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].severity, Severity::Warning);
        assert_eq!(alerts[0].text, "swap 80% used");
        // No swap at all, or a broken value: nothing to warn about.
        assert!(alerts_with(&with_swap(0, 0), &config).is_empty());
        assert!(alerts_with(&with_swap(5, 0), &config).is_empty());
    }

    #[test]
    fn interface_helpers() {
        assert!(is_virtual_interface("veth5a74356"));
        assert!(!is_virtual_interface("enp9s0"));
        let snapshot = Snapshot {
            networks: vec![
                NetworkStats {
                    name: "docker0".to_owned(),
                    rx_total_bytes: 1 << 40,
                    ..Default::default()
                },
                NetworkStats {
                    name: "enp9s0".to_owned(),
                    rx_total_bytes: 1 << 30,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(default_interface(&snapshot).as_deref(), Some("enp9s0"));
        assert_eq!(signal_name(ProcessSignal::Kill), "SIGKILL");
    }

    #[test]
    fn alert_key_keeps_numbered_identifiers_distinct() {
        let key = |severity, text: &str| {
            alert_key(&Alert {
                severity,
                text: text.to_owned(),
            })
        };

        // Different GPUs, drives, RAID arrays and mounts must not collide.
        assert_ne!(
            key(Severity::Warning, "GPU 0 at 88°C"),
            key(Severity::Warning, "GPU 1 at 88°C")
        );
        assert_ne!(
            key(Severity::Warning, "nvme0n1 at 75°C"),
            key(Severity::Warning, "nvme1n1 at 75°C")
        );
        assert_ne!(
            key(Severity::Critical, "md0 (raid1) degraded"),
            key(Severity::Critical, "md1 (raid1) degraded")
        );
        assert_ne!(
            key(Severity::Warning, "/mnt/disk1 92% full"),
            key(Severity::Warning, "/mnt/disk2 92% full")
        );
        assert_ne!(
            key(Severity::Critical, "btrfs /: 3 I/O errors (devid 1: 3)"),
            key(Severity::Critical, "btrfs /: 3 I/O errors (devid 2: 3)")
        );

        // Changing measurements, counts and ETAs for the same item match.
        assert_eq!(
            key(Severity::Warning, "GPU 0 at 88°C"),
            key(Severity::Warning, "GPU 0 at 91°C")
        );
        assert_eq!(
            key(Severity::Critical, "btrfs /: 3 I/O errors (devid 2: 3)"),
            key(Severity::Critical, "btrfs /: 4 I/O errors (devid 2: 4)")
        );
        assert_eq!(
            key(Severity::Warning, "/mnt/disk1 92% full"),
            key(Severity::Warning, "/mnt/disk1 95% full")
        );
        assert_eq!(
            key(Severity::Warning, "/mnt/disk1 full in ~1h30m"),
            key(Severity::Warning, "/mnt/disk1 full in ~45m")
        );
        assert_eq!(
            key(Severity::Critical, "unreachable since 14:03 (no data)"),
            key(Severity::Critical, "unreachable since 14:08 (no data)")
        );
        // The other alert texts with changing numbers.
        for (a, b) in [
            ("zfs tank resilver 12.5%", "zfs tank resilver 47.25%"),
            ("UPS: on battery (72%)", "UPS: on battery (65%)"),
            ("md0 resync 3%", "md0 resync 98%"),
            ("memory pressure 11%", "memory pressure 23%"),
            (
                "OOM killer stopped 2 processes (likely python3)",
                "OOM killer stopped 3 processes (likely python3)",
            ),
            (
                "unreachable since Mon 09:15 (ssh: connect to host 192.0.2.5 port 22: Connection refused)",
                "unreachable since Mon 10:20 (ssh: connect to host 192.0.2.5 port 22: Connection refused)",
            ),
        ] {
            assert_eq!(key(Severity::Warning, a), key(Severity::Warning, b), "{a}");
        }
    }

    #[test]
    fn btrfs_scrub_errors_with_zero_corrected_does_not_claim_zero_corrected() {
        use crate::snapshot::{BtrfsFilesystem, BtrfsScrub, RaidStats};
        let snapshot = Snapshot {
            raid: RaidStats {
                btrfs: vec![BtrfsFilesystem {
                    mount_points: vec!["/".to_owned()],
                    scrub: Some(BtrfsScrub {
                        errors: 2,
                        corrected: 0,
                        uncorrectable: 0,
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let alerts = alerts_with(&snapshot, &AlertsConfig::default());
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].text, "btrfs /: scrub found 2 errors");
    }
}
