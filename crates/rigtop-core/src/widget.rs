//! Widgets: small panels shown beside the monitor, for whatever else someone
//! wants on the same screen. A widget is either built in (a large clock) or
//! fed by any command, which rigtop runs periodically and whose output it
//! renders.
//!
//! A command prints either plain text (one row per line) or JSON:
//!
//! ```json
//! {"rows": [
//!   {"label": "5h", "value": "42% · resets 14:30", "gauge": 0.42, "level": "ok"},
//!   {"value": "rigtop", "heading": true},
//!   {"label": "busy", "value": "2 subagents", "level": "warn"}
//! ]}
//! ```
//!
//! Every field is optional; `text` is accepted for `value`. `level` is one
//! of `normal`, `dim`, `ok`, `warn`, `bad` (the widget says so when it is
//! another word, or anything else does not fit); `gauge` is a fraction (0-1)
//! drawn as a bar, colored from green to red along its length, or in the
//! row's `level` color with `"gauge_style": "level"` (for amounts left,
//! where a full bar is good). Commands run on the machine that displays them, through
//! the shell (`sh -c`, or `cmd /C` on Windows).
//!
//! JSON output may also list things whose state is worth an announcement,
//! which the widget's `notify` and `sound` settings turn on:
//!
//! ```json
//! {"rows": [],
//!  "watch": [{"id": "session-1", "state": "idle", "notify": true,
//!             "title": "rigtop", "text": "your turn"}]}
//! ```
//!
//! The command only reports how things are now; rigtop remembers the
//! previous run and announces an item that went into a state with
//! `"notify": true` (see [`Announcer`]).

use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

use crate::config::{BuiltinWidget, Sound, WidgetConfig};

/// Upper bound for a command's output.
const MAX_OUTPUT: usize = 256 * 1024;
/// The longest interval and timeout: a year, short enough to add to a clock.
const MAX_SECS: u64 = 365 * 86_400;
/// How long to wait for the rest of the output of a command that ended.
const DRAIN_TIMEOUT: Duration = Duration::from_millis(500);
/// How often a sleeping runner checks whether it should stop.
const STOP_POLL: Duration = Duration::from_millis(100);
/// Longest title and text of an announcement, in characters.
const MAX_ANNOUNCEMENT: usize = 200;
/// Announcements kept while nobody collects them.
const MAX_PENDING: usize = 20;
/// Watched items remembered after they are gone from the output.
const MAX_WATCHED: usize = 500;

/// What a command reported.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct WidgetOutput {
    pub rows: Vec<WidgetRow>,
    /// Things whose changes of state can be announced.
    pub watch: Vec<WatchItem>,
}

/// Something with a state, e.g. a session that is busy or waits for you.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct WatchItem {
    /// Tells the item apart from others, the same in every run. Items
    /// without one are ignored.
    pub id: String,
    /// Any word; only whether it changed matters.
    pub state: String,
    /// Whether getting into this state is worth an announcement.
    pub notify: bool,
    /// Announced however short the work before was, whatever
    /// `notify_min_secs` says (e.g. a question that blocks the work).
    pub urgent: bool,
    /// Heading of the announcement; the widget's name when empty.
    pub title: String,
    /// What happened.
    pub text: String,
}

/// Something to tell the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announcement {
    pub title: String,
    pub text: String,
    /// Show it as a notification.
    pub notify: bool,
    /// Play this sound.
    pub sound: Option<Sound>,
}

/// Finds the changes of state worth announcing between a command's runs.
///
/// A new state counts once two runs in a row report it: between two steps of
/// the same work, things often look finished for a moment.
#[derive(Debug)]
pub struct Announcer {
    /// The widget's name, for items without a title.
    name: String,
    notify: bool,
    sound: Option<Sound>,
    /// How long the work before must have lasted.
    min: Duration,
    items: HashMap<String, Watched>,
}

/// What is known about one item.
#[derive(Debug)]
struct Watched {
    state: String,
    /// Whether `state` is one to announce, i.e. no work goes on.
    resting: bool,
    /// When the current work, or rest, began (or was first seen). Work may
    /// go through several states.
    since: Instant,
    /// Another state seen in the latest run only, and when.
    next: Option<(String, Instant)>,
}

