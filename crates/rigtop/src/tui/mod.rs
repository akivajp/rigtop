//! Terminal UI.

mod alert_log;
mod app;
mod graph;
mod overview;
mod palette;
mod ui;
mod update;
mod widget_panel;

use std::io::stdout;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event as TermEvent, KeyCode, KeyEvent,
    KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use rigtop_core::config::ConfigWatcher;
use rigtop_core::config::{Colors, OverviewSection, Palette, UpdatesConfig};
use rigtop_core::demo::DemoSource;
use rigtop_core::hosts::{HostKind, HostSpec};
use rigtop_core::public_ip::PublicIpLookup;
use rigtop_core::remote::RemoteSource;
use rigtop_core::update::{ReleaseChecker, UpdateJob};
use rigtop_core::widget::{Widget, start_widgets};
use rigtop_core::worker::{Command, Event, Worker};
use rigtop_core::{Config, DataSource, LocalSource};

use alert_log::AlertLogView;
use app::{App, STATUS_TTL, is_chord};
use overview::View;
use update::{HostJob, Target, UpdateWindow};

/// How often to check for input while idle. Drawing only happens when
/// something changed, so this mainly bounds input latency.
const INPUT_POLL: Duration = Duration::from_millis(50);

/// One monitored host: its collector and the state its views show.
pub struct HostTui {
    pub spec: HostSpec,
    worker: Worker,
    pub app: App,
    /// Process limit last sent to the worker (`None` = all processes).
    sent_limit: Option<Option<usize>>,
    /// Watched processes last sent to the worker.
    sent_watch: Option<Vec<u32>>,
    /// Public address lookup last sent to the worker.
    sent_public_ip: Option<Option<PublicIpLookup>>,
}

impl HostTui {
    /// The name alerts of this host are logged and snoozed under: the
    /// machine's own name for "local", else the configured one.
    pub fn alert_name(&self) -> Option<String> {
        if self.spec.is_local() {
            Some(self.app.snapshot.as_ref()?.host.hostname.clone())
        } else {
            Some(self.spec.name.clone())
        }
    }

    /// Applies a message from the worker.
    fn apply(&mut self, event: Event) {
        self.app.apply(match event {
            Event::Error(err) => Event::Error(connection_reason(&self.spec.name, &err).to_owned()),
            event => event,
        });
    }

    /// Starts collecting from `spec`.
    fn start(spec: HostSpec, config: &Config, interval: Duration) -> Self {
        let worker = spawn_worker(&spec, config, interval);
        let mut host_config = config.clone();
        host_config.alerts = spec.alerts.clone();
        let mut app = App::new(host_config, interval);
        if !spec.is_local() {
            app.waiting_message = format!("connecting to {}…", spec.name);
        }
        HostTui {
            spec,
            worker,
            app,
            sent_limit: None,
            sent_watch: None,
            sent_public_ip: None,
        }
    }
}

/// A polling error without what the host's own view or card says already:
/// "ssh: Could not resolve hostname nas (retrying in 5s)" out of "source
/// disconnected: nas: ssh: Could not resolve hostname nas (retrying in 5s)".
pub(crate) fn connection_reason<'a>(host: &str, error: &'a str) -> &'a str {
    let reason = error.strip_prefix("source disconnected: ").unwrap_or(error);
    reason
        .strip_prefix(host)
        .and_then(|r| r.strip_prefix(": "))
        .unwrap_or(reason)
}

/// A collector thread for `spec`.
pub(crate) fn spawn_worker(spec: &HostSpec, config: &Config, interval: Duration) -> Worker {
    let source_config = config.clone();
    let kind = spec.kind.clone();
    Worker::spawn(
        move || -> Box<dyn DataSource> {
            match kind {
                HostKind::Remote(target) => Box::new(RemoteSource::new(target)),
                HostKind::Local => Box::new(LocalSource::with_config(&source_config)),
                HostKind::Demo(host) => Box::new(DemoSource::new(host)),
            }
        },
        interval,
    )
}

/// Stops workers without waiting: joining one that is still connecting
/// would freeze the screen.
pub(crate) fn stop_workers(workers: Vec<Worker>) {
    if !workers.is_empty() {
        thread::spawn(move || drop(workers));
    }
}

/// The hosts to monitor under a configuration (`[[hosts]]` plus the
/// command line, or the demo hosts).
pub type HostSpecs = Box<dyn Fn(&Config) -> Vec<HostSpec>>;

/// What applying an edited configuration file needs.
struct Reload {
    /// `None` without a configuration file (e.g. no config directory).
    watcher: Option<ConfigWatcher>,
    /// The configuration in use.
    config: Config,
    host_specs: HostSpecs,
    /// `--interval-ms`, over `[sampling] interval`.
    interval_override: Option<Duration>,
    /// `--colors`, over `[tui] colors`.
    colors_override: Option<Colors>,
    /// Made-up hosts (`--demo`): no release checks.
    demo: bool,
}

impl Reload {
    /// Time between samples when a host starts (`+` and `-` change it for
    /// one host).
    fn interval(&self) -> Duration {
        self.interval_override
            .unwrap_or(self.config.sampling.poll_interval())
    }

    fn colors(&self) -> Colors {
        self.colors_override.unwrap_or(self.config.tui.colors)
    }
}

/// `[updates]`, with release checks off for the demo: there is nothing to
/// update in a showcase, and a notice would end up in screenshots. Off as
/// well from the Microsoft Store's package: the Store brings new versions.
fn release_checks(config: &Config, demo: bool) -> UpdatesConfig {
    UpdatesConfig {
        check: config.updates.check && !demo && !rigtop_core::package::is_packaged(),
        ..config.updates.clone()
    }
}

/// New releases and this machine's copy of rigtop (`U`).
struct Releases {
    /// `None` when update checks are off (`[updates] check = false`).
    checker: Option<ReleaseChecker>,
    /// The running program, taken at startup (see `UpdateJob::start_self`).
    exe: Option<PathBuf>,
    /// A release installed in place of the running program, which runs
    /// after a restart.
    installed: Option<String>,
}

impl Releases {
    fn new(config: &UpdatesConfig, exe: Option<PathBuf>) -> Self {
        Self {
            checker: config
                .check
                .then(|| ReleaseChecker::new(config.check_interval())),
            exe,
            installed: None,
        }
    }

