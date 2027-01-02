//! UI state: latest snapshot, history for graphs, process table state and
//! key handling. Kept free of drawing code so it can be unit tested.

use std::time::{Duration, Instant, SystemTime};

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use ratatui::widgets::TableState;
use rigtop_core::config::{OverviewSection, ProcessView};
use rigtop_core::view::{
    self, ExitWatch, Folds, GraphSpan, MetricHistory, ProcessGroup, ProcessQuery, ProcessRow,
    Severity, SortKey,
};
use rigtop_core::worker::{Command, Event};
use rigtop_core::{Config, ProcessSignal, Snapshot};

/// Rows moved per mouse wheel step in the process table.
const WHEEL_STEP: isize = 3;

/// How long a status message stays visible.
pub(super) const STATUS_TTL: Duration = Duration::from_secs(5);

/// Lines moved per `PgUp` or `PgDn` in process details that do not fit.
const DETAILS_STEP: usize = 5;

/// Whether `key` is a letter with Ctrl or Alt, which is not that letter
/// (Ctrl+K is no `k`). With both it is: Windows reports AltGr that way.
pub(super) fn is_chord(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char(_))
        && key.modifiers.contains(KeyModifiers::CONTROL)
            != key.modifiers.contains(KeyModifiers::ALT)
}

/// A pending confirmation before sending a signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmSignal {
    pub pid: u32,
    pub name: String,
    pub signal: ProcessSignal,
}

/// Where the process table was drawn in the last frame, for mouse hit-testing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcTableHit {
    /// Screen row of the column headers.
    pub header_y: u16,
    /// Area of the data rows.
    pub rows: Rect,
    /// Horizontal extent `(x, width)` and sort key of each column.
    pub columns: Vec<(u16, u16, Option<SortKey>)>,
    /// Index of the first visible row.
    pub offset: usize,
}

/// Whole UI state.
pub struct App {
    pub config: Config,
    pub snapshot: Option<Snapshot>,
    /// Graph histories, including the interface shown in the network box.
    pub history: MetricHistory,
    pub sort_key: SortKey,
    pub sort_descending: bool,
    pub show_kernel_threads: bool,
    /// Processes under their parents (`e`).
    pub tree: bool,
    /// Processes folded in the tree (`Space`, `E`), until rigtop quits.
    pub folds: Folds,
    /// The per-container summary above the process table (`C`).
    pub show_containers: bool,
    /// Processes added up by name (`G`), over the tree.
    pub groups: bool,
    /// The program whose processes are listed instead (`Enter`).
    pub open_group: Option<String>,
    /// Program picked, tracked by name like [`App::selected_pid`].
    pub selected_group: Option<String>,
    pub filter: String,
    /// Whether keystrokes currently edit the filter.
    pub editing_filter: bool,
    /// The process picked (moved to, clicked, or used by a key), tracked by
    /// pid so the selection follows it when the order changes. `None` until
    /// then, and after `Home`: the first row is selected, whatever it is.
    pub selected_pid: Option<u32>,
    pub table_state: TableState,
    pub confirm: Option<ConfirmSignal>,
    /// Whether the selected process's details are open (`Enter`).
    pub details: bool,
    /// Lines of the details scrolled past, and how many there are to scroll
    /// (none when they fit, as of the last frame).
    pub details_scroll: usize,
    pub details_overflow: usize,
    /// Processes to announce when they exit (`x`).
    pub exit_watch: ExitWatch,
    /// [`rigtop_core::view::alert_key`]s of this host's snoozed alerts,
    /// left out of [`App::alerts`].
    pub snoozed_keys: Vec<String>,
    /// Process table geometry from the last frame.
    pub proc_hit: Option<ProcTableHit>,
    status: Option<(String, Instant)>,
    pub interval: Duration,
    /// How much time the graphs cover.
    pub graph_span: GraphSpan,
    /// Show the network panel's addresses (`i`; starts as configured).
    pub show_addresses: bool,
    pub should_quit: bool,
    /// Shown until the first snapshot arrives ("connecting to zefat…").
    pub waiting_message: String,
    /// Latest collection error, until the next snapshot (connection lost).
    pub connection_error: Option<String>,
    /// When the latest snapshot arrived.
    pub last_update: Option<Instant>,
    /// The same, in wall-clock time.
    last_data_at: Option<SystemTime>,
    /// Since when the host sends nothing: its last data, or the first failed
    /// attempt if it never answered. `None` while connected.
    offline_since: Option<SystemTime>,
    /// Unread alerts of every host, shown in the CPU box title (`None`
    /// where the tab bar shows them instead).
    pub alerts_unread: Option<(usize, Option<Severity>)>,
    /// A new release of rigtop, or one waiting for a restart, for the CPU
    /// box title.
    pub release_note: Option<String>,
}

impl App {
    /// Creates the state with a configuration and the initial poll interval.
    pub fn new(config: Config, interval: Duration) -> Self {
        // The process table as it was left (`[tui]`).
        let view = config.tui.process_view();
        Self {
            show_addresses: config.network.show_addresses,
            config,
            snapshot: None,
            history: MetricHistory::default(),
            sort_key: view.sort,
            sort_descending: view.descending,
            show_kernel_threads: view.kernel_threads,
            tree: view.tree,
            folds: Folds::default(),
            show_containers: view.containers,
            groups: view.groups,
            open_group: None,
            selected_group: None,
            filter: String::new(),
            editing_filter: false,
            selected_pid: None,
            table_state: TableState::default(),
            confirm: None,
            details: false,
            details_scroll: 0,
            details_overflow: 0,
            exit_watch: ExitWatch::default(),
            snoozed_keys: Vec::new(),
            proc_hit: None,
            status: None,
            interval,
            graph_span: GraphSpan::default(),
            should_quit: false,
            waiting_message: "collecting…".to_owned(),
            connection_error: None,
            last_update: None,
            last_data_at: None,
            offline_since: None,
            alerts_unread: None,
            release_note: None,
        }
    }

    /// The alerts of `snapshot` under this host's thresholds, without the
    /// snoozed ones: what status dots and boxes show.
    pub fn alerts(&self, snapshot: &Snapshot) -> Vec<rigtop_core::view::Alert> {
        let mut alerts = rigtop_core::view::alerts_with(snapshot, &self.config.alerts);
        alerts.retain(|a| !self.snoozed_keys.contains(&rigtop_core::view::alert_key(a)));
        alerts
    }