impl Announcer {
    /// `None` when the configuration asks for no announcements.
    pub fn new(config: &WidgetConfig) -> Option<Self> {
        let sound = config.sound.sound();
        (config.notify || sound.is_some()).then(|| Self {
            name: config.name.clone(),
            notify: config.notify,
            sound,
            min: Duration::from_secs(config.notify_min_secs.min(MAX_SECS)),
            items: HashMap::new(),
        })
    }

    /// Takes in the items of a run at `now`. An item seen for the first time
    /// is only remembered: its state is on screen already.
    pub fn update(&mut self, items: &[WatchItem], now: Instant) -> Vec<Announcement> {
        let mut announcements = Vec::new();
        for item in items.iter().filter(|item| !item.id.is_empty()) {
            let Some(watched) = self.items.get_mut(&item.id) else {
                self.items.insert(
                    item.id.clone(),
                    Watched {
                        state: item.state.clone(),
                        resting: item.notify,
                        since: now,
                        next: None,
                    },
                );
                continue;
            };
            if watched.state == item.state {
                watched.next = None;
                continue;
            }
            match watched.next.take() {
                Some((state, at)) if state == item.state => {
                    let worked =
                        !watched.resting && at.saturating_duration_since(watched.since) >= self.min;
                    watched.state = state;
                    if watched.resting != item.notify {
                        watched.resting = item.notify;
                        watched.since = at;
                    }
                    if item.notify && (item.urgent || worked) {
                        let title = plain_text(&item.title);
                        announcements.push(Announcement {
                            title: if title.is_empty() {
                                plain_text(&self.name)
                            } else {
                                title
                            },
                            text: plain_text(&item.text),
                            notify: self.notify,
                            sound: self.sound.clone(),
                        });
                    }
                }
                _ => watched.next = Some((item.state.clone(), now)),
            }
        }
        // Items gone for one run (a command that missed them) stay known.
        if self.items.len() > MAX_WATCHED {
            let current: HashSet<&str> = items.iter().map(|item| item.id.as_str()).collect();
            self.items.retain(|id, _| current.contains(id.as_str()));
        }
        announcements
    }
}

/// `text` on one line, without control characters (terminals act on them)
/// and not longer than an announcement should be.
fn plain_text(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut kept: String = line
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_ANNOUNCEMENT + 1)
        .collect();
    if kept.chars().count() > MAX_ANNOUNCEMENT {
        kept.pop();
        kept.pop();
        kept.push('…');
    }
    kept
}

/// One line of a widget.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct WidgetRow {
    /// Short name on the left (may be empty).
    pub label: String,
    /// The text.
    #[serde(alias = "text")]
    pub value: String,
    /// A bar for a fraction (0-1), e.g. a quota used.
    pub gauge: Option<f32>,
    /// How the bar is colored.
    pub gauge_style: GaugeStyle,
    /// Color of the value (and of a heading's text).
    pub level: Level,
    /// Color of the label; dim when not given.
    pub label_level: Option<Level>,
    /// A section title (e.g. a project name) rather than a reading.
    pub heading: bool,
    /// A line between sections instead of a reading (an empty row where
    /// rigtop does not know it).
    pub separator: bool,
    /// More about the row, shown where a pointer can rest on it (the
    /// GUI); left out elsewhere.
    pub hint: Option<String>,
}

/// How a gauge is colored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GaugeStyle {
    /// Green to red along the bar, like the monitor's meters (for usage).
    #[default]
    Heat,
    /// One color, the row's level (for amounts left).
    Level,
}

/// How a row is colored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    #[default]
    Normal,
    Dim,
    Ok,
    Warn,
    Bad,
}

/// JSON if the output looks like it, else one row per line (also JSON that
/// does not fit; see [`read_output`]).
pub fn parse_output(stdout: &str) -> WidgetOutput {
    read_output(stdout).unwrap_or_else(|_| plain_output(stdout))
}