    /// A newer release than this rigtop, once seen.
    fn available(&mut self) -> Option<String> {
        self.checker.as_mut()?.poll().map(str::to_owned)
    }

    /// What the title says about releases, if anything.
    fn note(&mut self) -> Option<String> {
        match &self.installed {
            Some(version) => Some(format!("restart for rigtop {version}")),
            None => self
                .available()
                .map(|version| format!("rigtop {version} available (U: update)")),
        }
    }
}

/// Runs the TUI until the user quits. With several hosts (this machine plus
/// remote ones) it starts on the overview, with a tab per host. Edits to
/// `config_path` are applied while running. `interval_override` is
/// `--interval-ms` and `colors_override` `--colors`, over the configuration.
/// `exe` is the running program,
/// which `U` replaces with a new release.
pub fn run(
    config: Config,
    config_path: Option<PathBuf>,
    interval_override: Option<Duration>,
    colors_override: Option<Colors>,
    host_specs: HostSpecs,
    exe: Option<PathBuf>,
    demo: bool,
) -> Result<()> {
    let interval = interval_override.unwrap_or(config.sampling.poll_interval());
    let mut hosts: Vec<HostTui> = host_specs(&config)
        .into_iter()
        .map(|spec| HostTui::start(spec, &config, interval))
        .collect();
    // The TUI redraws every second anyway, which shows new widget content.
    let mut widgets = start_widgets(&config.widgets, || {});
    let mut screen = Screen {
        view: if hosts.len() > 1 {
            View::Overview
        } else {
            View::Host(0)
        },
        include_local: config.overview.include_local,
        processes: config.overview.processes,
        tabs: Vec::new(),
        quit: false,
        show_widgets: config.tui.show_widgets,
        alert_log: AlertLogView::default(),
        update: None,
        releases: Releases::new(&release_checks(&config, demo), exe),
        panels_menu: false,
        help: false,
        status: None,
        config_error: None,
    };
    // Kept between runs; the made-up alerts of --demo are not.
    let demo = hosts
        .iter()
        .any(|h| matches!(h.spec.kind, HostKind::Demo(_)));
    if !demo && let Some(path) = rigtop_core::view::alert_log_path("tui") {
        screen.alert_log.log = rigtop_core::view::AlertLog::persistent(path);
    }
    if !demo && let Some(path) = rigtop_core::snooze::snooze_path() {
        screen.alert_log.snoozes = rigtop_core::snooze::Snoozes::persistent(path);
    }
    let mut reload = Reload {
        watcher: config_path.map(ConfigWatcher::new),
        config,
        host_specs,
        interval_override,
        colors_override,
        demo,
    };

    // try_init installs a panic hook that restores the terminal; mouse
    // capture is ours to undo, also when panicking.
    let mut terminal = ratatui::try_init().context("cannot set up the terminal")?;
    execute!(stdout(), EnableMouseCapture)?;
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture);
        previous_hook(info);
    }));

    let result = event_loop(
        &mut terminal,
        &mut hosts,
        &mut screen,
        &mut widgets,
        &mut reload,
    );
    let _ = execute!(stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}

/// Tells what widgets noticed: a notification of the terminal (OSC 9: iTerm2,
/// kitty, WezTerm, Ghostty...; others ignore it) and the bell, which also
/// reach the user's side of an SSH connection.
fn announce(announcements: &[rigtop_core::widget::Announcement]) {
    use std::io::Write;
    if announcements.is_empty() {
        return;
    }
    let mut out = stdout();
    // Nothing to do about a terminal that is gone; drawing will notice.
    let _ = out
        .write_all(terminal_message(announcements).as_bytes())
        .and_then(|()| out.flush());
}

/// The control sequences for `announcements`, whose texts are plain already.
fn terminal_message(announcements: &[rigtop_core::widget::Announcement]) -> String {
    let mut message: String = announcements
        .iter()
        .filter(|a| a.notify)
        // Not the title first: some terminals take a number there for
        // another command.
        .map(|a| format!("\x1b]9;rigtop: {}: {}\x1b\\", a.title, a.text))
        .collect();
    if announcements.iter().any(|a| a.sound.is_some()) {
        message.push('\x07');
    }
    message
}

/// Screen-level state above the per-host apps.
struct Screen {
    view: View,
    /// Whether the overview has a box for this machine.
    include_local: bool,
    /// Processes per overview box (and sent by hosts not shown in detail).
    processes: usize,
    /// Clickable tab regions from the last frame.
    tabs: Vec<(Rect, View)>,
    quit: bool,
    /// Whether the widget column is shown (`w`).
    show_widgets: bool,
    /// Every host's alerts as they came and went (`a`).
    alert_log: AlertLogView,
    /// Updating rigtop here (`U`) or on a remote host (`u`).
    update: Option<UpdateWindow>,
    releases: Releases,
    /// Whether the panel menu (`v`) is open.
    panels_menu: bool,
    /// Whether the help (`?`) is open.
    help: bool,
    /// A message for the overview, which belongs to no host (each host's
    /// view has its own).
    status: Option<(String, Instant)>,
    /// What is wrong with the configuration file, until it is fixed.
    config_error: Option<String>,
}

impl Screen {
    fn set_status(&mut self, message: String) {
        self.status = Some((message, Instant::now()));
    }

    /// The overview's message, if still fresh.
    fn status(&self) -> Option<&str> {
        self.status
            .as_ref()
            .filter(|(_, at)| at.elapsed() < STATUS_TTL)
            .map(|(message, _)| message.as_str())
    }

    /// Shows a message where the user is looking.
    fn say(&mut self, hosts: &mut [HostTui], message: String) {
        match self.view {
            View::Host(index) => hosts[index].app.set_status(message),
            View::Overview => self.set_status(message),
        }
    }

    /// Views in tab order: the overview, then each host.
    fn step(&mut self, hosts: usize, forward: bool) {
        let count = hosts + 1;
        let position = match self.view {
            View::Overview => 0,
            View::Host(i) => i + 1,
        };
        let next = if forward {
            (position + 1) % count
        } else {
            (position + count - 1) % count
        };
        self.view = if next == 0 {
            View::Overview
        } else {
            View::Host(next - 1)
        };
    }