    /// Applies a message from the worker.
    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Snapshot(snapshot) => self.apply_snapshot(*snapshot),
            Event::SignalResult {
                pid,
                signal,
                result,
            } => {
                let name = rigtop_core::view::action_text(signal);
                match result {
                    Ok(()) => {
                        let note = match self.hidden_under(pid) {
                            0 => String::new(),
                            hidden => format!(" ({})", view::folded_note(hidden)),
                        };
                        self.set_status(format!("sent {name} to {pid}{note}"));
                    }
                    Err(err) => self.set_status(format!("failed: {err}")),
                }
            }
            Event::Error(err) => {
                // Without data, the error has the screen to itself.
                if self.snapshot.is_some() {
                    self.set_status(format!("collection error: {err}"));
                }
                self.connection_error = Some(err);
                if self.offline_since.is_none() {
                    self.offline_since = Some(self.last_data_at.unwrap_or_else(SystemTime::now));
                }
            }
        }
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot) {
        self.history.record(&snapshot);
        self.folds.follow(&snapshot);
        self.snapshot = Some(snapshot);
        self.connection_error = None;
        self.last_update = Some(Instant::now());
        self.last_data_at = Some(SystemTime::now());
        self.offline_since = None;
    }

    /// "offline for 5m (since 14:03)" while the host cannot be reached.
    pub fn offline_note(&self) -> Option<String> {
        let since = self.offline_since?;
        Some(format!(
            "offline for {}",
            view::since_note(since, SystemTime::now())
        ))
    }

    /// Current status message, if still fresh.
    pub fn status(&self) -> Option<&str> {
        self.status
            .as_ref()
            .filter(|(_, at)| at.elapsed() < STATUS_TTL)
            .map(|(msg, _)| msg.as_str())
    }

    pub(super) fn set_status(&mut self, message: String) {
        self.status = Some((message, Instant::now()));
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

    /// Processes after filtering and sorting, joined with GPU usage.
    pub fn process_rows(&self) -> Vec<ProcessRow<'_>> {
        match &self.snapshot {
            Some(snapshot) => view::process_rows(snapshot, &self.process_query()),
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

    /// Whether the table lists programs ([`App::process_groups`]) rather
    /// than processes.
    pub fn shows_groups(&self) -> bool {
        self.groups && self.open_group.is_none()
    }

    /// Processes after filtering, added up by name and sorted.
    pub fn process_groups(&self) -> Vec<ProcessGroup> {
        match &self.snapshot {
            Some(snapshot) => view::process_groups(snapshot, &self.process_query()),
            None => Vec::new(),
        }
    }

    /// Rows of the table, of processes or programs.
    fn row_count(&self) -> usize {
        if self.shows_groups() {
            self.process_groups().len()
        } else {
            self.process_rows().len()
        }
    }

    /// The column the table is sorted by, and whether the largest is first.
    pub fn shown_sort(&self) -> (SortKey, bool) {
        if self.shows_groups() {
            view::group_sort(self.sort_key, self.sort_descending)
        } else {
            (self.sort_key, self.sort_descending)
        }
    }

    /// Selects the row at `index`, remembering what it shows.
    fn select_row(&mut self, index: usize) {
        self.details_scroll = 0;
        if self.shows_groups() {
            let name = self.process_groups().into_iter().nth(index).map(|g| g.name);
            if name.is_some() {
                self.table_state.select(Some(index));
                self.selected_group = name;
            }
        } else if let Some(pid) = self.process_rows().get(index).map(|r| r.info.pid) {
            self.table_state.select(Some(index));
            self.selected_pid = Some(pid);
        }
    }

    /// Synchronizes the table selection index with `selected_pid` after the
    /// rows were re-sorted or filtered. Call before drawing. With nothing
    /// picked, the first row is selected and the list stays at its top.
    pub fn sync_selection(&mut self) {
        if self.shows_groups() {
            let groups = self.process_groups();
            let index = match &self.selected_group {
                Some(name) => groups
                    .iter()
                    .position(|g| g.name == *name)
                    // Its last process exited: keep the cursor at the same row.
                    .unwrap_or_else(|| self.table_state.selected().unwrap_or(0))
                    .min(groups.len().saturating_sub(1)),
                None => 0,
            };
            let name = groups.get(index).map(|g| g.name.clone());
            self.table_state.select(name.is_some().then_some(index));
            if self.selected_group.is_some() {
                self.selected_group = name;
            }
            return;
        }
        let rows = self.process_rows();
        if rows.is_empty() {
            self.table_state.select(None);
            return;
        }
        if self.selected_pid.is_none() {
            self.table_state.select(Some(0));
            return;
        }
        let index = self
            .selected_pid
            // Folded away: the process it is folded under, whose row is the
            // one highlighted and thus the one keys must act on.
            .and_then(|pid| view::row_of(self.snapshot.as_ref()?, &rows, pid))
            // The selected process exited: keep the cursor at the same row.
            .unwrap_or_else(|| self.table_state.selected().unwrap_or(0).min(rows.len() - 1));
        let pid = rows[index].info.pid;
        self.table_state.select(Some(index));
        self.selected_pid = Some(pid);
    }

    /// Picks the highlighted row, if none was picked: for keys that act on
    /// the selection, which must not become another process afterwards.
    fn pick_selection(&mut self) {
        let picked = if self.shows_groups() {
            self.selected_group.is_some()
        } else {
            self.selected_pid.is_some()
        };
        if !picked && let Some(index) = self.table_state.selected() {
            self.select_row(index);
        }
    }

    /// Whether the process box is hidden (`v`).
    fn processes_hidden(&self) -> bool {
        self.config
            .tui
            .hidden_panels
            .contains(&OverviewSection::Processes)
    }

    /// Folds or unfolds the selected process of the tree, or (`all`) every
    /// one.
    fn fold(&mut self, all: bool) {
        if !self.shows_tree() {
            self.set_status("folding needs the tree view (e)".to_owned());
            return;
        }
        if !self.filter.is_empty() {
            self.set_status("a filter shows the tree unfolded (Esc clears it)".to_owned());
            return;
        }
        if all {
            let status = if self.folds.all() {
                self.folds.unfold_all();
                "everything unfolded"
            } else {
                self.folds.fold_all();
                "everything folded"
            };
            self.set_status(status.to_owned());
        } else {
            self.sync_selection();
            self.pick_selection();
            let rows = self.process_rows();
            let Some(row) = rows.iter().find(|r| Some(r.info.pid) == self.selected_pid) else {
                return;
            };
            let (pid, name) = (row.info.pid, row.info.name.clone());
            if !row.has_children && row.hidden() == 0 {
                self.set_status(format!("no processes under {name}"));
                return;
            }
            if let Some(snapshot) = &self.snapshot {
                self.folds.toggle(pid, snapshot);
            }
        }
        self.sync_selection();
    }

    /// Handles a key press and returns a command for the worker, if any.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Command> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.should_quit = true;
            return None;
        }
        if is_chord(&key) {
            if self.editing_filter {
                self.edit_filter(key.code);
            }
            return None;
        }
        if let Some(confirm) = self.confirm.take() {
            // Only an explicit "y" sends the signal; anything else cancels.
            if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                return Some(Command::Signal {
                    pid: confirm.pid,
                    signal: confirm.signal,
                });
            }
            self.set_status("cancelled".to_owned());
            return None;
        }
        if self.editing_filter {
            match key.code {
                KeyCode::Esc => {
                    self.filter.clear();
                    self.editing_filter = false;
                }
                KeyCode::Enter => self.editing_filter = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c) => self.filter.push(c),
                KeyCode::Up => self.move_selection(-1, self.row_count()),
                KeyCode::Down => self.move_selection(1, self.row_count()),
                _ => {}
            }
            return None;
        }

        if self.processes_hidden() && is_process_key(key.code) {
            self.set_status("processes are hidden (v, then p shows them)".to_owned());
            return None;
        }
        if self.details {
            // Esc or Enter closes the details; other keys work underneath
            // (moving the selection shows the next process's details).
            match key.code {
                KeyCode::Esc | KeyCode::Enter => {
                    self.details = false;
                    self.details_scroll = 0;
                    return None;
                }
                KeyCode::PageDown if self.details_overflow > 0 => {
                    self.details_scroll =
                        (self.details_scroll + DETAILS_STEP).min(self.details_overflow);
                    return None;
                }
                KeyCode::PageUp if self.details_overflow > 0 => {
                    self.details_scroll = self.details_scroll.saturating_sub(DETAILS_STEP);
                    return None;
                }
                _ => {}
            }
        }
        if self.shows_groups()
            && matches!(key.code, KeyCode::Char('k' | 'K' | 'p' | ']' | '[' | 'x'))
        {
            // One key must not reach many processes; nor may it reach the
            // one that was selected before, out of sight.
            self.set_status("Enter, then pick one process".to_owned());
            return None;
        }
        if matches!(
            key.code,
            KeyCode::Enter | KeyCode::Char('k' | 'K' | 'p' | ']' | '[' | 'x')
        ) {
            self.pick_selection();
        }
        let rows_len = self.row_count();
        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Enter if self.shows_groups() => {
                self.sync_selection();
                self.pick_selection();
                self.open_group = self.selected_group.clone();
                // Start at the top, unless one of these was picked before.
                let rows = self.process_rows();
                if !rows.iter().any(|r| Some(r.info.pid) == self.selected_pid) {
                    self.selected_pid = None;
                }
                self.sync_selection();
            }
            KeyCode::Enter => self.details = self.selected_pid.is_some(),
            KeyCode::Esc if !self.filter.is_empty() => self.filter.clear(),
            // From the processes of a program back to the programs.
            KeyCode::Esc => self.open_group = None,
            KeyCode::Up => self.move_selection(-1, rows_len),
            KeyCode::Down => self.move_selection(1, rows_len),
            KeyCode::PageUp => self.move_selection(-20, rows_len),
            KeyCode::PageDown => self.move_selection(20, rows_len),
            KeyCode::Home => {
                self.move_selection(isize::MIN / 2, rows_len);
                // Back to whatever is first, unless the details of one
                // process are open.
                if self.shows_groups() {
                    self.selected_group = None;
                } else if !self.details {
                    self.selected_pid = None;
                }
            }
            KeyCode::End => self.move_selection(isize::MAX / 2, rows_len),
            KeyCode::Left => self.step_sort(-1),
            KeyCode::Right => self.step_sort(1),
            KeyCode::Char('r') => {
                (self.sort_key, self.sort_descending) = self.shown_sort();
                self.sort_descending = !self.sort_descending;
            }
            KeyCode::Char('/') | KeyCode::Char('f') => self.editing_filter = true,
            KeyCode::Char('t') => {
                self.show_kernel_threads = !self.show_kernel_threads;
                let state = if self.show_kernel_threads {
                    "shown"
                } else {
                    "hidden"
                };
                self.set_status(format!("kernel threads {state}"));
            }
            KeyCode::Char('C') => {
                let any = self
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.processes.iter().any(|p| p.container.is_some()));
                self.show_containers = !self.show_containers;
                let status = match (self.show_containers, any) {
                    (true, false) => "no process runs in a container here",
                    (true, true) => "containers shown",
                    (false, _) => "containers hidden",
                };
                self.set_status(status.to_owned());
            }
            KeyCode::Char('G') => self.toggle_groups(),
            KeyCode::Char('e') => {
                // From the programs always to the tree.
                self.tree = !self.tree || self.groups;
                self.groups = false;
                self.open_group = None;
                self.set_status(if self.tree { "tree view" } else { "list view" }.to_owned());
            }
            KeyCode::Char(' ') => self.fold(false),
            KeyCode::Char('E') => self.fold(true),
            KeyCode::Char('n') => self.cycle_interface(),
            KeyCode::Char('i') => {
                self.show_addresses = !self.show_addresses;
                self.set_status(
                    if self.show_addresses {
                        "addresses shown"
                    } else {
                        "addresses hidden"
                    }
                    .to_owned(),
                );
            }
            KeyCode::Char('x') => self.toggle_exit_watch(),
            KeyCode::Char('g') => {
                self.graph_span = self.graph_span.next();
                let span = match self.graph_span {
                    GraphSpan::Fit => "fit to width".to_owned(),
                    span => format!("last {}", span.label()),
                };
                self.set_status(format!("graphs: {span}"));
            }
            KeyCode::Char('k') => self.ask_signal(ProcessSignal::Terminate),
            KeyCode::Char('K') => self.ask_signal(ProcessSignal::Kill),
            KeyCode::Char('p') => return self.pause_or_resume(),
            KeyCode::Char(']') => return self.renice(true),
            KeyCode::Char('[') => return self.renice(false),
            KeyCode::Char('+') => return Some(self.change_interval(true)),
            KeyCode::Char('-') => return Some(self.change_interval(false)),
            _ => {}
        }
        None
    }

    /// Ctrl with a letter while typing a filter, as in a shell.
    fn edit_filter(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('u') => self.filter.clear(),
            KeyCode::Char('w') => {
                let rest = self.filter.trim_end();
                let word = rest.rfind(' ').map_or(0, |space| space + 1);
                self.filter.truncate(word);
            }
            // What Backspace sends in some terminals.
            KeyCode::Char('h') => {
                self.filter.pop();
            }
            _ => {}
        }
    }

    fn move_selection(&mut self, delta: isize, rows_len: usize) {
        if rows_len == 0 {
            return;
        }
        let current = self.table_state.selected().unwrap_or(0) as isize;
        let next = (current + delta).clamp(0, rows_len as isize - 1) as usize;
        // Resolves what the new row shows so the selection sticks to it.
        self.select_row(next);
    }

    /// Shows the processes added up by name, or one by one again.
    fn toggle_groups(&mut self) {
        self.groups = !self.groups;
        self.open_group = None;
        self.details = false;
        if self.groups {
            // Start at the program of the selected process.
            if let Some(name) = self.selected_process().map(|p| p.name.clone()) {
                self.selected_group = Some(name);
            }
        }
        self.set_status(
            if self.groups {
                "processes added up by name"
            } else {
                "processes one by one"
            }
            .to_owned(),
        );
    }

    fn step_sort(&mut self, delta: isize) {
        let groups = self.shows_groups();
        let keys: Vec<SortKey> = SortKey::ALL
            .into_iter()
            .filter(|key| !groups || key.applies_to_groups())
            .collect();
        let current = self.shown_sort().0;
        let index = keys.iter().position(|k| *k == current).unwrap_or(0) as isize;
        self.set_sort(keys[(index + delta).rem_euclid(keys.len() as isize) as usize]);
    }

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

    /// Takes over another host's process table settings.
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

    /// Sorts by `key` in its natural direction, or reverses the order when
    /// it is already the sort key (like clicking a column header twice).
    fn toggle_sort(&mut self, key: SortKey) {
        (self.sort_key, self.sort_descending) = self.shown_sort();
        if self.sort_key == key {
            self.sort_descending = !self.sort_descending;
        } else {
            self.set_sort(key);
        }
    }

    fn set_sort(&mut self, key: SortKey) {
        self.sort_key = key;
        self.sort_descending = key.descending_by_default();
    }

    /// Handles a mouse event: click a row to select it, click a header to
    /// sort, wheel to move the selection. Only the process table reacts.
    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        // While a signal confirmation is open, a stray click must not change
        // which process the pending signal is about.
        if self.confirm.is_some() {
            return;
        }
        let Some(hit) = self.proc_hit.clone() else {
            return;
        };
        let position = Position::new(mouse.column, mouse.row);
        let in_columns = mouse.column >= hit.rows.x && mouse.column < hit.rows.right();
        let on_header = mouse.row == hit.header_y && in_columns;
        let in_rows = hit.rows.contains(position);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) if on_header => {
                let key = hit
                    .columns
                    .iter()
                    .find(|(x, width, _)| mouse.column >= *x && mouse.column < x + width)
                    .and_then(|(_, _, key)| *key);
                if let Some(key) = key {
                    self.toggle_sort(key);
                }
            }
            MouseEventKind::Down(MouseButton::Left) if in_rows => {
                let index = hit.offset + (mouse.row - hit.rows.y) as usize;
                self.select_row(index);
            }
            MouseEventKind::ScrollUp if in_rows || on_header => {
                let len = self.row_count();
                self.move_selection(-WHEEL_STEP, len);
            }
            MouseEventKind::ScrollDown if in_rows || on_header => {
                let len = self.row_count();
                self.move_selection(WHEEL_STEP, len);
            }
            _ => {}
        }
    }

    /// Starts or stops watching the selected process for its exit.
    /// The selected process, if it is in the latest snapshot.
    fn selected_process(&self) -> Option<&rigtop_core::snapshot::ProcessInfo> {
        let pid = self.selected_pid?;
        self.snapshot
            .as_ref()?
            .processes
            .iter()
            .find(|p| p.pid == pid)
    }

    /// Resumes the selected process if it is paused (at once: nothing is
    /// lost), else asks before pausing it.
    fn pause_or_resume(&mut self) -> Option<Command> {
        let process = self.selected_process()?;
        if rigtop_core::view::is_stopped(process) {
            return Some(Command::Signal {
                pid: process.pid,
                signal: ProcessSignal::Continue,
            });
        }
        self.ask_signal(ProcessSignal::Stop);
        None
    }

    /// Moves the selected process one step later (`later`) or earlier in
    /// line for the CPU. Reversible, so without asking.
    fn renice(&mut self, later: bool) -> Option<Command> {
        let process = self.selected_process()?;
        let pid = process.pid;
        match rigtop_core::view::nice_step(process, later) {
            Some(nice) => Some(Command::Signal {
                pid,
                signal: ProcessSignal::Nice(nice),
            }),
            None => {
                self.set_status(format!(
                    "nice is already {}",
                    if later { "19 (last)" } else { "-20 (first)" }
                ));
                None
            }
        }
    }

    fn toggle_exit_watch(&mut self) {
        let Some(process) = self.selected_pid.and_then(|pid| {
            self.snapshot
                .as_ref()?
                .processes
                .iter()
                .find(|p| p.pid == pid)
        }) else {
            return;
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let name = process.name.clone();
        let status = if self.exit_watch.toggle(process, now_ms) {
            format!("you will be notified when {name} exits")
        } else {
            format!("no longer watching {name}")
        };
        self.set_status(status);
    }

    fn cycle_interface(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        if let Some(next) = self.history.next_interface(snapshot) {
            self.set_status(format!("network: {next}"));
        }
    }

    fn ask_signal(&mut self, signal: ProcessSignal) {
        let Some(pid) = self.selected_pid else {
            return;
        };
        let name = self
            .snapshot
            .as_ref()
            .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
            .map(|p| p.name.clone())
            .unwrap_or_default();
        self.confirm = Some(ConfirmSignal { pid, name, signal });
    }

    fn change_interval(&mut self, slower: bool) -> Command {
        let ms = self.interval.as_millis() as u64;
        let next = if slower {
            // An interval from the configuration may lie outside the range
            // of the keys; they must not move it the other way then.
            (ms + 250).min(10_000.max(ms))
        } else {
            ms.saturating_sub(250).max(250.min(ms))
        };
        self.interval = Duration::from_millis(next);
        self.set_status(format!("interval {next} ms"));
        Command::SetInterval(self.interval)
    }
}