/// Like [`parse_output`], but JSON that is not a widget's output (a `level`
/// that does not exist, ...) gives the reason.
pub fn read_output(stdout: &str) -> Result<WidgetOutput, String> {
    let trimmed = stdout.trim();
    if !trimmed.starts_with('{') {
        return Ok(plain_output(stdout));
    }
    let Ok(mut json) = serde_json::from_str::<Value>(trimmed) else {
        // Text that happens to start with a brace.
        return Ok(plain_output(stdout));
    };
    accept_loose_values(&mut json);
    serde_json::from_value(json).map_err(|err| format!("the command's JSON does not fit: {err}"))
}

/// Takes what scripts easily print: `null` for a field left out, and a
/// number where a text goes (`"value": 3`).
fn accept_loose_values(json: &mut Value) {
    const TEXTS: &[&str] = &["label", "value", "text", "hint", "id", "state", "title"];
    let Value::Object(output) = json else {
        return;
    };
    output.retain(|_, value| !value.is_null());
    for items in output.values_mut().filter_map(Value::as_array_mut) {
        for item in items.iter_mut().filter_map(Value::as_object_mut) {
            item.retain(|_, value| !value.is_null());
            for (name, value) in item.iter_mut() {
                if value.is_number() && TEXTS.contains(&name.as_str()) {
                    *value = Value::String(value.to_string());
                }
            }
        }
    }
}

/// One row per line.
fn plain_output(stdout: &str) -> WidgetOutput {
    let trimmed = stdout.trim();
    WidgetOutput {
        rows: trimmed
            .lines()
            .map(|line| WidgetRow {
                value: line.trim_end().to_owned(),
                ..Default::default()
            })
            .collect(),
        watch: Vec::new(),
    }
}

/// The latest result of a command widget.
#[derive(Debug, Clone, Default)]
pub struct WidgetState {
    /// The last successful output, kept while later runs fail.
    pub output: Option<WidgetOutput>,
    /// Why the last run failed.
    pub error: Option<String>,
    /// When the last run finished.
    pub updated: Option<Instant>,
}

/// A configured widget, ready to draw.
pub struct Widget {
    pub name: String,
    pub source: WidgetSource,
}

/// Where a widget's content comes from.
pub enum WidgetSource {
    /// A large clock, drawn by the front-end.
    Clock,
    /// A command run in the background.
    Command {
        runner: CommandRunner,
        interval: Duration,
    },
    /// Fixed content (tests, previews).
    Fixed(WidgetOutput),
    /// A configuration mistake to show in place of the widget.
    Invalid(String),
}

impl Widget {
    /// The command's latest state, or the fixed content.
    pub fn state(&self) -> Option<WidgetState> {
        match &self.source {
            WidgetSource::Command { runner, .. } => Some(runner.state()),
            WidgetSource::Fixed(output) => Some(WidgetState {
                output: Some(output.clone()),
                error: None,
                updated: Some(Instant::now()),
            }),
            WidgetSource::Clock | WidgetSource::Invalid(_) => None,
        }
    }

    /// What to tell the user since the last call.
    pub fn take_announcements(&self) -> Vec<Announcement> {
        match &self.source {
            WidgetSource::Command { runner, .. } => runner.take_announcements(),
            _ => Vec::new(),
        }
    }

    /// Whether the last update is older than three intervals.
    pub fn is_stale(&self, state: &WidgetState) -> bool {
        match (&self.source, state.updated) {
            (WidgetSource::Command { interval, .. }, Some(at)) => {
                at.elapsed() > *interval * 3 + Duration::from_secs(5)
            }
            _ => false,
        }
    }
}

/// Starts the widgets of the configuration; `notify` is called whenever a
/// command produced new content (to repaint).
pub fn start_widgets<F>(configs: &[WidgetConfig], notify: F) -> Vec<Widget>
where
    F: Fn() + Clone + Send + 'static,
{
    configs
        .iter()
        .map(|config| {
            let source = match (&config.builtin, &config.command) {
                (Some(BuiltinWidget::Clock), None) => WidgetSource::Clock,
                (None, Some(command)) => {
                    let interval = Duration::from_secs(config.interval_secs.clamp(1, MAX_SECS));
                    WidgetSource::Command {
                        runner: CommandRunner::spawn(
                            command.clone(),
                            interval,
                            Duration::from_secs(config.timeout_secs.clamp(1, MAX_SECS)),
                            Announcer::new(config),
                            notify.clone(),
                        ),
                        interval,
                    }
                }
                (Some(_), Some(_)) => {
                    WidgetSource::Invalid("set either `command` or `builtin`, not both".to_owned())
                }
                (None, None) => WidgetSource::Invalid("set `command` or `builtin`".to_owned()),
            };
            Widget {
                name: config.name.clone(),
                source,
            }
        })
        .collect()
}