    /// Handles keys that switch views. Returns true when the key was used.
    fn handle_key(&mut self, key: KeyEvent, hosts: usize) -> bool {
        match key.code {
            KeyCode::Tab => self.step(hosts, true),
            KeyCode::BackTab => self.step(hosts, false),
            KeyCode::Char('0') => self.view = View::Overview,
            KeyCode::Char(c @ '1'..='9') => {
                let index = c as usize - '1' as usize;
                if index < hosts {
                    self.view = View::Host(index);
                }
            }
            KeyCode::Char('l') if self.view == View::Overview => {
                self.include_local = !self.include_local
            }
            KeyCode::Char('q') if self.view == View::Overview => self.quit = true,
            _ => return false,
        }
        true
    }
}

fn event_loop(
    terminal: &mut ratatui::DefaultTerminal,
    hosts: &mut Vec<HostTui>,
    screen: &mut Screen,
    widgets: &mut Vec<Widget>,
    reload: &mut Reload,
) -> Result<()> {
    let mut dirty = true;
    let mut status_visible = false;
    let mut drawn_second = 0;
    while !screen.quit {
        if let Some(result) = reload.watcher.as_mut().and_then(ConfigWatcher::poll) {
            match result {
                Ok(config) => {
                    screen.config_error = None;
                    apply_config(config, reload, hosts, screen, widgets);
                }
                Err(err) => {
                    screen.config_error =
                        Some(format!("configuration not applied: {}", err.brief()));
                }
            }
            dirty = true;
        }
        if finish_update(screen, hosts) {
            dirty = true;
        }
        let release_note = screen.releases.note();
        let multi = hosts.len() > 1;
        for host in hosts.iter_mut() {
            let mut received = false;
            while let Some(event) = host.worker.try_recv() {
                host.apply(event);
                received = true;
            }
            if received {
                if screen.alert_log.record(host) > 0 {
                    // The terminal's bell: a beep, or a mark on its tab.
                    use std::io::Write;
                    let mut out = stdout();
                    let _ = out.write_all(b"\x07").and_then(|()| out.flush());
                }
                dirty = true;
            }
        }
        announce(
            &widgets
                .iter()
                .flat_map(Widget::take_announcements)
                .collect::<Vec<_>>(),
        );
        screen.alert_log.refresh(hosts);
        // With one host there is no tab bar; its CPU box shows new alerts.
        let unread = screen.alert_log.log.unread();
        if !multi {
            hosts[0].app.alerts_unread = Some(unread);
        }
        for host in hosts.iter_mut() {
            if host.app.release_note != release_note {
                host.app.release_note = release_note.clone();
                dirty = true;
            }
        }
        // Keep the clock ticking even with long polling intervals.
        let second = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if second != drawn_second {
            drawn_second = second;
            dirty = true;
        }
        // Redraw once more when a status message expires.
        let active_status = match screen.view {
            View::Host(i) => hosts[i].app.status().is_some(),
            View::Overview => screen.status().is_some(),
        };
        if status_visible != active_status {
            status_visible = active_status;
            dirty = true;
        }
        if dirty {
            terminal.draw(|frame| {
                let area = widget_column(frame, frame.area(), screen, widgets);
                let body = if multi {
                    let [bar, body] =
                        Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
                    screen.tabs = overview::draw_tabs(
                        frame,
                        bar,
                        hosts,
                        screen.view,
                        unread,
                        release_note.as_deref(),
                    );
                    body
                } else {
                    area
                };
                let body = match &screen.config_error {
                    Some(error) => config_error_area(frame, body, error),
                    None => body,
                };
                match screen.view {
                    View::Overview => {
                        overview::draw_overview(
                            frame,
                            body,
                            hosts,
                            screen.include_local,
                            screen.processes,
                        );
                        if let Some(status) = screen.status() {
                            ui::draw_message(frame, body, status);
                        }
                    }
                    View::Host(i) => ui::draw_in(frame, &mut hosts[i].app, body),
                }
                if screen.alert_log.open {
                    screen.alert_log.draw(frame, body);
                }
                if screen.panels_menu {
                    let hidden = &reload.config.tui.hidden_panels;
                    // The widget column is listed only when there are widgets.
                    let widgets = (!widgets.is_empty()).then_some(screen.show_widgets);
                    ui::draw_panels_menu(frame, body, hidden, widgets);
                }
                if let Some(window) = &screen.update {
                    window.draw(frame, body);
                }
                if screen.help {
                    let context = ui::HelpContext {
                        overview: screen.view == View::Overview,
                        multi,
                        widgets: !widgets.is_empty(),
                    };
                    ui::draw_help(frame, body, context);
                }
                if reload.config.appearance.palette == Palette::Colorblind {
                    palette::to_colorblind_safe(frame.buffer_mut());
                }
                if reload.colors() == Colors::Palette256 {
                    palette::to_256(frame.buffer_mut());
                }
            })?;
            dirty = false;
        }
        if event::poll(INPUT_POLL)? {
            match event::read()? {
                TermEvent::Key(key) if key.kind != KeyEventKind::Release => {
                    handle_key(key, hosts, screen, reload, multi, !widgets.is_empty());
                    dirty = true;
                }
                TermEvent::Mouse(mouse) => {
                    handle_mouse(mouse, hosts, screen, reload);
                    dirty = true;
                }
                TermEvent::Resize(..) => dirty = true,
                _ => {}
            }
        }
        if let View::Host(i) = screen.view
            && hosts[i].app.should_quit
        {
            screen.quit = true;
        }
        // The host shown in detail sends every process; the others only
        // what an overview box lists.
        for (index, host) in hosts.iter_mut().enumerate() {
            let limit = if screen.view == View::Host(index) {
                None
            } else {
                Some(screen.processes)
            };
            if host.sent_limit != Some(limit) {
                host.worker.send(Command::SetProcessLimit(limit));
                host.sent_limit = Some(limit);
            }
            let pids = host.app.exit_watch.pids();
            if host.sent_watch.as_ref() != Some(&pids) {
                host.worker.send(Command::WatchProcesses(pids.clone()));
                host.sent_watch = Some(pids);
            }
            let lookup = host.app.config.network.public_ip_lookup();
            if host.sent_public_ip.as_ref() != Some(&lookup) {
                host.worker.send(Command::SetPublicIp(lookup.clone()));
                host.sent_public_ip = Some(lookup);
            }
        }
    }
    Ok(())
}