/// Whether the key is about the process box ("processes" in the help).
fn is_process_key(code: KeyCode) -> bool {
    matches!(
        code,
        KeyCode::Up
            | KeyCode::Down
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::Enter
            | KeyCode::Char(
                '/' | 'f'
                    | 'r'
                    | 'e'
                    | 'E'
                    | ' '
                    | 't'
                    | 'G'
                    | 'C'
                    | 'x'
                    | 'k'
                    | 'K'
                    | 'p'
                    | ']'
                    | '['
            )
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigtop_core::snapshot::{GpuProcess, GpuStats, NetworkStats, ProcessInfo};
    use rigtop_core::view::{HISTORY_LEN, History};

    fn process(pid: u32, name: &str, cpu: f32, kernel: bool) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: name.to_owned(),
            cpu_percent: cpu,
            kernel_thread: kernel,
            ..Default::default()
        }
    }

    fn app_with(processes: Vec<ProcessInfo>) -> App {
        let mut app = App::new(Config::default(), Duration::from_secs(1));
        let snapshot = Snapshot {
            processes,
            gpus: vec![GpuStats {
                processes: vec![GpuProcess {
                    pid: 30,
                    memory_bytes: Some(4 << 30),
                    sm_percent: Some(80.0),
                }],
                ..Default::default()
            }],
            networks: vec![
                NetworkStats {
                    name: "docker0".to_owned(),
                    rx_total_bytes: 1 << 40,
                    ..Default::default()
                },
                NetworkStats {
                    name: "enp9s0".to_owned(),
                    rx_total_bytes: 1 << 30,
                    rx_bytes_per_sec: 1000.0,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        app.apply(Event::Snapshot(Box::new(snapshot)));
        app
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn pids(app: &App) -> Vec<u32> {
        app.process_rows().iter().map(|r| r.info.pid).collect()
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
    }

    #[test]
    fn rows_hide_kernel_threads_and_sort_by_cpu() {
        let mut app = app_with(vec![
            process(10, "bash", 1.0, false),
            process(2, "kworker/0:1", 50.0, true),
            process(30, "python", 90.0, false),
        ]);
        assert_eq!(pids(&app), vec![30, 10]);
        app.handle_key(key(KeyCode::Char('t')));
        assert_eq!(pids(&app), vec![30, 2, 10]);
    }

    #[test]
    fn offline_time_runs_from_the_last_data() {
        let mut app = app_with(Vec::new());
        assert!(app.offline_note().is_none());
        app.apply(Event::Error("ssh: Connection refused".to_owned()));
        let note = app.offline_note().expect("offline after an error");
        assert!(note.starts_with("offline for 0s (since "), "{note}");
        // Later errors keep the start of the outage.
        let since = app.offline_since;
        app.apply(Event::Error("still down".to_owned()));
        assert_eq!(app.offline_since, since);
        app.apply(Event::Snapshot(Box::default()));
        assert!(app.offline_note().is_none(), "connected again");
    }

    #[test]
    fn gpu_usage_is_joined_and_sortable() {
        let mut app = app_with(vec![
            process(10, "bash", 5.0, false),
            process(30, "python", 1.0, false),
        ]);
        let rows = app.process_rows();
        let python = rows.iter().find(|r| r.info.pid == 30).unwrap();
        assert_eq!(python.usage.vram_bytes, Some(4 << 30));
        assert_eq!(python.usage.gpu_percent, Some(80.0));
        // Step from "cpu" past "disk" to "gpu" sorting: the GPU user comes first.
        app.handle_key(key(KeyCode::Right));
        assert_eq!(app.sort_key, SortKey::Disk);
        app.handle_key(key(KeyCode::Right));
        assert_eq!(app.sort_key, SortKey::Gpu);
        assert_eq!(pids(&app), vec![30, 10]);
    }

    #[test]
    fn filter_matches_name_and_escape_clears() {
        let mut app = app_with(vec![
            process(10, "bash", 1.0, false),
            process(30, "python", 2.0, false),
        ]);
        app.handle_key(key(KeyCode::Char('/')));
        for c in "pyt".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(pids(&app), vec![30]);
        // 'q' after the filter is closed quits rather than typing.
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(pids(&app), vec![30, 10]);
        assert!(!app.should_quit);
    }

    #[test]
    fn enter_opens_and_closes_details() {
        let mut app = app_with(vec![process(30, "python", 2.0, false)]);
        // Nothing selected: nothing to show.
        app.handle_key(key(KeyCode::Enter));
        assert!(!app.details);
        app.selected_pid = Some(30);
        app.handle_key(key(KeyCode::Enter));
        assert!(app.details);
        // Other keys still work underneath; Esc closes.
        app.handle_key(key(KeyCode::Down));
        assert!(app.details);
        app.handle_key(key(KeyCode::Esc));
        assert!(!app.details);
    }

    #[test]
    fn x_watches_the_selected_process_for_its_exit() {
        let mut app = app_with(vec![process(30, "python", 2.0, false)]);
        app.handle_key(key(KeyCode::Char('x')));
        assert!(app.exit_watch.pids().is_empty(), "nothing selected");
        app.selected_pid = Some(30);
        app.handle_key(key(KeyCode::Char('x')));
        assert_eq!(app.exit_watch.pids(), [30]);
        assert_eq!(app.status(), Some("you will be notified when python exits"));
        app.handle_key(key(KeyCode::Char('x')));
        assert!(app.exit_watch.pids().is_empty());
    }

    #[test]
    fn p_pauses_after_asking_and_resumes_at_once_brackets_renice() {
        let mut app = app_with(vec![process(30, "python", 2.0, false)]);
        app.selected_pid = Some(30);
        // Pausing asks first.
        assert!(app.handle_key(key(KeyCode::Char('p'))).is_none());
        assert_eq!(app.confirm.as_ref().unwrap().signal, ProcessSignal::Stop);
        assert!(matches!(
            app.handle_key(key(KeyCode::Char('y'))),
            Some(Command::Signal {
                pid: 30,
                signal: ProcessSignal::Stop
            })
        ));
        // A paused process resumes at once.
        let mut paused = process(30, "python", 0.0, false);
        paused.state = "Stopped".to_owned();
        paused.nice = Some(17);
        let mut app = app_with(vec![paused]);
        app.selected_pid = Some(30);
        assert!(matches!(
            app.handle_key(key(KeyCode::Char('p'))),
            Some(Command::Signal {
                pid: 30,
                signal: ProcessSignal::Continue
            })
        ));
        // Priority steps by 5 within -20..=19.
        assert!(matches!(
            app.handle_key(key(KeyCode::Char(']'))),
            Some(Command::Signal {
                signal: ProcessSignal::Nice(19),
                ..
            })
        ));
        assert!(matches!(
            app.handle_key(key(KeyCode::Char('['))),
            Some(Command::Signal {
                signal: ProcessSignal::Nice(12),
                ..
            })
        ));
    }

    #[test]
    fn capital_c_toggles_the_container_summary() {
        let mut app = app_with(vec![process(30, "python", 2.0, false)]);
        app.handle_key(key(KeyCode::Char('C')));
        assert!(app.show_containers);
        assert_eq!(app.status(), Some("no process runs in a container here"));
        app.handle_key(key(KeyCode::Char('C')));
        assert!(!app.show_containers);
    }

    fn group_names(app: &App) -> Vec<String> {
        app.process_groups().into_iter().map(|g| g.name).collect()
    }

    #[test]
    fn capital_g_adds_processes_up_by_name() {
        let mut app = app_with(vec![
            process(10, "bash", 5.0, false),
            process(30, "python", 4.0, false),
            process(31, "python", 3.0, false),
        ]);
        app.selected_pid = Some(10);
        app.handle_key(key(KeyCode::Char('G')));
        assert!(app.shows_groups() && app.process_view().groups);
        assert_eq!(group_names(&app), ["python", "bash"]);
        app.sync_selection();
        assert_eq!(app.selected_group.as_deref(), Some("bash"));
        assert_eq!(app.table_state.selected(), Some(1));

        // Enter lists the processes of the selected one, Esc goes back.
        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.selected_group.as_deref(), Some("python"));
        app.handle_key(key(KeyCode::Enter));
        assert!(!app.shows_groups() && !app.details);
        assert_eq!(pids(&app), [30, 31]);
        assert_eq!(app.table_state.selected(), Some(0), "one that is listed");
        assert_eq!(app.selected_pid, None);
        // Esc clears a filter first.
        app.filter = "31".to_owned();
        assert_eq!(pids(&app), [31]);
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(pids(&app), [30, 31]);
        app.handle_key(key(KeyCode::Esc));
        assert!(app.shows_groups());

        // `e` leads to the tree, `G` back to how it was before.
        app.handle_key(key(KeyCode::Char('e')));
        assert!(app.tree && !app.groups);
        app.handle_key(key(KeyCode::Char('G')));
        app.handle_key(key(KeyCode::Char('G')));
        assert!(app.tree && !app.groups);
    }

    #[test]
    fn a_program_cannot_be_ended_or_reniced() {
        let mut app = app_with(vec![
            process(30, "python", 4.0, false),
            process(31, "python", 3.0, false),
        ]);
        // Selected in the list before: not to be reached from the programs.
        app.selected_pid = Some(30);
        app.handle_key(key(KeyCode::Char('G')));
        app.sync_selection();
        for c in ['k', 'K', 'p', ']', '[', 'x'] {
            assert!(app.handle_key(key(KeyCode::Char(c))).is_none(), "{c}");
            assert!(app.confirm.is_none(), "{c}");
            assert!(app.exit_watch.pids().is_empty(), "{c}");
        }
        assert!(app.status().is_some_and(|s| s.contains("Enter")));
        // Its processes can, one at a time.
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Char('k')));
        assert_eq!(app.confirm.as_ref().map(|c| c.pid), Some(31));
    }

    #[test]
    fn programs_sort_by_their_own_columns() {
        let mut app = app_with(vec![
            process(10, "bash", 5.0, false),
            process(30, "python", 9.0, false),
        ]);
        app.sort_key = SortKey::Pid;
        app.sort_descending = false;
        app.handle_key(key(KeyCode::Char('G')));
        // No pid column: by CPU for now, and by pid again in the list.
        assert_eq!(app.shown_sort(), (SortKey::Cpu, true));
        assert_eq!(group_names(&app), ["python", "bash"]);
        app.handle_key(key(KeyCode::Char('G')));
        assert_eq!(app.shown_sort(), (SortKey::Pid, false));
        // The keys start from what is shown and skip the missing columns.
        app.handle_key(key(KeyCode::Char('G')));
        app.handle_key(key(KeyCode::Char('r')));
        assert_eq!(app.shown_sort(), (SortKey::Cpu, false));
        app.handle_key(key(KeyCode::Left));
        app.handle_key(key(KeyCode::Left));
        assert_eq!(app.shown_sort(), (SortKey::Threads, true));
        app.handle_key(key(KeyCode::Left));
        app.handle_key(key(KeyCode::Left));
        assert_eq!(app.shown_sort(), (SortKey::Vram, true), "wraps around");
    }

    /// init (1) > shell (10) > make (11) > cc (12); init > cron (20).
    fn family() -> App {
        let child = |pid, parent, name: &str, cpu| ProcessInfo {
            parent_pid: Some(parent),
            run_time_secs: 100,
            ..process(pid, name, cpu, false)
        };
        let mut app = app_with(vec![
            process(1, "init", 0.0, false),
            child(10, 1, "shell", 5.0),
            child(11, 10, "make", 1.0),
            child(12, 11, "cc", 90.0),
            child(20, 1, "cron", 3.0),
        ]);
        app.handle_key(key(KeyCode::Char('e')));
        app
    }

    #[test]
    fn space_folds_the_selected_process() {
        let mut app = family();
        assert_eq!(pids(&app), [1, 10, 11, 12, 20]);
        app.selected_pid = Some(10);
        app.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(pids(&app), [1, 10, 20]);
        assert_eq!(app.hidden_under(10), 2);
        assert_eq!(app.process_rows()[1].usage.cpu_percent, 96.0);
        app.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(pids(&app), [1, 10, 11, 12, 20]);
        // Nothing to fold.
        app.selected_pid = Some(20);
        app.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(app.status(), Some("no processes under cron"));
        // Not in the list; in the filter a space is a space.
        app.handle_key(key(KeyCode::Char('e')));
        app.handle_key(key(KeyCode::Char(' ')));
        assert!(app.folds.is_empty());
        app.handle_key(key(KeyCode::Char('/')));
        app.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(app.filter, " ");
    }

    #[test]
    fn capital_e_folds_and_unfolds_everything() {
        let mut app = family();
        app.selected_pid = Some(12);
        app.handle_key(key(KeyCode::Char('E')));
        assert_eq!(pids(&app), [1, 10, 20]);
        assert_eq!(app.selected_pid, Some(10), "what cc is folded under");
        // Opened one at a time, then all at once.
        app.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(pids(&app), [1, 10, 11, 20]);
        app.handle_key(key(KeyCode::Char('E')));
        assert_eq!(pids(&app), [1, 10, 11, 12, 20]);
    }

    #[test]
    fn a_folded_selection_moves_to_the_row_on_the_screen() {
        let mut app = family();
        app.selected_pid = Some(10);
        app.handle_key(key(KeyCode::Char(' ')));
        // Chosen in the list, where nothing is folded, then the tree again.
        app.handle_key(key(KeyCode::Char('e')));
        app.selected_pid = Some(12);
        app.sync_selection();
        assert_eq!(app.selected_pid, Some(12));
        app.handle_key(key(KeyCode::Char('e')));
        app.sync_selection();
        assert_eq!(app.selected_pid, Some(10));
        assert_eq!(app.table_state.selected(), Some(1));

        // Keys act on that process alone, and say so.
        app.handle_key(key(KeyCode::Char('k')));
        assert_eq!(app.confirm.as_ref().map(|c| c.pid), Some(10));
        let sent = app.handle_key(key(KeyCode::Char('y')));
        assert!(matches!(sent, Some(Command::Signal { pid: 10, .. })));
        app.apply(Event::SignalResult {
            pid: 10,
            signal: ProcessSignal::Terminate,
            result: Ok(()),
        });
        assert_eq!(
            app.status(),
            Some("sent SIGTERM to 10 (only this process, not the 2 folded under it)")
        );
    }

    #[test]
    fn a_filter_finds_folded_processes() {
        let mut app = family();
        app.handle_key(key(KeyCode::Char('E')));
        app.filter = "cc".to_owned();
        assert_eq!(pids(&app), [1, 10, 11, 12]);
        app.selected_pid = Some(12);
        // Folding waits until the filter is gone.
        app.handle_key(key(KeyCode::Char(' ')));
        assert!(app.status().is_some_and(|s| s.contains("filter")));
        app.handle_key(key(KeyCode::Esc));
        app.sync_selection();
        assert_eq!(pids(&app), [1, 10, 20], "folded as before");
        assert_eq!(app.selected_pid, Some(10));
    }

    #[test]
    fn a_new_process_with_a_folded_pid_is_open() {
        let mut app = family();
        app.selected_pid = Some(10);
        app.handle_key(key(KeyCode::Char(' ')));
        let mut snapshot = app.snapshot.clone().unwrap();
        snapshot.timestamp_ms = 60_000;
        snapshot.processes[1].run_time_secs = 5;
        app.apply(Event::Snapshot(Box::new(snapshot)));
        assert_eq!(pids(&app).len(), 5);
    }

    /// The same processes with other CPU percentages, in the order given.
    fn with_cpu(app: &mut App, percents: &[f32]) {
        let mut snapshot = app.snapshot.clone().unwrap();
        for (process, cpu) in snapshot.processes.iter_mut().zip(percents) {
            process.cpu_percent = *cpu;
        }
        app.apply(Event::Snapshot(Box::new(snapshot)));
        app.sync_selection();
    }

    #[test]
    fn the_list_stays_at_the_top_until_a_process_is_picked() {
        let mut app = app_with(vec![
            process(10, "bash", 9.0, false),
            process(30, "python", 5.0, false),
            process(40, "cc", 1.0, false),
        ]);
        app.sync_selection();
        assert_eq!(app.table_state.selected(), Some(0));
        // The busiest one calms down: the list does not follow it.
        with_cpu(&mut app, &[0.0, 5.0, 8.0]);
        assert_eq!(app.table_state.selected(), Some(0));
        assert_eq!(pids(&app)[0], 40);
        // Nor do the programs start in the middle.
        app.handle_key(key(KeyCode::Char('G')));
        app.sync_selection();
        assert_eq!(app.table_state.selected(), Some(0));
        with_cpu(&mut app, &[0.0, 9.0, 8.0]);
        assert_eq!(app.table_state.selected(), Some(0));
        app.handle_key(key(KeyCode::Char('G')));
        app.sync_selection();

        // Picked, it is followed, until Home.
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.selected_pid, Some(40));
        with_cpu(&mut app, &[7.0, 9.0, 0.0]);
        assert_eq!(app.table_state.selected(), Some(2));
        app.handle_key(key(KeyCode::Home));
        with_cpu(&mut app, &[7.0, 1.0, 0.0]);
        assert_eq!(app.table_state.selected(), Some(0));
        assert_eq!(pids(&app)[0], 10);
    }

    #[test]
    fn keys_act_on_the_first_process_and_stay_with_it() {
        let processes = || {
            vec![
                process(10, "bash", 9.0, false),
                process(30, "python", 5.0, false),
            ]
        };
        let mut app = app_with(processes());
        app.sync_selection();
        app.handle_key(key(KeyCode::Char('k')));
        assert_eq!(app.confirm.as_ref().map(|c| c.pid), Some(10));
        // Another process is first by now: the answer is about this one.
        with_cpu(&mut app, &[0.0, 5.0]);
        let sent = app.handle_key(key(KeyCode::Char('y')));
        assert!(matches!(sent, Some(Command::Signal { pid: 10, .. })));

        let mut app = app_with(processes());
        app.sync_selection();
        app.handle_key(key(KeyCode::Enter));
        with_cpu(&mut app, &[0.0, 5.0]);
        assert!(app.details);
        assert_eq!(app.selected_pid, Some(10), "the details stay");

        let mut app = app_with(processes());
        app.sync_selection();
        app.handle_key(key(KeyCode::Char('x')));
        assert_eq!(app.exit_watch.pids(), [10]);
    }

    #[test]
    fn letters_with_ctrl_or_alt_are_not_those_letters() {
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let mut app = app_with(vec![process(10, "bash", 9.0, false)]);
        app.sync_selection();
        app.handle_key(ctrl('k'));
        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::ALT));
        assert!(app.confirm.is_none());

        // In the filter they edit as in a shell, or do nothing: a pasted
        // line break is Ctrl+J.
        app.handle_key(key(KeyCode::Char('/')));
        let type_in = |app: &mut App, text: &str| {
            for c in text.chars() {
                app.handle_key(key(KeyCode::Char(c)));
            }
        };
        type_in(&mut app, "my ba");
        app.handle_key(ctrl('j'));
        assert_eq!(app.filter, "my ba");
        app.handle_key(ctrl('w'));
        assert_eq!(app.filter, "my ");
        app.handle_key(ctrl('w'));
        assert_eq!(app.filter, "");
        type_in(&mut app, "bash");
        app.handle_key(ctrl('h'));
        assert_eq!(app.filter, "bas");
        app.handle_key(ctrl('u'));
        assert_eq!(app.filter, "");
        // AltGr on Windows types a character.
        app.handle_key(KeyEvent::new(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        assert_eq!(app.filter, "@");

        // A question is only answered by a plain "y".
        app.handle_key(key(KeyCode::Esc));
        app.handle_key(key(KeyCode::Char('k')));
        assert!(app.handle_key(ctrl('y')).is_none());
        assert!(app.confirm.is_some());
    }

    #[test]
    fn arrows_select_while_a_filter_is_typed() {
        let mut app = app_with(vec![
            process(10, "bash", 9.0, false),
            process(11, "bash", 5.0, false),
        ]);
        app.sync_selection();
        app.handle_key(key(KeyCode::Char('/')));
        app.handle_key(key(KeyCode::Char('b')));
        app.handle_key(key(KeyCode::Down));
        assert!(app.editing_filter);
        assert_eq!(app.selected_pid, Some(11));
    }

    #[test]
    fn keys_leave_hidden_processes_alone() {
        let mut app = app_with(vec![process(10, "bash", 9.0, false)]);
        app.sync_selection();
        app.config.tui.hidden_panels = vec![OverviewSection::Processes];
        let view = app.process_view();
        for code in "/fkKpx][reEtGC ".chars().map(KeyCode::Char).chain([
            KeyCode::Enter,
            KeyCode::Down,
            KeyCode::Right,
        ]) {
            app.status = None;
            assert!(app.handle_key(key(code)).is_none(), "{code:?}");
            assert!(
                app.status().is_some_and(|s| s.contains("hidden")),
                "{code:?}"
            );
        }
        assert!(app.confirm.is_none() && !app.editing_filter && !app.details);
        assert!(app.exit_watch.pids().is_empty());
        assert_eq!(app.process_view(), view);
        // The other keys work.
        app.handle_key(key(KeyCode::Char('i')));
        assert_eq!(app.status(), Some("addresses hidden"));
    }

    #[test]
    fn kill_requires_confirmation() {
        let mut app = app_with(vec![
            process(10, "bash", 1.0, false),
            process(30, "python", 2.0, false),
        ]);
        app.selected_pid = Some(30);

        // Any key other than "y" cancels.
        assert!(app.handle_key(key(KeyCode::Char('K'))).is_none());
        assert!(app.confirm.is_some());
        assert!(app.handle_key(key(KeyCode::Char('n'))).is_none());
        assert!(app.confirm.is_none());

        app.handle_key(key(KeyCode::Char('K')));
        match app.handle_key(key(KeyCode::Char('y'))) {
            Some(Command::Signal { pid, signal }) => {
                assert_eq!(pid, 30);
                assert_eq!(signal, ProcessSignal::Kill);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn selection_follows_pid_across_reordering() {
        let mut app = app_with(vec![
            process(10, "bash", 1.0, false),
            process(30, "python", 2.0, false),
        ]);
        app.selected_pid = Some(10);
        app.sync_selection();
        assert_eq!(app.table_state.selected(), Some(1));

        // bash becomes the top CPU user: the cursor moves with it.
        let mut snapshot = app.snapshot.clone().unwrap();
        snapshot.processes[0].cpu_percent = 99.0;
        app.apply(Event::Snapshot(Box::new(snapshot)));
        app.sync_selection();
        assert_eq!(app.table_state.selected(), Some(0));
        assert_eq!(app.selected_pid, Some(10));

        // When the selected process exits, the cursor stays on the same row.
        let mut snapshot = app.snapshot.clone().unwrap();
        snapshot.processes.retain(|p| p.pid != 10);
        app.apply(Event::Snapshot(Box::new(snapshot)));
        app.sync_selection();
        assert_eq!(app.selected_pid, Some(30));
    }

    fn click(column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    /// A table at x=10..50 with the header on row 5 and rows from row 6.
    fn hit_map() -> ProcTableHit {
        ProcTableHit {
            header_y: 5,
            rows: Rect::new(10, 6, 40, 10),
            columns: vec![
                (10, 7, Some(SortKey::Pid)),
                (18, 15, Some(SortKey::Name)),
                (34, 6, Some(SortKey::Cpu)),
            ],
            offset: 0,
        }
    }

    #[test]
    fn click_selects_row_and_header_sorts() {
        let mut app = app_with(vec![
            process(10, "bash", 1.0, false),
            process(30, "python", 2.0, false),
        ]);
        app.proc_hit = Some(hit_map());
        // Rows are sorted by CPU: python (30) first, bash (10) second.
        app.handle_mouse(click(20, 7));
        assert_eq!(app.selected_pid, Some(10));
        assert_eq!(app.table_state.selected(), Some(1));
        // Clicking below the last process does nothing.
        app.handle_mouse(click(20, 12));
        assert_eq!(app.selected_pid, Some(10));

        // Header: "Program" sorts by name ascending; again reverses.
        app.handle_mouse(click(20, 5));
        assert_eq!(app.sort_key, SortKey::Name);
        assert!(!app.sort_descending);
        app.handle_mouse(click(20, 5));
        assert!(app.sort_descending);
        // Gap between columns: no change.
        app.handle_mouse(click(17, 5));
        assert_eq!(app.sort_key, SortKey::Name);
    }

    #[test]
    fn wheel_moves_selection_and_confirm_blocks_clicks() {
        let processes = (1..=10)
            .map(|pid| process(pid, "p", pid as f32, false))
            .collect();
        let mut app = app_with(processes);
        app.proc_hit = Some(hit_map());
        app.handle_mouse(click(20, 6));
        let first = app.selected_pid;
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            ..click(20, 8)
        });
        assert_eq!(app.table_state.selected(), Some(3));

        // With a confirmation pending, clicks leave the selection alone.
        app.handle_key(key(KeyCode::Char('k')));
        assert!(app.confirm.is_some());
        app.handle_mouse(click(20, 6));
        assert_ne!(app.selected_pid, first);
        assert_eq!(app.table_state.selected(), Some(3));
    }

    #[test]
    fn default_interface_skips_virtual_links() {
        let app = app_with(Vec::new());
        assert_eq!(app.history.net_interface.as_deref(), Some("enp9s0"));
        assert_eq!(app.history.net_rx.last(1), vec![1000.0]);
    }

    #[test]
    fn plus_and_minus_never_go_the_wrong_way() {
        // `[sampling] interval` may be outside the range of the keys.
        let interval = |ms| App::new(Config::default(), Duration::from_millis(ms));
        let mut app = interval(30_000);
        app.change_interval(true);
        assert_eq!(app.interval, Duration::from_secs(30));
        app.change_interval(false);
        assert_eq!(app.interval, Duration::from_millis(29_750));
        let mut app = interval(200);
        app.change_interval(false);
        assert_eq!(app.interval, Duration::from_millis(200));
    }
}