/// Runs a command every interval on its own thread. Dropping it stops the
/// thread after the current run (without waiting for it).
pub struct CommandRunner {
    state: Arc<Mutex<WidgetState>>,
    announcements: Arc<Mutex<Vec<Announcement>>>,
    stop: Arc<AtomicBool>,
}

impl CommandRunner {
    pub fn spawn<F>(
        command: String,
        interval: Duration,
        timeout: Duration,
        mut announcer: Option<Announcer>,
        notify: F,
    ) -> Self
    where
        F: Fn() + Send + 'static,
    {
        let state = Arc::new(Mutex::new(WidgetState::default()));
        let announcements = Arc::new(Mutex::new(Vec::new()));
        let pending = Arc::clone(&announcements);
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopping) = (Arc::clone(&state), Arc::clone(&stop));
        let spawned = thread::Builder::new()
            .name("rigtop-widget".to_owned())
            .spawn(move || {
                while !stopping.load(Ordering::Relaxed) {
                    let result = run_command(&command, timeout).and_then(|out| read_output(&out));
                    if let (Some(announcer), Ok(output)) = (&mut announcer, &result) {
                        let new = announcer.update(&output.watch, Instant::now());
                        let mut pending = pending.lock().unwrap_or_else(|e| e.into_inner());
                        pending.extend(new);
                        let excess = pending.len().saturating_sub(MAX_PENDING);
                        pending.drain(..excess);
                    }
                    {
                        let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
                        match result {
                            Ok(output) => {
                                state.output = Some(output);
                                state.error = None;
                            }
                            Err(error) => state.error = Some(error),
                        }
                        state.updated = Some(Instant::now());
                    }
                    notify();
                    let wake = Instant::now() + interval;
                    while Instant::now() < wake && !stopping.load(Ordering::Relaxed) {
                        thread::sleep(STOP_POLL);
                    }
                }
            });
        if let Err(err) = spawned {
            state.lock().unwrap_or_else(|e| e.into_inner()).error =
                Some(format!("cannot start a thread: {err}"));
        }
        Self {
            state,
            announcements,
            stop,
        }
    }

    /// What there is to announce since the last call.
    pub fn take_announcements(&self) -> Vec<Announcement> {
        std::mem::take(&mut *self.announcements.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn state(&self) -> WidgetState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Drop for CommandRunner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Runs `command` through the shell, killing it after `timeout`. Returns its
/// output, or why it failed (the last line of its stderr if any).
pub fn run_command(command: &str, timeout: Duration) -> Result<String, String> {
    run_command_with_env(command, &[], timeout)
}

/// Like [`run_command`], with extra environment variables for the command.
pub fn run_command_with_env(
    command: &str,
    env: &[(&str, &str)],
    timeout: Duration,
) -> Result<String, String> {
    let mut process = if cfg!(windows) {
        let mut process = Command::new("cmd");
        process.args(["/C", command]);
        process
    } else {
        let mut process = Command::new("sh");
        process.args(["-c", command]);
        process
    };
    process
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flashing up from the GUI.
        process.creation_flags(0x0800_0000);
    }
    let mut child = process
        .spawn()
        .map_err(|err| format!("cannot run: {err}"))?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    // Read both pipes on threads so a chatty command cannot block on them.
    let out = read_in_background(stdout);
    let err = read_in_background(stderr);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {}s", timeout.as_secs()));
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(err) => return Err(err.to_string()),
        }
    };
    if status.success() {
        Ok(out.text())
    } else {
        Err(err
            .text()
            .lines()
            .rfind(|line| !line.trim().is_empty())
            .map_or_else(|| format!("exited with {status}"), str::to_owned))
    }
}