/// Writes what is wrong with the configuration file under `area`, where it
/// stays until the file is fixed; returns what is left of `area`.
fn config_error_area(frame: &mut ratatui::Frame, area: Rect, error: &str) -> Rect {
    let lines = ui::message_lines(error, area.width).len() as u16;
    let lines = lines.min((area.height / 3).max(1));
    let [body, rest] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(lines)]).areas(area);
    ui::draw_message(frame, rest, error);
    body
}

/// Applies an edited configuration: host names, sensor names, alert
/// thresholds and the overview take effect at once; hosts added to or
/// removed from `[[hosts]]` start or stop (the others keep their connection
/// and history); widgets and this machine's collector restart when their
/// settings changed.
fn apply_config(
    config: Config,
    reload: &mut Reload,
    hosts: &mut Vec<HostTui>,
    screen: &mut Screen,
    widgets: &mut Vec<Widget>,
) {
    let specs = (reload.host_specs)(&config);
    if specs.is_empty() {
        return;
    }
    let old = std::mem::replace(&mut reload.config, config);
    let interval = reload.interval();
    let config = &reload.config;
    // An edited interval applies to every host, also where `+` or `-` had
    // changed it; other edits leave those alone.
    let interval_changed =
        reload.interval_override.is_none() && old.sampling.poll_interval() != interval;

    let shown = match screen.view {
        View::Host(index) => hosts.get(index).map(|h| h.spec.name.clone()),
        View::Overview => None,
    };
    let names: Vec<String> = hosts.iter().map(|h| h.spec.name.clone()).collect();
    let mut previous = std::mem::take(hosts);
    for spec in specs {
        match previous
            .iter()
            .position(|h| h.spec.name == spec.name && h.spec.kind == spec.kind)
        {
            Some(position) => {
                let mut host = previous.swap_remove(position);
                host.spec = spec;
                hosts.push(host);
            }
            None => hosts.push(HostTui::start(spec, config, interval)),
        }
    }
    let mut stopped: Vec<Worker> = previous.into_iter().map(|h| h.worker).collect();
    // The update window knows its hosts by index: `y` must not update another.
    screen.update = screen.update.take().and_then(|window| {
        window.moved(|index| {
            let name = names.get(index)?;
            hosts.iter().position(|h| h.spec.name == *name)
        })
    });
    // This machine's collector reads these settings when it starts.
    if old.smart != config.smart
        || old.btrfs != config.btrfs
        || old.lhm != config.lhm
        || old.ups != config.ups
        || old.gpu.nvapi != config.gpu.nvapi
    {
        for host in hosts.iter_mut().filter(|h| h.spec.is_local()) {
            let worker = spawn_worker(&host.spec, config, host.app.interval);
            stopped.push(std::mem::replace(&mut host.worker, worker));
            host.sent_limit = None;
            host.sent_watch = None;
            host.sent_public_ip = None;
        }
    }
    stop_workers(stopped);
    for host in hosts.iter_mut() {
        if interval_changed && host.app.interval != interval {
            host.app.interval = interval;
            host.worker.send(Command::SetInterval(interval));
        }
        host.app.config = config.clone();
        host.app.config.alerts = host.spec.alerts.clone();
        host.app.set_status("configuration reloaded".to_owned());
    }
    screen.set_status("configuration reloaded".to_owned());
    if old.widgets != config.widgets {
        *widgets = start_widgets(&config.widgets, || {});
    }
    if old.updates != config.updates {
        let exe = screen.releases.exe.take();
        let installed = screen.releases.installed.take();
        screen.releases = Releases::new(&release_checks(config, reload.demo), exe);
        screen.releases.installed = installed;
    }
    if old.network.show_addresses != config.network.show_addresses {
        for host in hosts.iter_mut() {
            host.app.show_addresses = config.network.show_addresses;
        }
    }
    // The process table as the file now says, if that was edited.
    if old.tui.process_view() != config.tui.process_view() {
        let view = config.tui.process_view();
        for host in hosts.iter_mut() {
            host.app.set_process_view(view);
        }
    }
    if old.tui.show_widgets != config.tui.show_widgets {
        screen.show_widgets = config.tui.show_widgets;
    }
    if old.overview.include_local != config.overview.include_local {
        screen.include_local = config.overview.include_local;
    }
    screen.processes = config.overview.processes;

    // Stay on the same host if it is still there.
    let position = shown.and_then(|name| hosts.iter().position(|h| h.spec.name == name));
    screen.view = match position {
        Some(index) => View::Host(index),
        None if hosts.len() > 1 => View::Overview,
        None => View::Host(0),
    };
}

/// Shows or hides a box of the host view on every host, and keeps the
/// choice in the configuration file (`[tui] hidden_panels`).
fn toggle_panel(
    section: OverviewSection,
    screen: &mut Screen,
    hosts: &mut [HostTui],
    reload: &mut Reload,
) {
    let hidden = &mut reload.config.tui.hidden_panels;
    if let Some(position) = hidden.iter().position(|s| *s == section) {
        hidden.remove(position);
    } else {
        hidden.push(section);
    }
    save_tui(screen, hosts, reload);
}

/// Shows or hides the widget column, and keeps the choice in the
/// configuration file (`[tui] show_widgets`).
fn toggle_widgets(screen: &mut Screen, hosts: &mut [HostTui], reload: &mut Reload) {
    screen.show_widgets = !screen.show_widgets;
    reload.config.tui.show_widgets = screen.show_widgets;
    save_tui(screen, hosts, reload);
}

/// Hands `[tui]` of `reload.config` to every host and writes it to the
/// configuration file.
fn save_tui(screen: &mut Screen, hosts: &mut [HostTui], reload: &mut Reload) {
    for host in hosts.iter_mut() {
        host.app.config.tui = reload.config.tui.clone();
    }
    if let Some(watcher) = &mut reload.watcher {
        if let Err(err) = Config::save_tui(watcher.path(), &reload.config.tui) {
            screen.say(hosts, format!("view settings not saved: {err}"));
        }
        // Our own write, not an edit to apply.
        watcher.mark_seen();
    }
}