/// What a pipe has given so far, read on a thread.
struct PipeReader {
    bytes: Arc<Mutex<Vec<u8>>>,
    /// Closed when the pipe is.
    done: Receiver<()>,
}

fn read_in_background(mut pipe: impl Read + Send + 'static) -> PipeReader {
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let shared = Arc::clone(&bytes);
    let (open, done) = mpsc::channel::<()>();
    thread::spawn(move || {
        let _open = open;
        let mut chunk = [0; 8192];
        let mut left = MAX_OUTPUT;
        while left > 0 {
            let size = left.min(chunk.len());
            match pipe.read(&mut chunk[..size]) {
                Ok(0) => break,
                Ok(read) => {
                    let mut bytes = shared.lock().unwrap_or_else(|e| e.into_inner());
                    bytes.extend_from_slice(&chunk[..read]);
                    left -= read;
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    });
    PipeReader { bytes, done }
}

impl PipeReader {
    /// The output of a command that ended. The pipe usually closes with it,
    /// but stays open while a program the command left in the background
    /// holds it, which is not waited for.
    fn text(&self) -> String {
        let _ = self.done.recv_timeout(DRAIN_TIMEOUT);
        let bytes = self.bytes.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(state: &str, notify: bool) -> WatchItem {
        WatchItem {
            id: "s1".to_owned(),
            state: state.to_owned(),
            notify,
            title: "rigtop".to_owned(),
            text: "your turn".to_owned(),
            ..Default::default()
        }
    }

    fn announcer(min: u64) -> Announcer {
        Announcer::new(&WidgetConfig {
            name: "Claude Code".to_owned(),
            notify: true,
            notify_min_secs: min,
            ..Default::default()
        })
        .expect("asked for")
    }

    /// Announcements of runs five seconds apart.
    fn announced(announcer: &mut Announcer, runs: &[WatchItem]) -> Vec<usize> {
        let start = Instant::now();
        runs.iter()
            .enumerate()
            .map(|(i, item)| {
                let now = start + Duration::from_secs(5 * i as u64);
                announcer.update(std::slice::from_ref(item), now).len()
            })
            .collect()
    }

    #[test]
    fn announces_a_state_two_runs_agree_on() {
        let (busy, idle) = (item("busy", false), item("idle", true));
        // Not what was there at the start, and each change once.
        let runs = [
            &idle, &busy, &busy, &idle, &idle, &idle, &busy, &busy, &idle, &idle,
        ];
        let runs: Vec<WatchItem> = runs.into_iter().cloned().collect();
        assert_eq!(
            announced(&mut announcer(0), &runs),
            [0, 0, 0, 0, 1, 0, 0, 0, 0, 1]
        );
        // Idle for a moment between two steps is not the end of the work.
        let runs = [&busy, &idle, &busy, &idle, &busy].map(Clone::clone);
        assert_eq!(announced(&mut announcer(0), &runs), [0; 5]);
        // Without `notify` or `sound` there is nothing to track.
        assert!(Announcer::new(&WidgetConfig::default()).is_none());
    }

    #[test]
    fn short_work_is_not_announced_unless_urgent() {
        let (busy, idle) = (item("busy", false), item("idle", true));
        let runs = [&busy, &busy, &idle, &idle].map(Clone::clone);
        assert_eq!(announced(&mut announcer(10), &runs), [0, 0, 0, 1]);
        assert_eq!(announced(&mut announcer(11), &runs), [0, 0, 0, 0]);
        let urgent = WatchItem {
            urgent: true,
            ..item("waiting", true)
        };
        let runs = [&busy, &busy, &urgent, &urgent].map(Clone::clone);
        assert_eq!(announced(&mut announcer(11), &runs), [0, 0, 0, 1]);
        // Work may go through several states; its whole length counts.
        let background = item("background", false);
        let runs = [&busy, &busy, &background, &background, &idle, &idle].map(Clone::clone);
        assert_eq!(announced(&mut announcer(20), &runs), [0, 0, 0, 0, 0, 1]);
        // From one state of rest to another there was no work to announce.
        let runs = [&urgent, &urgent, &idle, &idle].map(Clone::clone);
        assert_eq!(announced(&mut announcer(0), &runs), [0; 4]);
    }

    #[test]
    fn sounds_are_switched_on_or_named() {
        let sound = |text: &str| {
            toml::from_str::<WidgetConfig>(text)
                .map(|config| Announcer::new(&config).and_then(|a| a.sound))
                .map_err(|err| err.to_string())
        };
        assert_eq!(sound(""), Ok(None));
        assert_eq!(sound("sound = false"), Ok(None));
        assert_eq!(sound("sound = ''"), Ok(None));
        assert_eq!(sound("sound = true"), Ok(Some(Sound::Standard)));
        let file = |path: &str| Ok(Some(Sound::File(path.into())));
        assert_eq!(sound("sound = 'C:/a b.wav'"), file("C:/a b.wav"));
        if let Some(home) = std::env::home_dir() {
            let bell = home.join("bell.wav");
            assert_eq!(sound("sound = '~/bell.wav'"), Ok(Some(Sound::File(bell))));
        }
        assert!(sound("sound = 1").is_err_and(|e| e.contains("path of a sound file")));
    }

    #[test]
    fn announcements_are_one_plain_line() {
        let mut announcer = announcer(0);
        let now = Instant::now();
        let wild = WatchItem {
            title: String::new(),
            text: format!("a\x1b]9;x\x07\nb {}", "長".repeat(300)),
            ..item("idle", true)
        };
        announcer.update(&[item("busy", false)], now);
        announcer.update(std::slice::from_ref(&wild), now);
        let found = announcer.update(&[wild], now);
        assert_eq!(found[0].title, "Claude Code", "the widget's name");
        assert!(found[0].text.starts_with("a]9;x b 長"), "{}", found[0].text);
        assert_eq!(found[0].text.chars().count(), MAX_ANNOUNCEMENT);
        assert!(found[0].notify && found[0].sound.is_none());
    }

    #[test]
    fn watch_items_are_read_from_the_output() {
        let output = parse_output(
            r#"{"rows": [], "watch": [{"id": "a", "state": "idle", "notify": true}]}"#,
        );
        assert_eq!(output.watch.len(), 1);
        assert!(output.watch[0].notify && !output.watch[0].urgent);
        assert!(parse_output(r#"{"rows": []}"#).watch.is_empty());
    }

    #[test]
    fn parses_json_and_plain_text() {
        let json = r#"{"rows":[
            {"label":"5h","value":"42%","gauge":0.42,"level":"ok"},
            {"text":"rigtop","heading":true},
            {}
        ]}"#;
        let output = parse_output(json);
        assert_eq!(output.rows.len(), 3);
        assert_eq!(output.rows[0].gauge, Some(0.42));
        assert_eq!(output.rows[0].level, Level::Ok);
        assert_eq!(output.rows[0].gauge_style, GaugeStyle::Heat, "default");
        let left = parse_output(r#"{"rows":[{"gauge":0.8,"gauge_style":"level"}]}"#);
        assert_eq!(left.rows[0].gauge_style, GaugeStyle::Level);
        assert_eq!(left.rows[0].hint, None);
        let hinted = parse_output(r#"{"rows":[{"value":"4h23m","hint":"resets 03:40"}]}"#);
        assert_eq!(hinted.rows[0].hint.as_deref(), Some("resets 03:40"));
        assert_eq!(output.rows[1].value, "rigtop", "`text` is `value`");
        assert!(output.rows[1].heading);

        let text = parse_output("USD/JPY 151.2\nEUR/JPY 163.9\n\n");
        assert_eq!(text.rows.len(), 2);
        assert_eq!(text.rows[1].value, "EUR/JPY 163.9");
        // Not valid JSON: shown as text rather than lost.
        assert_eq!(parse_output("{oops").rows[0].value, "{oops");
        assert_eq!(read_output("{oops").unwrap().rows[0].value, "{oops");
    }

    #[test]
    fn json_that_does_not_fit_says_why() {
        let typo = r#"{"rows":[{"value":"x","level":"error"}]}"#;
        let reason = read_output(typo).unwrap_err();
        assert!(
            reason.contains("unknown variant `error`") && reason.contains("`bad`"),
            "{reason}"
        );
        assert!(read_output(r#"{"rows":[{"gauge":"half"}]}"#).is_err());

        // What is clear enough is taken.
        let output = read_output(
            r#"{"rows":[{"label":null,"value":3,"gauge":null},{"text":1.5}],"watch":null}"#,
        )
        .unwrap();
        assert_eq!(output.rows[0].label, "");
        assert_eq!(output.rows[0].value, "3");
        assert_eq!(output.rows[1].value, "1.5");
        assert!(output.watch.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_widget_shows_why_its_json_does_not_fit() {
        let runner = CommandRunner::spawn(
            r#"echo '{"rows":[{"value":"x","level":"error"}]}'"#.to_owned(),
            Duration::from_secs(60),
            Duration::from_secs(5),
            None,
            || {},
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while runner.state().updated.is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let state = runner.state();
        assert!(state.output.is_none(), "{state:?}");
        assert!(state.error.unwrap().contains("unknown variant `error`"));
    }

    #[cfg(unix)]
    #[test]
    fn runs_commands_with_errors_and_timeouts() {
        let second = Duration::from_secs(1);
        assert_eq!(run_command("echo hello", second).unwrap().trim(), "hello");
        assert_eq!(
            run_command("echo first >&2; echo 'no data' >&2; exit 3", second),
            Err("no data".to_owned())
        );
        assert!(run_command("exit 4", second).unwrap_err().contains("exit"));
        let started = Instant::now();
        assert!(
            run_command("sleep 5", second)
                .unwrap_err()
                .contains("timed out")
        );
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn widgets_from_configuration() {
        let config =
            |name: &str, command: Option<&str>, builtin: Option<BuiltinWidget>| WidgetConfig {
                name: name.to_owned(),
                command: command.map(str::to_owned),
                builtin,
                ..Default::default()
            };
        let (tx, rx) = std::sync::mpsc::channel();
        let notify = move || {
            let _ = tx.send(());
        };
        let widgets = start_widgets(
            &[
                config("Clock", None, Some(BuiltinWidget::Clock)),
                config("Echo", Some(r#"echo '{"rows":[{"value":"hi"}]}'"#), None),
                config("Empty", None, None),
            ],
            notify,
        );
        assert!(matches!(widgets[0].source, WidgetSource::Clock));
        assert!(matches!(widgets[2].source, WidgetSource::Invalid(_)));
        rx.recv_timeout(Duration::from_secs(5)).expect("first run");
        let state = widgets[1].state().unwrap();
        assert_eq!(state.output.unwrap().rows[0].value, "hi");
        assert!(state.error.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_left_in_the_background_does_not_hold_up_the_result() {
        let started = Instant::now();
        let output = run_command("sleep 8 & echo started", Duration::from_secs(1));
        assert_eq!(output.unwrap().trim(), "started");
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[cfg(unix)]
    #[test]
    fn an_endless_interval_runs_the_command_once() {
        let config = WidgetConfig {
            command: Some("echo hi".to_owned()),
            interval_secs: u64::MAX,
            timeout_secs: u64::MAX,
            ..Default::default()
        };
        let (sent, updated) = mpsc::channel();
        let widgets = start_widgets(&[config], move || {
            let _ = sent.send(());
        });
        updated.recv_timeout(Duration::from_secs(5)).unwrap();
        let WidgetSource::Command { runner, .. } = &widgets[0].source else {
            panic!("a command");
        };
        let state = runner.state();
        assert_eq!(state.error, None);
        assert!(!widgets[0].is_stale(&state));
    }

    #[cfg(unix)]
    #[test]
    fn output_that_is_not_utf8_is_kept() {
        let second = Duration::from_secs(1);
        let output = run_command(r"printf 'temp 21\260C\nok\n'", second).unwrap();
        assert_eq!(output, "temp 21\u{fffd}C\nok\n");
        let error = run_command(r"printf 'caf\351 closed\n' >&2; exit 1", second);
        assert_eq!(error, Err("caf\u{fffd} closed".to_owned()));
    }
}