/// Opens the update window for the host at `index`, or says why it does
/// not apply.
fn ask_update(screen: &mut Screen, host: &mut HostTui, index: usize) {
    let (agent_version, os) = host
        .app
        .snapshot
        .as_ref()
        .map(|s| (s.host.rigtop_version.clone(), s.host.os.clone()))
        .unwrap_or_default();
    if !matches!(host.spec.kind, HostKind::Remote(_)) {
        host.app
            .set_status("u updates rigtop on remote hosts".to_owned());
    } else if host.app.snapshot.is_none() {
        host.app
            .set_status(format!("not connected to {} yet", host.spec.name));
    } else if !rigtop_core::update::version_at_least(&agent_version, "0.0.0") {
        // Not a version, or none.
        host.app.set_status(format!(
            "{} does not say which version of rigtop it runs",
            host.spec.name
        ));
    } else if !rigtop_core::update::agent_is_older(&agent_version) {
        host.app.set_status(format!(
            "{} already runs rigtop {} or newer",
            host.spec.name,
            rigtop_core::update::target_version()
        ));
    } else if let Some(reason) = rigtop_core::update::unsupported_reason(&os) {
        host.app.set_status(reason);
    } else {
        screen.update = Some(UpdateWindow::Confirm {
            target: Target::Host(index),
            text: rigtop_core::update::describe(&host.spec.name, &agent_version),
        });
    }
}

/// Opens the window for updating this machine's copy to a new release, or
/// says why it does not apply.
fn ask_self_update(screen: &mut Screen, hosts: &mut [HostTui]) {
    let available = screen.releases.available();
    if let Some(version) = &screen.releases.installed {
        let message = format!("quit and start rigtop again to use {version}");
        screen.say(hosts, message);
    } else if screen.releases.checker.is_none() {
        let message = "update checks are off ([updates] check = false)";
        screen.say(hosts, message.to_owned());
    } else if let Some(version) = available {
        match rigtop_core::update::self_update_unsupported() {
            Some(reason) => screen.say(hosts, reason),
            None => {
                screen.update = Some(UpdateWindow::Confirm {
                    text: rigtop_core::update::describe_self(&version),
                    target: Target::Local { version },
                })
            }
        }
    } else {
        let message = format!(
            "no newer release seen than rigtop {}",
            rigtop_core::update::target_version()
        );
        screen.say(hosts, message);
    }
}

/// Asks whether to update every remote host that runs an older rigtop and
/// can be updated from here, or says that none needs it.
fn ask_update_all(screen: &mut Screen, hosts: &[HostTui]) {
    let mut indexes = Vec::new();
    let mut names = Vec::new();
    for (index, host) in hosts.iter().enumerate() {
        let Some(snapshot) = &host.app.snapshot else {
            continue;
        };
        if matches!(host.spec.kind, HostKind::Remote(_))
            && rigtop_core::update::updatable(&snapshot.host.rigtop_version, &snapshot.host.os)
        {
            indexes.push(index);
            names.push((host.spec.name.clone(), snapshot.host.rigtop_version.clone()));
        }
    }
    if indexes.is_empty() {
        screen.set_status(format!(
            "no remote host runs a rigtop older than {} (Windows ones update with Scoop)",
            rigtop_core::update::target_version()
        ));
        return;
    }
    screen.update = Some(UpdateWindow::Confirm {
        text: rigtop_core::update::describe_many(&names),
        target: Target::Hosts(indexes),
    });
}

/// Starts the confirmed update of `target`.
fn start_update(hosts: &[HostTui], releases: &Releases, target: Target) -> Option<UpdateWindow> {
    if let Target::Hosts(indexes) = &target {
        let jobs = indexes
            .iter()
            .filter_map(|&index| {
                let host = hosts.get(index)?;
                let HostKind::Remote(remote) = &host.spec.kind else {
                    return None;
                };
                Some(HostJob {
                    index,
                    name: host.spec.name.clone(),
                    job: UpdateJob::start(remote),
                    result: None,
                })
            })
            .collect();
        return Some(UpdateWindow::Many { jobs });
    }
    let (name, job) = match &target {
        Target::Host(index) => {
            let host = hosts.get(*index)?;
            let HostKind::Remote(remote) = &host.spec.kind else {
                return None;
            };
            (host.spec.name.clone(), UpdateJob::start(remote))
        }
        Target::Hosts(_) => unreachable!("started above"),
        Target::Local { version } => {
            let Some(exe) = &releases.exe else {
                return Some(UpdateWindow::Done {
                    target,
                    result: Err("the running program was not found".to_owned()),
                });
            };
            (
                "this machine".to_owned(),
                UpdateJob::start_self(version, exe),
            )
        }
    };
    Some(UpdateWindow::Running { target, name, job })
}

/// Shows the outcome of a finished update. After a successful one, a remote
/// host reconnects so that the new agent runs, and this machine's title
/// asks for a restart. Returns whether anything changed.
fn finish_update(screen: &mut Screen, hosts: &mut [HostTui]) -> bool {
    if let Some(UpdateWindow::Many { jobs }) = &mut screen.update {
        let mut changed = false;
        for job in jobs.iter_mut().filter(|j| j.result.is_none()) {
            if let Some(result) = job.job.poll() {
                if result.is_ok() {
                    reconnect(hosts, job.index);
                }
                job.result = Some(result);
                changed = true;
            }
        }
        return changed;
    }
    let Some(UpdateWindow::Running { target, job, .. }) = &screen.update else {
        return false;
    };
    let Some(result) = job.poll() else {
        return false;
    };
    let target = target.clone();
    if result.is_ok() {
        match &target {
            Target::Host(index) => reconnect(hosts, *index),
            Target::Local { version } => screen.releases.installed = Some(version.clone()),
            Target::Hosts(_) => {}
        }
    }
    screen.update = Some(UpdateWindow::Done { target, result });
    true
}

/// Starts the host at `index` over, so that its updated agent runs.
fn reconnect(hosts: &mut [HostTui], index: usize) {
    if let Some(entry) = hosts.get_mut(index) {
        let worker = spawn_worker(&entry.spec, &entry.app.config, entry.app.interval);
        stop_workers(vec![std::mem::replace(&mut entry.worker, worker)]);
        entry.sent_limit = None;
        entry.sent_watch = None;
        entry.sent_public_ip = None;
    }
}

/// Draws the widget column on the right when there are widgets, they are
/// not hidden and the terminal is wide enough; returns the rest of `area`.
fn widget_column(
    frame: &mut ratatui::Frame,
    area: Rect,
    screen: &Screen,
    widgets: &[Widget],
) -> Rect {
    if widgets.is_empty() || !screen.show_widgets || area.width < widget_panel::MIN_TERMINAL_WIDTH {
        return area;
    }
    let [main, side] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(widget_panel::WIDTH)])
            .areas(area);
    widget_panel::draw(frame, side, widgets);
    main
}

/// Routes a mouse event: to the window that is open, which keeps it from
/// what is behind, else to the tab bar or the host shown.
fn handle_mouse(
    mouse: MouseEvent,
    hosts: &mut [HostTui],
    screen: &mut Screen,
    reload: &mut Reload,
) {
    let clicked = mouse.kind == MouseEventKind::Down(MouseButton::Left);
    if screen.help {
        screen.help = !clicked;
        return;
    }
    if screen.panels_menu {
        return;
    }
    if screen.alert_log.open {
        match mouse.kind {
            MouseEventKind::ScrollDown => screen.alert_log.wheel(true),
            MouseEventKind::ScrollUp => screen.alert_log.wheel(false),
            _ => {}
        }
        return;
    }
    let confirming = matches!(screen.view, View::Host(i) if hosts.get(i).is_some_and(|h| h.app.confirm.is_some()));
    if screen.update.is_some() || confirming {
        return;
    }
    let position = Position::new(mouse.column, mouse.row);
    let tab = screen.tabs.iter().find(|(rect, _)| rect.contains(position));
    if let Some((_, view)) = tab.filter(|_| clicked) {
        screen.view = *view;
    } else if let View::Host(i) = screen.view {
        hosts[i].app.handle_mouse(mouse);
        keep_process_view(i, screen, hosts, reload);
    }
}

/// Routes a key: view switching first (unless the active host is typing a
/// filter or confirming a signal), then the active host's own keys.
fn handle_key(
    key: KeyEvent,
    hosts: &mut [HostTui],
    screen: &mut Screen,
    reload: &mut Reload,
    multi: bool,
    has_widgets: bool,
) {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        screen.quit = true;
        return;
    }
    if screen.help {
        screen.help = false;
        return;
    }
    if is_chord(&key) {
        // No key of ours; they edit the filter while one is typed.
        if let View::Host(i) = screen.view
            && hosts[i].app.editing_filter
        {
            hosts[i].app.handle_key(key);
        }
        return;
    }
    if screen.panels_menu {
        match key.code {
            KeyCode::Char('w') if has_widgets => toggle_widgets(screen, hosts, reload),
            KeyCode::Char(c) => match ui::PANEL_KEYS.iter().find(|(k, _)| *k == c) {
                Some((_, section)) => toggle_panel(*section, screen, hosts, reload),
                None => screen.panels_menu = false,
            },
            _ => screen.panels_menu = false,
        }
        return;
    }
    if screen.alert_log.open {
        screen.alert_log.handle_key(key);
        return;
    }
    if let Some(window) = screen.update.take() {
        screen.update = match window {
            UpdateWindow::Confirm { target, .. } if key.code == KeyCode::Char('y') => {
                start_update(hosts, &screen.releases, target)
            }
            // Runs on; the outcome shows when it is done.
            running @ UpdateWindow::Running { .. } => Some(running),
            UpdateWindow::Many { jobs } if jobs.iter().any(|j| j.result.is_none()) => {
                Some(UpdateWindow::Many { jobs })
            }
            _ => None,
        };
        return;
    }
    let busy = match screen.view {
        View::Host(i) => hosts[i].app.editing_filter || hosts[i].app.confirm.is_some(),
        View::Overview => false,
    };
    if !busy && matches!(key.code, KeyCode::Char('?') | KeyCode::F(1)) {
        screen.help = true;
        return;
    }
    if !busy && key.code == KeyCode::Char('v') {
        screen.panels_menu = true;
        return;
    }
    if !busy && key.code == KeyCode::Char('a') {
        screen.alert_log.show();
        return;
    }
    if !busy && key.code == KeyCode::Char('u') {
        match screen.view {
            View::Host(i) => ask_update(screen, &mut hosts[i], i),
            View::Overview => ask_update_all(screen, hosts),
        }
        return;
    }
    if !busy && key.code == KeyCode::Char('U') {
        ask_self_update(screen, hosts);
        return;
    }
    if has_widgets && !busy && key.code == KeyCode::Char('w') {
        toggle_widgets(screen, hosts, reload);
        return;
    }
    if multi && !busy && screen.handle_key(key, hosts.len()) {
        return;
    }
    if let View::Host(i) = screen.view {
        if let Some(command) = hosts[i].app.handle_key(key) {
            hosts[i].worker.send(command);
        }
        // Every host's graphs cover the same time, like in the GUI, and
        // shows or hides its addresses alike.
        let (span, addresses) = (hosts[i].app.graph_span, hosts[i].app.show_addresses);
        for host in hosts.iter_mut() {
            host.app.graph_span = span;
            host.app.show_addresses = addresses;
        }
        keep_process_view(i, screen, hosts, reload);
    }
}

/// After a key or a click on the host at `index`: a change to how its
/// process table is sorted or what it shows goes to every host and to the
/// configuration file (`[tui]`), so that the next start keeps it.
fn keep_process_view(
    index: usize,
    screen: &mut Screen,
    hosts: &mut [HostTui],
    reload: &mut Reload,
) {
    let view = hosts[index].app.process_view();
    if view == reload.config.tui.process_view() {
        return;
    }
    reload.config.tui.set_process_view(view);
    for host in hosts.iter_mut() {
        host.app.set_process_view(view);
    }
    save_tui(screen, hosts, reload);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announcements_go_to_the_terminal() {
        let announcement = |notify, sound: bool| rigtop_core::widget::Announcement {
            title: "rigtop · 7a".to_owned(),
            text: "your turn".to_owned(),
            notify,
            sound: sound.then_some(rigtop_core::config::Sound::Standard),
        };
        assert_eq!(
            terminal_message(&[announcement(true, true), announcement(true, true)]),
            "\x1b]9;rigtop: rigtop · 7a: your turn\x1b\\\x1b]9;rigtop: rigtop · 7a: your turn\x1b\\\x07"
        );
        assert_eq!(terminal_message(&[announcement(false, true)]), "\x07");
    }

    fn screen() -> Screen {
        Screen {
            view: View::Overview,
            include_local: true,
            processes: 10,
            tabs: Vec::new(),
            quit: false,
            show_widgets: true,
            alert_log: AlertLogView::default(),
            update: None,
            releases: Releases::new(
                &UpdatesConfig {
                    check: false,
                    ..Default::default()
                },
                None,
            ),
            panels_menu: false,
            help: false,
            status: None,
            config_error: None,
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn tab_and_digits_switch_views() {
        let mut screen = screen();
        assert!(screen.handle_key(key(KeyCode::Tab), 2));
        assert_eq!(screen.view, View::Host(0));
        screen.handle_key(key(KeyCode::Tab), 2);
        screen.handle_key(key(KeyCode::Tab), 2);
        assert_eq!(screen.view, View::Overview, "wraps around");
        screen.handle_key(key(KeyCode::BackTab), 2);
        assert_eq!(screen.view, View::Host(1));
        screen.handle_key(key(KeyCode::Char('1')), 2);
        assert_eq!(screen.view, View::Host(0));
        // Digits beyond the host count do nothing.
        screen.handle_key(key(KeyCode::Char('5')), 2);
        assert_eq!(screen.view, View::Host(0));
        screen.handle_key(key(KeyCode::Char('0')), 2);
        assert_eq!(screen.view, View::Overview);
    }

    #[test]
    fn the_demo_does_not_look_for_releases() {
        let config = Config::default();
        assert!(release_checks(&config, false).check);
        assert!(!release_checks(&config, true).check);
    }

    #[test]
    fn help_opens_with_question_mark_and_any_key_closes_it() {
        let mut screen = screen();
        let mut reload = Reload {
            watcher: None,
            config: Config::default(),
            host_specs: Box::new(|_| Vec::new()),
            interval_override: None,
            colors_override: None,
            demo: false,
        };
        let mut press = |screen: &mut Screen, code| {
            handle_key(key(code), &mut [], screen, &mut reload, true, false);
        };
        press(&mut screen, KeyCode::Char('?'));
        assert!(screen.help);
        // The key that closes the help does nothing else.
        press(&mut screen, KeyCode::Char('q'));
        assert!(!screen.help && !screen.quit);
        press(&mut screen, KeyCode::F(1));
        assert!(screen.help);
        press(&mut screen, KeyCode::Esc);
        assert!(!screen.help);
    }

    fn reload() -> Reload {
        Reload {
            watcher: None,
            config: Config::default(),
            host_specs: Box::new(|_| Vec::new()),
            interval_override: None,
            colors_override: None,
            demo: false,
        }
    }

    /// A host of this kind, with a sample of two processes unless remote.
    fn host(kind: HostKind) -> HostTui {
        use rigtop_core::snapshot::{ProcessInfo, Snapshot};
        let remote = matches!(kind, HostKind::Remote(_));
        let spec = HostSpec {
            name: "nas".to_owned(),
            kind,
            sections: Vec::new(),
            alerts: Default::default(),
        };
        let mut host = HostTui::start(spec, &Config::default(), Duration::from_secs(60));
        if !remote {
            let process = |pid| ProcessInfo {
                pid,
                name: format!("p{pid}"),
                ..Default::default()
            };
            host.apply(Event::Snapshot(Box::new(Snapshot {
                processes: vec![process(10), process(11)],
                ..Default::default()
            })));
        }
        host
    }

    fn demo_host() -> HostTui {
        host(HostKind::Demo(rigtop_core::demo::DemoHost::Nas))
    }

    #[test]
    fn the_overview_answers_its_keys() {
        let mut screen = screen();
        let mut hosts = vec![demo_host(), demo_host()];
        let mut reload = reload();
        for (c, expected) in [('u', "no remote host"), ('U', "update checks are off")] {
            let pressed = key(KeyCode::Char(c));
            handle_key(pressed, &mut hosts, &mut screen, &mut reload, true, false);
            let status = screen.status().unwrap_or_default();
            assert!(status.contains(expected), "{c}: {status}");
        }
        // In a host's view, the host's own line has it.
        screen.view = View::Host(1);
        screen.status = None;
        let pressed = key(KeyCode::Char('U'));
        handle_key(pressed, &mut hosts, &mut screen, &mut reload, true, false);
        assert!(hosts[1].app.status().is_some() && screen.status().is_none());
    }

    #[test]
    fn a_configuration_mistake_keeps_its_place_on_the_screen() {
        use ratatui::{Terminal, backend::TestBackend};
        let error = "configuration not applied: line 2: unknown field `srot`, expected one of \
                     `hidden_panels`, `sort` (/home/alice/.config/rigtop/config.toml)";
        for (width, height) in [(80, 23), (36, 23), (10, 3), (1, 1)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            let mut body = Rect::default();
            terminal
                .draw(|f| body = config_error_area(f, f.area(), error))
                .unwrap();
            assert!(body.height < height && body.height + 4 >= height);
            if height > 3 {
                let text = terminal.backend().to_string();
                assert!(text.contains("unknown field `srot`"), "{text}");
            }
        }
    }

    #[test]
    fn clicks_stay_in_the_window_that_is_open() {
        let mut screen = screen();
        let mut hosts = vec![demo_host(), demo_host()];
        let mut reload = reload();
        screen.view = View::Host(1);
        screen.tabs = vec![(Rect::new(0, 0, 10, 1), View::Overview)];
        let mut mouse = |screen: &mut Screen, hosts: &mut [HostTui], kind| {
            let event = MouseEvent {
                kind,
                column: 2,
                row: 0,
                modifiers: KeyModifiers::NONE,
            };
            handle_mouse(event, hosts, screen, &mut reload);
        };
        let click = MouseEventKind::Down(MouseButton::Left);

        // The help closes, and nothing else happens.
        screen.help = true;
        mouse(&mut screen, &mut hosts, MouseEventKind::Moved);
        assert!(screen.help);
        mouse(&mut screen, &mut hosts, click);
        assert!(!screen.help);
        assert_eq!(screen.view, View::Host(1));
        screen.panels_menu = true;
        mouse(&mut screen, &mut hosts, click);
        assert_eq!(screen.view, View::Host(1));
        screen.panels_menu = false;
        screen.alert_log.show();
        mouse(&mut screen, &mut hosts, click);
        mouse(&mut screen, &mut hosts, MouseEventKind::ScrollDown);
        assert_eq!(screen.view, View::Host(1));
        assert!(screen.alert_log.open);
        screen.alert_log.open = false;
        // A question about a process, too.
        hosts[1].app.selected_pid = Some(10);
        hosts[1].app.handle_key(key(KeyCode::Char('k')));
        mouse(&mut screen, &mut hosts, click);
        assert_eq!(screen.view, View::Host(1));
        hosts[1].app.confirm = None;
        mouse(&mut screen, &mut hosts, click);
        assert_eq!(screen.view, View::Overview);
    }

    #[test]
    fn letters_with_ctrl_open_nothing() {
        let mut screen = screen();
        let mut hosts = vec![demo_host(), demo_host()];
        let mut reload = reload();
        screen.view = View::Host(0);
        let mut press = |screen: &mut Screen, hosts: &mut [HostTui], c, modifiers| {
            let key = KeyEvent::new(KeyCode::Char(c), modifiers);
            handle_key(key, hosts, screen, &mut reload, true, false);
        };
        for c in ['a', 'v', 'u', 'U', '?', '0', 'q'] {
            press(&mut screen, &mut hosts, c, KeyModifiers::CONTROL);
            assert!(!screen.alert_log.open && !screen.panels_menu && !screen.help);
            assert!(hosts[0].app.status().is_none() && !hosts[0].app.should_quit);
            assert_eq!(screen.view, View::Host(0), "{c}");
        }
        // While a filter is typed they reach it.
        for c in ['/', 'a', 'b'] {
            press(&mut screen, &mut hosts, c, KeyModifiers::NONE);
        }
        assert_eq!(hosts[0].app.filter, "ab");
        press(&mut screen, &mut hosts, 'u', KeyModifiers::CONTROL);
        assert_eq!(hosts[0].app.filter, "");
    }

    #[test]
    fn an_unknown_agent_version_is_not_called_current() {
        use rigtop_core::remote::RemoteTarget;
        use rigtop_core::snapshot::{HostInfo, Snapshot};
        // Never connects: there is no such program.
        let target = RemoteTarget {
            name: "nas".to_owned(),
            program: "/nonexistent/rigtop-test".to_owned(),
            args: Vec::new(),
            fallback_args: Vec::new(),
            windows_fallback_args: Vec::new(),
        };
        let mut nas = host(HostKind::Remote(target));
        let mut screen = screen();
        ask_update(&mut screen, &mut nas, 0);
        assert_eq!(nas.app.status(), Some("not connected to nas yet"));
        let mut answer = |version: &str| {
            nas.apply(Event::Snapshot(Box::new(Snapshot {
                host: HostInfo {
                    rigtop_version: version.to_owned(),
                    ..Default::default()
                },
                ..Default::default()
            })));
            ask_update(&mut screen, &mut nas, 0);
            nas.app.status().unwrap_or_default().to_owned()
        };
        assert!(answer("").contains("does not say which version"));
        assert!(answer(rigtop_core::update::target_version()).contains("already runs"));
    }

    #[test]
    fn connection_errors_leave_out_what_the_screen_says() {
        let error = "source disconnected: nas: ssh: No route to host (retrying in 3s)";
        assert_eq!(
            connection_reason("nas", error),
            "ssh: No route to host (retrying in 3s)"
        );
        assert_eq!(connection_reason("nas", "nasty"), "nasty");
    }

    #[test]
    fn an_update_question_follows_its_host_through_a_reload() {
        use rigtop_core::demo::DemoHost;

        let spec = |name: &str| HostSpec {
            name: name.to_owned(),
            kind: HostKind::Demo(DemoHost::Nas),
            sections: Vec::new(),
            alerts: Default::default(),
        };
        let config = Config::default();
        let second = Duration::from_secs(1);
        let mut hosts: Vec<HostTui> = ["local", "gone", "nas"]
            .map(|name| HostTui::start(spec(name), &config, second))
            .into();
        let mut reload = Reload {
            watcher: None,
            config: config.clone(),
            host_specs: Box::new(move |_| vec![spec("local"), spec("nas")]),
            interval_override: None,
            colors_override: None,
            demo: true,
        };
        let ask = |index| {
            Some(UpdateWindow::Confirm {
                target: Target::Host(index),
                text: String::new(),
            })
        };
        let mut screen = screen();
        screen.update = ask(2);
        apply_config(
            config.clone(),
            &mut reload,
            &mut hosts,
            &mut screen,
            &mut Vec::new(),
        );
        let Some(UpdateWindow::Confirm { target, .. }) = &screen.update else {
            panic!("the question stays");
        };
        assert_eq!(*target, Target::Host(1), "still nas");

        // The host asked about is gone, and so is the question.
        reload.host_specs = Box::new(move |_| vec![spec("local")]);
        apply_config(
            config,
            &mut reload,
            &mut hosts,
            &mut screen,
            &mut Vec::new(),
        );
        assert!(screen.update.is_none());
    }

    #[test]
    fn overview_keys_toggle_local_and_quit() {
        let mut screen = screen();
        screen.handle_key(key(KeyCode::Char('l')), 2);
        assert!(!screen.include_local);
        // In a host view, "l" and "q" belong to the host's own keys.
        screen.view = View::Host(0);
        assert!(!screen.handle_key(key(KeyCode::Char('q')), 2));
        screen.view = View::Overview;
        screen.handle_key(key(KeyCode::Char('q')), 2);
        assert!(screen.quit);
    }
}
