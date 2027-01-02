# rigtop

<img src="crates/rigtop-gui/assets/rigtop.svg" alt="rigtop icon" width="96" align="right">

[![crates.io](https://img.shields.io/crates/v/rigtop.svg)](https://crates.io/crates/rigtop) [![CI](https://github.com/akivajp/rigtop/actions/workflows/ci.yml/badge.svg)](https://github.com/akivajp/rigtop/actions/workflows/ci.yml)

> **Under active development (before 1.0).** The TUI and GUI run on Linux, Windows and macOS (Apple Silicon; checked by a user, tested less than the others).

A system monitor for workstations, laptops and NAS — an alternative to btop that also shows storage health, per-process GPU usage and many hosts over SSH. Two front-ends share one data-collection core:

- **`rigtop`** — terminal UI
- **`rigtop-gui`** — native GUI (no web view) with a btop-like layout and resizable panels

[日本語版 README](README.ja.md) | [Türkçe README](README.tr.md)

![rigtop TUI touring three demo hosts: the overview of a workstation, a laptop and a NAS side by side, then the workstation with its CPU cores and clock, two GPUs, storage health with SMART and btrfs RAID, network addresses and processes with their container or virtual machine and GPU use, then the NAS with a failing drive, a RAID resync, ZFS and a UPS](docs/images/rigtop-tui-tour.gif)

## Goals

- The btop overview on one screen: CPU (total, per core, temperatures, clock), every GPU, memory, storage, network, and a process list with kill / force kill.
- **Storage health**, which existing monitors mostly skip: mdadm array state and resync progress, ZFS pools (layout such as raidz or mirror, each device's state and read, write and checksum errors, the last scrub, data errors), btrfs RAID profiles and per-device error counters, NVMe temperatures, and SMART health. ZFS details come from `zpool status`, which needs no root on most systems. The ARC, ZFS's read cache, gets its own row in the memory panel and counts as available, not used, as far as it would give the memory back, so a ZFS host does not look out of memory.
- Per-process GPU usage and VRAM (NVIDIA via NVML; AMD and Intel on Linux from the driver, for your own processes), the busiest engine counting, so a transcoding job shows its use of the video encoder; per-process disk I/O, and the container or virtual machine each process runs in (Docker, Podman, Kubernetes, LXC, systemd-nspawn, libvirt, Proxmox VE; Linux). For an inference server (vLLM, SGLang, llama-server, ...), also the model it serves and the port.
- Combined CPU + GPU power draw, fan speeds (with your own labels for fan channels), and UPSes through [Network UPS Tools](#ups-network-ups-tools).
- **Multiple hosts over plain SSH**: `rigtop --agent` streams snapshots over stdin/stdout, so there is no daemon to run and no port to open.

![rigtop TUI on a NAS: a drive flagged by SMART for reallocated sectors, each disk's busy share and request time, an md RAID5 resync, a ZFS mirror with its last scrub, ZFS's read cache (ARC) in the memory panel, and the UPS next to the power draw](docs/images/rigtop-tui-nas.png)

## Installation

On Linux (x86_64 and aarch64, glibc 2.35 or newer) and macOS (Apple Silicon), the install script puts the binaries in `~/.local/bin` (no `sudo`). Run it again to update:

```sh
curl -fsSL https://github.com/akivajp/rigtop/releases/latest/download/install.sh | sh
```

It picks the archive for your machine from the latest release and checks it against `SHA256SUMS`. Add `-s -- --help` after `sh` for the options (another version, another directory, the terminal UI only). To read the script first:

```sh
curl -fsSLO https://github.com/akivajp/rigtop/releases/latest/download/install.sh
less install.sh && sh install.sh
```

On Windows 11, the recommended way is the [Microsoft Store](https://apps.microsoft.com/detail/9n6jmv1qndck), from the Store app or from a terminal with winget (the same package, through winget's `msstore` source; its ID is `9N6JMV1QNDCK`):

```powershell
winget install rigtop
```

The package is signed (no SmartScreen warning) and the Store keeps it up to date. It puts rigtop (the GUI) in the Start menu and the terminal version on your `PATH` as `rigtop`. What differs in the Store's copy:

- The settings and the alert history are in the package's own folder, `%LOCALAPPDATA%\Packages\C2B504BA.rigtop_1raghr5p0ryyw\LocalState` ("config…" in the GUI and `rigtop --edit-config` open the file there), which uninstalling removes.
- It does not look for new releases or update itself; the Store does.
- "set up…" explains how to set up [LibreHardwareMonitor](#temperatures-fans-and-cpu-power-with-librehardwaremonitor) instead of installing it (Store apps must not install other software that brings a driver).
- There is no `rigtop-gui` command (a Store package has one command): start the GUI from the Start menu; `rigtop` takes the options, such as `rigtop --demo`.

Scoop and the zip, both below, work on Windows too, also where the Microsoft Store is turned off.

**Updates**: rigtop looks for a new release on github.com at startup and every hour (it only asks which release is the latest; nothing about your machine is sent). When there is one, the title says so (`U` in the TUI, a button in the GUI, which also shows a desktop notification) and offers to install it in place of the running program; the new version runs after a restart (the GUI has a restart button). Copies from `cargo install` or a package manager are left alone, with the command to update them; on Windows, quit rigtop and run `scoop update rigtop` or replace it with the new zip (the Microsoft Store updates its copy by itself). `[updates]` in the [configuration](#configuration) changes the interval or turns the check (`check = false`) or the notification (`notify = false`) off.

Or download an archive for your platform from the [Releases](https://github.com/akivajp/rigtop/releases) page and put the binaries on your `PATH`:

| Archive | Contents |
|---|---|
| `x86_64-unknown-linux-gnu` | `rigtop`, `rigtop-gui` (glibc 2.35 or newer) |
| `aarch64-unknown-linux-gnu` | `rigtop` |
| `x86_64-pc-windows-msvc` | `rigtop.exe`, `rigtop-gui.exe` |
| `aarch64-pc-windows-msvc` | `rigtop.exe`, `rigtop-gui.exe` (Windows on Arm) |
| `aarch64-apple-darwin` | `rigtop`, `rigtop-gui` (unsigned) |

`SHA256SUMS` lists the checksums. With a Rust toolchain (1.95 or newer) you can also install from [crates.io](https://crates.io/crates/rigtop):

```sh
cargo install rigtop rigtop-gui
```

On Debian and Ubuntu (22.04 or newer), the Releases page also has `.deb` packages (`amd64` with the GUI and a menu entry, `arm64` with the terminal UI):

```sh
sudo apt install ./rigtop_*_amd64.deb
```

Or with [deb-get](https://github.com/wimpysworld/deb-get), which also installs new releases with `deb-get upgrade`:

```sh
deb-get install rigtop
```

On Windows, besides the Microsoft Store (above), with [Scoop](https://scoop.sh), from the [akivajp bucket](https://github.com/akivajp/scoop-bucket), which also adds rigtop-gui to the Start menu (`scoop update rigtop` updates it). rigtop is not in Scoop's default buckets (main, extras), so `scoop search rigtop` finds it only after the bucket is added:

```powershell
scoop bucket add akivajp https://github.com/akivajp/scoop-bucket
scoop install akivajp/rigtop
```

If you installed it from the manifest URL before, switch to the bucket as its README explains, so that updates keep coming.

With [Homebrew](https://brew.sh) (macOS on Apple Silicon, Linux), from the [akivajp/tap](https://github.com/akivajp/homebrew-tap) tap (`brew upgrade rigtop` updates it):

```sh
brew install akivajp/tap/rigtop
```

On Arch Linux and derivatives, [`packaging/aur/rigtop/PKGBUILD`](packaging/aur/rigtop/PKGBUILD) builds a package (it will be on the AUR once account registration there reopens):

```sh
git clone https://github.com/akivajp/rigtop.git
cd rigtop/packaging/aur/rigtop && makepkg -si
```

The community-maintained [`rigtop-bin`](https://aur.archlinux.org/packages/rigtop-bin) on the AUR packages the release binary (terminal version only):

```sh
yay -S rigtop-bin
```

### Uninstall

| Installed with | Remove with |
|---|---|
| The install script | `rm ~/.local/bin/rigtop ~/.local/bin/rigtop-gui` |
| `.deb` | `sudo apt remove rigtop` |
| The Microsoft Store or winget | Settings → Apps → Installed apps → rigtop → Uninstall, or `winget uninstall rigtop` (its settings go with it) |
| Scoop | `scoop uninstall rigtop` |
| Homebrew | `brew uninstall rigtop` |
| `cargo install` | `cargo uninstall rigtop rigtop-gui` |
| PKGBUILD or `rigtop-bin` | `sudo pacman -R rigtop` (or `rigtop-bin`) |
| An archive | Delete the files you extracted |

Then, if you set them up: `sudo rigtop --uninstall-collector` removes the [SMART collector](#smart-and-btrfs-scrub-results-optional) and its files, and the udev rule for [CPU power](#cpu-power-rapl) is `/etc/udev/rules.d/90-rigtop-rapl.rules`. Settings are in `~/.config/rigtop/` (Windows: `%APPDATA%\rigtop\`), and the GUI keeps its window layout in `~/.local/share/rigtop/` (macOS: `~/Library/Application Support/rigtop/`, Windows: `%APPDATA%\rigtop\data\`); the Microsoft Store's copy keeps both inside its package folder, which Windows removes with it. LibreHardwareMonitor, if the GUI installed it for you: `winget uninstall LibreHardwareMonitor.LibreHardwareMonitor`.

## Usage

```sh
rigtop          # terminal UI
rigtop-gui      # native GUI
rigtop --help   # options (--interval-ms, --config, --host, --dump-json, ...)
```

From a checkout: `cargo run --release -p rigtop` (or `rigtop-gui`), with options after `--`.

`--demo` (TUI and GUI) shows made-up data for three hosts instead, to try the interface; the screenshots here use it.

| Key | Action |
|---|---|
| `↑` `↓` `PgUp` `PgDn` `Home` `End` | select a process; until you do, and again after `Home`, the top row stays the selected one as the list changes |
| `←` `→` / `r` | change the sort column / reverse the order |
| `/` | filter by name, command, user, container or pid, or by [port](#listening-ports) as in `:8080`; `!firefox` leaves out what `firefox` would find (`Enter` keeps it, `Esc` clears it; while typing, `Ctrl+W` deletes a word, `Ctrl+U` everything, and `↑` `↓` select) |
| `e` | tree view: processes under their parents, siblings in the sort order (a filter keeps the parents of what it finds) |
| `Space` / `E` | in the tree, fold or unfold the selected process / all of them. A folded one is marked `▸ name +3` and shows what it and the 3 processes under it use together, also when sorting; `k`, `p`, `[` and the like still reach only that process itself. `E` leaves the first process (pid 1) open. A filter shows the tree unfolded, and folds last until rigtop quits |
| `t` | show or hide kernel threads |
| `v` | show or hide boxes of the host view: `m` memory, `g` GPU, `s` storage, `n` network, `p` processes (saved as `[tui] hidden_panels`), and `w` the widget column; the others take the room |
| `Enter` | details of the selected process: its parents, user, container, start time, usage, [listening ports](#listening-ports) and whole command line (`PgUp` `PgDn` scroll when it does not fit, `Enter` or `Esc` closes) |
| `x` | tell me when the selected process exits (e.g. a training run): in the alert history (`a`), the status line and the terminal bell. Remote hosts need rigtop 0.19 or later |
| `k` / `K` | send SIGTERM / SIGKILL to the selected process (asks first) |
| `p` | pause the selected process (SIGSTOP, asks first), or resume it (SIGCONT) if paused; paused ones are marked `stopped` (Linux, macOS; remote hosts need rigtop 0.22 or later) |
| `C` | show what each container uses (processes, CPU, memory, GPU) above the process table; `/` and its name lists its processes |
| `G` | add up the processes of each program (those of the same name): how many, CPU, memory, disk, GPU and VRAM. `Enter` lists the processes of the selected one and `Esc` goes back; ending, pausing and priority work on those, not on a whole program. The filter and `t` decide which processes count |
| `]` / `[` | lower / raise the selected process's priority by 5 nice steps (raising needs root; Linux, macOS; remote hosts need rigtop 0.22 or later) |
| `n` | switch the network interface |
| `i` | show or hide the interface's addresses (and the public one, with `[network] public_ip`), e.g. before a screenshot |
| `+` / `-` | slower / faster updates, until rigtop quits (`[sampling] interval` in the [configuration](#configuration) sets the usual pace) |
| `U` | update this machine's rigtop to a new release, when the title says one is out (asks first; runs after a restart) |
| `u` | update rigtop on this remote host to your version, when it runs an older one (asks first) |
| `a` | alerts: every host's alerts now, and their history as they appeared and cleared, kept between runs. `↑` `↓` pick an alert of now and `z` snoozes it for 1 hour, 1 day, until it clears, or no longer (each press goes one further); `PgUp` `PgDn` or the wheel scroll the history; `a` or `Esc` closes. New ones are counted in the tab bar, or in the CPU box title with one host |
| `g` | time the graphs cover: fit to the width (one sample per dot), or the last 1, 5, 15 minutes, 1, 6 or 24 hours (beyond an hour from per-minute averages) |
| `?` / `F1` | list the keys that work on the screen shown (any key closes it) |
| `q` | quit |
| mouse | click a process to select it, click a column header to sort (again to reverse), wheel to scroll |

With mouse support on, most terminals select text with Shift+drag.

The terminal needs 24-bit colors. Where they come out wrong, such as in macOS's Terminal before macOS 26, start rigtop with `--colors 256`, or set `[tui] colors = "256"` in the [configuration](#configuration), to use the 256-color palette.

Totals of several processes count memory the processes share (libraries, for example) once for each of them, so they are more than the processes really take together. This goes for programs, containers and folded processes, in the GUI as well.

### GUI

![rigtop-gui: the same panels in a native window, with smooth graphs and meters, resizable and rearrangeable, here with the process tree, a libvirt virtual machine in the container column, and the interface's addresses](docs/images/rigtop-gui.png)

Drag panel borders to resize and panel titles to rearrange. Click a column header to sort, tick "tree" to show processes under their parents (the triangle before a name folds what is under it into one row with the totals, "fold all" does so everywhere), "by program" to add up the processes of the same name (click one to list its processes), "containers" for what each container uses (click one to list its processes), double-click a process (or right-click → "Details…") for its details, right-click a process to pause or resume it, change its priority, terminate or kill it (pausing and ending ask first) or for "Notify when it exits" (a desktop notification and an entry in the alert history; remote hosts need rigtop 0.19 or later), and pick the network interface from the list.

Zoom with Ctrl + mouse wheel, Ctrl + `+` / `-` / `0`, or the `A-` / `A+` buttons in the CPU panel title. The zoom level, the panel layout and the process list's sort, tree and checkboxes are restored on the next start (the process list's for every host); "panels…" shows or hides each panel (the others take the room), and "reset layout" brings back the default arrangement with every panel. The "graph" button next to them sets the time the graphs cover (fit to the width, or the last 1, 5, 15 minutes, 1, 6 or 24 hours), also restored on the next start. "alerts…" lists every host's alerts now, each with buttons to snooze it (1 hour, 1 day, until it clears), and their history as they appeared and cleared, kept between runs (in `~/.local/state/rigtop/`); it shows the number of new ones, in their color, until you look. A snoozed alert leaves the status dots, the cards and the notifications, also those of the TUI and `rigtop --watch` (they share the list), and is announced again if it is still there when the snooze ends. "sensors…" under the CPU cores (or a click on a sensor's name) opens a window listing every temperature and fan, to name or hide them; it saves `[sensors]` in the [configuration](#configuration) file.

When a new alert appears on any host (drive errors, a missing RAID device, failing SMART, a nearly full filesystem, a failed systemd service), the GUI shows a desktop notification, also while it is minimized. Alerts present at startup are not announced. `[notifications] level` in the [configuration](#configuration) picks `"critical"` (default), `"warning"` (also resyncs, filling filesystems, hot CPUs, GPUs and drives) or `"off"`; the thresholds are in `[alerts]`; `rigtop-gui --test-notification` shows a sample notification and plays the sound set for the first of the [widgets](#widgets) that has one, else the standard one.

## Widgets

Anything else you want on the same screen can go in a column of widgets on the right, next to the overview and the host views (in the TUI when the terminal is at least 120 columns wide). Hide and show it with "widgets" or "panels…" in the GUI, and `w` (or `v` then `w`) in the TUI, which keeps the choice as `[tui] show_widgets`. A widget is a built-in clock or any command, run every few seconds on the machine that displays it:

```toml
[[widgets]]
name = "Clock"
builtin = "clock"

[[widgets]]
name = "Rates"
command = "~/bin/rates.sh"   # run with sh -c (cmd /C on Windows)
interval_secs = 60           # default 5
timeout_secs = 10            # default 10
```

The command prints plain text (one row per line) or JSON rows, every field optional:

```json
{"rows": [
  {"label": "5h", "value": "42% · resets 14:30", "gauge": 0.42, "level": "ok"},
  {"value": "rigtop", "heading": true},
  {"label": "busy", "value": "2 subagents", "level": "warn"}
]}
```

`gauge` is a fraction drawn as a bar (green to red along its length, or in the row's color with `"gauge_style": "level"`, for amounts left), `level` one of `normal`, `dim`, `ok`, `warn`, `bad` (the color of the value, or of a heading), `label_level` the same for the label (dim when left out). A row with `"separator": true` draws a line. `hint` is more about the row, shown in the GUI when the pointer rests on it. When a run fails, the widget keeps the last rows and shows the last line of the command's stderr; when its JSON does not fit, e.g. an unknown `level`, the reason.

A command can also have changes announced, e.g. that a job is done or an agent waits for your answer. It lists what it watches next to the rows, always with the state right now, and rigtop compares the runs:

```json
{"rows": [],
 "watch": [
  {"id": "job-1", "state": "running"},
  {"id": "job-2", "state": "done", "notify": true, "title": "Backup", "text": "finished"}
]}
```

An item that gets into a state with `"notify": true` is announced once two runs in a row report it, unless it was like that when rigtop started. What the announcement does is up to the widget's settings, all off by default:

```toml
[[widgets]]
name = "Jobs"
command = "~/bin/jobs.py"
notify = true          # GUI: a desktop notification; TUI: one of the terminal, where it supports OSC 9
sound = true           # GUI: the system's notification sound, or a file, e.g. "~/bell.wav"; TUI: the terminal's bell
notify_min_secs = 60   # only after at least this long in states without "notify"
```

An item with `"urgent": true` is announced whatever `notify_min_secs` says. A sound file must be a WAV on Windows (write the path with `/`, or in single quotes); elsewhere the formats of `afplay` (macOS) and `pw-play` or `paplay` (Linux) work too. The standard sound takes its place when it cannot be played; `rigtop-gui --test-notification` lets you hear it.

Example: [`contrib/widgets/claude-code/`](contrib/widgets/claude-code/) shows Claude Code's usage limits, running sessions and subagents, and can tell you when a session has finished its turn or needs an answer. [`contrib/widgets/codex/`](contrib/widgets/codex/) (experimental) shows Codex's usage limits.

## Remote monitoring over SSH

Install rigtop on the remote hosts too, then list them in the configuration file or on the command line:

```toml
# ~/.config/rigtop/config.toml
[[hosts]]
name = "zefat"                 # also the ssh destination unless `ssh` is given

[[hosts]]
name = "nas"
ssh = "admin@nas.local"
command = "/usr/local/bin/rigtop --agent"
sections = ["storage", "cpu", "network"]   # what this host's overview card shows first
[hosts.alerts]                 # this host's thresholds, over those of [alerts]
filesystem_warning_percent = 95
drive_warning_celsius = 55
```

```sh
rigtop                          # TUI: hosts from the configuration
rigtop-gui --host hermon        # GUI: plus a host from the command line (repeatable)
```

In the GUI, **hosts…** (in the tab bar, or in the CPU panel title while only this machine is shown) adds, edits and removes hosts and can test the connection first. Changes are written to the `[[hosts]]` of the configuration file, so the TUI sees them too; the rest of the file is left as it is.

With more than one host, rigtop opens on an **overview** with one card per host, plus a tab per host (this machine included) for the full detail view. Cards show alerts (storage errors, failing SMART, degraded RAID, nearly full filesystems, hot CPUs, GPUs and drives) and then CPU, GPU, memory, the top processes, network and storage, in that order and as far as the card has room; room to spare goes to details (CPU model, GPU names, disk I/O) and then to CPU and network graphs. The cards of a row line up section by section. The process list is a table as wide as the card: the program names, then CPU, memory and, on hosts with a GPU, GPU use and VRAM; `[overview] process_columns` picks the columns (`"cpu"`, `"memory"`, `"gpu"`, `"vram"`, and also `"disk"`, `"user"` and `"command"`), shown as far as the card is wide enough. Change the default order with `[overview] sections`, per host with `sections`, or in the GUI with each card's "sections" menu. Whether this machine gets a card is `[overview] include_local` (or the checkbox in the GUI, `l` in the TUI). Cards follow the configured order; with `[overview] alerts_first = true` (or "alerts first" in the GUI), hosts that need attention come first: unreachable or with a critical alert, then with warnings, the others in their order. In the TUI, `Tab` and `0`-`9` switch between the overview and the hosts, and a terminal too small for the cards gets one line per host instead.

![rigtop-gui showing an overview of three hosts: a workstation training on two GPUs, a laptop on battery, and a NAS on a UPS flagged red for a drive with reallocated sectors, with a RAID resync, a nearly full filesystem and a ZFS pool; a clock and Claude Code widget on the right](docs/images/rigtop-gui-overview.png)

rigtop starts `rigtop --agent` on each remote host through your system's `ssh` (the built-in OpenSSH client on Windows), so `~/.ssh/config`, keys and `ProxyJump` work as usual. There is no daemon to run and no port to open; the agent exits when the connection closes, and rigtop reconnects by itself. While a host cannot be reached, its card, tab and title say for how long and since when (`offline for 5m (since 14:03)`). Hosts not shown in detail only send their top processes.

- Authentication must work without a prompt (key or agent), and the host key must already be known: connect once with `ssh <host>` first.
- Non-interactive SSH sessions often lack `~/.local/bin` (where the install script puts rigtop) and `~/.cargo/bin` on their `PATH` (zsh reads only `~/.zshenv` for them, bash usually nothing). When `rigtop` is not found there, rigtop tries `~/.local/bin/rigtop --agent`, then `~/.cargo/bin/rigtop --agent`, by itself. For other locations, set `command` for the host (or `--remote-command` for `--host`).
- A Windows host needs its OpenSSH server (Settings → System → Optional features) with cmd.exe as the default shell, which it is unless changed. Windows gives SSH sessions the system's `PATH` only, not the user's, where the Microsoft Store and Scoop put rigtop: when `rigtop` is not found there, rigtop tries the Store's copy (`%LOCALAPPDATA%\Microsoft\WindowsApps\rigtop.exe`), then Scoop's (`%USERPROFILE%\scoop\shims\rigtop.exe`), by itself. The Store's copy also answers while nobody is signed in on that PC.
- Killing processes on a remote host uses the SSH user's permissions.
- Each remote host's title shows the round trip of its link (`12ms`, measured every 5 seconds; yellow from 500 ms), to tell a slow connection or a struggling host. Hosts need rigtop 0.23 or later for it.
- A host whose rigtop is another version than yours says so in its title (`agent 0.8.2`); newer readings appear once it is updated. When it is older, `u` in the TUI or a click on that note in the GUI updates it to your version (`u` in the TUI's overview, or "update agents (N)…" in the GUI's tab bar, updates every such host at once): after you confirm, rigtop runs the release's install script over SSH (Linux and macOS hosts with curl or wget) and replaces the rigtop the agent runs, then reconnects. Copies from `cargo install` or a package manager are left alone, with the command to update them; Windows hosts update through the Microsoft Store or with Scoop.

## Alerts without a window (`rigtop --watch`)

`rigtop --watch` watches this machine and the configured hosts without a screen and runs a command of yours when an alert appears or clears, so a degraded RAID, a failing drive, a power failure or a host gone offline reaches you while no rigtop is open. The command gets the alert in its environment (`RIGTOP_HOST`, `RIGTOP_SEVERITY`, `RIGTOP_CHANGE` = `raised` / `cleared`, `RIGTOP_ALERT`, and `RIGTOP_MESSAGE` such as `[critical] nas: md0 (raid1) degraded`), so it can post to [ntfy](https://ntfy.sh), a chat webhook or mail:

```toml
[watch]
command = 'curl -s -d "$RIGTOP_MESSAGE" https://ntfy.sh/my-topic'
level = "critical"     # or "warning"
offline_after = "3m"   # a host unreachable this long is a critical alert
processes = ["train.py", "rsync"]  # also tell when these exit, on any host
```

`processes` names programs to announce the end of, by name or by a file in their command line (`train.py` for `python3 jobs/train.py`): each one found running is printed (`zefat: watching train.py (pid 1234)`), and its exit (`train.py (pid 1234) exited after 3h12m`, `RIGTOP_CHANGE` = `notice`) runs the command whatever the `level`. Remote hosts need rigtop 0.21 or later for it.

`rigtop --test-alert` runs the command once with a sample alert. Changes are printed with the time and kept in their own alert history, so a restart does not send them again; alerts already present when watching starts are sent. To keep it running as a systemd user service:

```ini
# ~/.config/systemd/user/rigtop-watch.service
[Service]
ExecStart=%h/.local/bin/rigtop --watch
Restart=on-failure

[Install]
WantedBy=default.target
```

```sh
systemctl --user enable --now rigtop-watch
loginctl enable-linger "$USER"            # keep it running while logged out
journalctl --user -u rigtop-watch -f      # what it sees and sends
```

A service has no SSH agent: remote hosts need a key without a passphrase (or `SSH_AUTH_SOCK` pointing at an agent). Run it on one machine only, or each one sends the same alerts.

## Linux

Most readings need neither extra software nor privileges: CPU, memory, processes, temperatures and fans (hwmon), network, disks, btrfs and md RAID, and laptop batteries. A few need a package or a permission:

| Reading | Needs | Debian / Ubuntu | Arch / CachyOS |
|---|---|---|---|
| NVIDIA GPUs | the driver's NVML library | comes with the NVIDIA driver | `nvidia-utils` |
| AMD / Intel GPUs | nothing (sysfs; per-process use from the driver's fdinfo, for processes of your own user); Intel's overall utilization is not available without privileges | | |
| Wi-Fi signal and rate | `iw` | `sudo apt install iw` | `sudo pacman -S iw` |
| SMART | `smartmontools` and a timer ([below](#smart-and-btrfs-scrub-results-optional)) | `sudo apt install smartmontools` | `sudo pacman -S smartmontools` |
| CPU power | read access to RAPL (below) | | |

### Listening ports

To see what uses a port, type it with its colon in the filter: `:8080` lists the processes that listen on 8080, besides those with that text in their command line. The details of a process list all its ports, brought up to date every 5 seconds. Remote hosts need rigtop 0.40 or later; macOS and Windows are not covered yet.

- Without root, Linux tells only which ports your own processes listen on. For the others the details say "unknown", not "none", and the filter says that the port is in use but its process not known. `sudo ss -ltnup` names it.
- Processes with a network of their own, such as those in most containers, are "unknown" too, and their ports are not found. A port a container publishes on the host usually belongs to a process of Docker's or Podman's.
- UDP has no listening state, so every UDP socket that is bound but not connected to one peer is listed, as in `ss -lu`. Those include clients such as browsers waiting for answers.

### CPU power (RAPL)

Since Linux 5.10 the CPU energy counters (`/sys/class/powercap/intel-rapl:*/energy_uj`, named so on AMD too) are readable only by root, because fine-grained power readings can leak secrets ([PLATYPUS](https://platypusattack.com/), CVE-2020-8694). A udev rule can let your admin group read them; replace `ADMIN_GROUP` with `sudo` on Debian/Ubuntu or `wheel` on Arch:

```sh
echo 'SUBSYSTEM=="powercap", KERNEL=="intel-rapl:*", RUN+="/usr/bin/chgrp ADMIN_GROUP /sys%p/energy_uj", RUN+="/usr/bin/chmod g+r /sys%p/energy_uj"' \
  | sudo tee /etc/udev/rules.d/90-rigtop-rapl.rules
sudo udevadm control --reload && sudo udevadm trigger --subsystem-match=powercap
```

Without it, AMD laptops show the APU's SoC power (`SoC`) instead, and other machines show `--`.

## Windows

Both `rigtop` and `rigtop-gui` run on Windows (see [Installation](#installation)). Builds of the latest `main` are also attached to the [CI runs](https://github.com/akivajp/rigtop/actions/workflows/ci.yml) (artifact `rigtop-windows-x86_64`).

What differs from Linux:

- Run `rigtop` in [Windows Terminal](https://aka.ms/terminal) (the default on Windows 11). In the older console window with a Japanese font, lines and symbols are drawn twice as wide and the screen breaks up.
- CPU load, memory, processes, network (with link speeds), drive capacity and per-drive I/O, and NVIDIA GPUs (via `nvml.dll` from the driver) work without extra software.
- Temperatures, fans, CPU power and drive health (wear, spare capacity, temperature) need hardware drivers that Windows does not ship. rigtop reads them from [LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor) when it is running (see below); otherwise only what Windows itself reports is shown, which is often nothing. Drives are named `disk0`, `disk1`... as in Disk Management.
- There is no load average and no disk busy percentage.
- Windows on Arm (the Microsoft Store, Scoop and the `aarch64-pc-windows-msvc` zip have native builds): built and tested on GitHub's Arm runners only, not yet on a PC. The GPUs of Arm PCs are not shown (GPU readings come from NVIDIA's library), and LibreHardwareMonitor may have few sensors for their processors.
- Windows has no signals: "kill" (`K`) ends the process immediately; "terminate" (`k`) asks the process's windows to close, like Task Manager's "End task", and reports when the process has no window (console programs, services).

![rigtop-gui on Windows with CPU temperatures, fans and CPU power read through LibreHardwareMonitor, an NVIDIA GPU, drives and network](docs/images/rigtop-gui-windows.png)

### Temperatures, fans and CPU power with LibreHardwareMonitor

In `rigtop-gui`, **set up…** next to the note in the CPU panel does steps 1 to 3 for you: it installs LibreHardwareMonitor with winget if needed, turns its web server on for this computer only (127.0.0.1) and starts it (the Microsoft Store's copy shows these steps instead). By hand:

1. Install it, together with the PawnIO driver it needs for CPU sensors (Windows asks for administrator approval for the driver):
   ```powershell
   winget install LibreHardwareMonitor.LibreHardwareMonitor
   ```
   (Or download `LibreHardwareMonitor.zip` from its [releases](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/releases), unblock it in the file's Properties, and extract it.)
2. Run `LibreHardwareMonitor` from a new terminal (or the extracted `LibreHardwareMonitor.exe`) and allow it to run as administrator.
3. Turn on **Options → Remote Web Server → Run** (port 8085). rigtop reads `http://127.0.0.1:8085/data.json` and picks the values up within 10 seconds; until then, the CPU panel shows a note.
4. Optionally enable **Options → Run On Windows Startup** and **Start Minimized**.

The web server must not require authentication. Its port can be reached from other machines unless Windows Firewall blocks it. For another address or port, set `[lhm] url` in the [configuration](#configuration); `url = ""` turns this off. NVIDIA GPUs keep coming from the driver, not LibreHardwareMonitor.

## SMART and btrfs scrub results (optional)

SMART data and btrfs scrub results are readable only by root, and rigtop never runs as root or loosens device permissions. Instead, a root systemd timer collects them every 10 minutes into world-readable files under `/var/lib/rigtop/`, and rigtop reads those:

- `smart/<device>.json`: `smartctl -j -a` for every drive (sleeping disks are not woken up)
- `btrfs/scrub.status.<fsid>`: copies of btrfs-progs' scrub status, shown as when data was last verified

```sh
sudo apt install smartmontools   # Arch: sudo pacman -S smartmontools
sudo "$(command -v rigtop)" --install-collector
```

`--install-collector` writes the script and the systemd units (the files in [`contrib/collect/`](contrib/collect/)), starts the timer and collects once right away; `--uninstall-collector` removes them and the collected files. The full path is needed because `sudo` usually does not search `~/.cargo/bin`. From a checkout, the same by hand:

```sh
sudo install -m 755 contrib/collect/rigtop-collect /usr/local/libexec/
sudo install -m 644 contrib/collect/rigtop-collect.service contrib/collect/rigtop-collect.timer /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now rigtop-collect.timer
```

The SMART files include drive serial numbers.

## UPS (Network UPS Tools)

On a machine that runs [Network UPS Tools](https://networkupstools.org) (NUT) for its UPS, rigtop reads the UPS from NUT's `upsd` at its default address, `127.0.0.1:3493`: no root and nothing else to install. The CPU panel shows the charge and the power drawn next to the CPU and GPU power (`UPS 100% 73W`); in the GUI, its tooltip adds the model, how long the battery would last, the load and the mains voltage. A power failure is an alert: running on battery, and a low battery then, are critical (`UPS: on battery (72%)`); a battery to replace, an overload and lost readings are warnings. `rigtop --watch` can pass them on.

A machine whose UPS is plugged into another one (a NUT client) can read it from there: set `[ups] address = "nas:3493"` in its [configuration](#configuration), and let that upsd listen on the network (`LISTEN` in `upsd.conf`; by default it only accepts connections from its own machine). `address = ""` turns it off. Remote hosts need rigtop 0.30 or later for it.

## Configuration

`~/.config/rigtop/config.toml` (`%APPDATA%\rigtop\config.toml` on Windows; `%LOCALAPPDATA%\Packages\C2B504BA.rigtop_1raghr5p0ryyw\LocalState\config.toml` for the Microsoft Store's copy). "config…" in the GUI opens it in the default app (Notepad on Windows when nothing else opens `.toml` files) or shows its folder, and `rigtop --edit-config` opens it in `$VISUAL` or `$EDITOR` and checks it afterwards; both first create it with every setting commented out at its default if there is none. Every setting is optional. Edits apply while rigtop runs, within a second: hosts added to `[[hosts]]` connect and removed ones disconnect (the others keep their history), and widgets restart. If the file cannot be read, rigtop says so until it can, and keeps the settings it has. `[[hosts]]` is described under [Remote monitoring over SSH](#remote-monitoring-over-ssh), `[[widgets]]` under [Widgets](#widgets).

```toml
[sampling]
# Time between samples of every host ("500ms", "2s", ...). --interval-ms
# wins over it, and the TUI's `+` and `-` change it until rigtop quits.
interval = "1s"

[overview]
# What the host cards show, most important first, and in which columns
# ("disk", "user" and "command" too).
sections = ["cpu", "gpu", "memory", "processes", "network", "storage"]
process_columns = ["cpu", "memory", "gpu", "vram"]
processes = 10          # processes per card
include_local = true    # a card for this machine
alerts_first = false    # true: hosts that need attention first

[sensors]
# Names for sensor channels, keyed by the channel key rigtop shows.
labels = { "nct6686:nct6683.2592/fan1" = "CPU fan" }
# Channels to hide, e.g. unconnected thermistors reading -40 °C.
hidden = ["nct6686:nct6683.2592/temp4"]

[smart]
dir = "/var/lib/rigtop/smart"

[btrfs]
scrub_dir = "/var/lib/rigtop/btrfs"

[alerts]
# When readings become alerts (0 turns one off).
filesystem_warning_percent = 90
filesystem_critical_percent = 97
filesystem_full_warning_hours = 24  # full this soon at the last half hour's rate
cpu_warning_celsius = 96    # hottest CPU reading
gpu_warning_celsius = 85
gpu_memory_warning_celsius = 100  # VRAM junction (GDDR6X slows down at 110)
drive_warning_celsius = 70  # SMART or NVMe sensor
network_errors_warning = 1  # network interface errors in the last hour (Linux): cable, port, transceiver
memory_warning_percent = 90 # memory in use (without cache, nor the ZFS ARC it can free)
swap_warning_percent = 0    # swap in use, e.g. 80; off: full swap alone slows nothing down
memory_ecc_corrected_warning = 1  # corrected ECC errors since boot (Linux EDAC); uncorrected ones are critical
gpu_memory_warning_percent = 0  # VRAM; off: PyTorch, JAX etc. reserve most of it
memory_pressure_warning_percent = 10  # time tasks waited for memory, last minute (Linux)
io_pressure_warning_percent = 30      # time all tasks waited for I/O, last minute (Linux)
ignored_units = []          # failed systemd units not to warn about, e.g. ["foo.service"]

[notifications]
# rigtop-gui: desktop notifications for new alerts ("critical", "warning" or "off").
level = "critical"

[updates]
# Look for new releases on github.com, at startup and every interval
# ("30m", "6h", "1d", "1h30m", ...; at least a minute).
check = true
interval = "1h"
notify = true   # rigtop-gui: desktop notification for a new release

[watch]
# rigtop --watch: a command run when an alert appears or clears on any host.
command = ""           # e.g. 'curl -s -d "$RIGTOP_MESSAGE" https://ntfy.sh/my-topic'
level = "critical"     # or "warning" ("off" runs nothing)
cleared = true         # also when an alert goes away
interval = "10s"       # time between samples of each host
offline_after = "3m"   # a host unreachable this long is a critical alert ("0s" turns it off)
timeout = "30s"        # a run taking longer is stopped
processes = []         # programs to announce the exit of, e.g. ["train.py"]

[appearance]
palette = "default"  # or "colorblind": states and meters in blue, yellow and red instead of green, yellow and red

[tui]
# Boxes of the host view not to draw (also toggled with `v`).
hidden_panels = []   # e.g. ["gpu", "network"]
show_widgets = true  # the widget column (`w`)
colors = "truecolor" # or "256", for terminals without 24-bit colors (--colors wins over it)
# The process table as the keys leave it, kept by rigtop: the sort column
# ("pid", "name", "threads", "user", "container", "memory", "cpu", "disk",
# "gpu", "vram"), the tree (`e`), kernel threads (`t`), containers (`C`),
# processes added up by name (`G`).
sort = "cpu"
tree = false
kernel_threads = false
containers = false
groups = false

[network]
# The network panel shows the interface's addresses (IPv4, then the first
# IPv6 one; all of them in the GUI's tooltip). The TUI's `i` and the GUI's
# "IP" hide them for the moment.
show_addresses = true
# Also look up each host's public IPv4 address, from that host, with a
# service answering with the caller's address (off: it contacts a third
# party; see Privacy).
public_ip = false
public_ip_url = "https://api.ipify.org"
public_ip_interval = "30m"

[gpu]
# An integrated GPU on a host that also has a discrete one: "compact" (one
# line in the host view, none on overview cards), "hide", or "full".
# A host with only an integrated GPU always shows it in full.
integrated = "compact"
# Memory and hotspot temperatures of GeForce cards come from NvAPI, whose
# thermal queries NVIDIA does not document (read-only); false turns it off.
nvapi = true

[lhm]
# Windows: LibreHardwareMonitor's web server ("" to disable).
url = "http://127.0.0.1:8085/data.json"

[ups]
# Network UPS Tools' upsd ("" to disable; the port is 3493 if left out).
address = "127.0.0.1:3493"
```

## Code signing policy

Code signing of the Windows releases through the [SignPath Foundation](https://signpath.org) has been applied for; until it is approved, releases are unsigned. Once approved: free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).

- **What is signed**: `rigtop.exe` and `rigtop-gui.exe` in the Windows release archive, built by GitHub Actions ([`release.yml`](.github/workflows/release.yml)) from the tagged source of this repository. Nothing built elsewhere is signed, and every signing request is approved by hand.
- **Team**: [Akiva Miura (@akivajp)](https://github.com/akivajp) is the author, reviewer and approver. Changes from others come as pull requests and are reviewed before they are merged.

### Privacy

rigtop collects no telemetry. It connects only to:

- the hosts you list for remote monitoring, through your own `ssh`;
- LibreHardwareMonitor on this machine (Windows, `[lhm] url`);
- Network UPS Tools' upsd at `[ups] address` (this machine by default), for the state of a UPS;
- github.com, to see whether a new release is out, at startup and every hour. It only asks which release is the latest and sends nothing about your machine; `[updates] check = false` in the [configuration](#configuration) turns it off. An update you choose to install is downloaded from github.com. The Microsoft Store's copy does neither: the Store brings its updates.
- only if you turn on `[network] public_ip` (off by default): the service in `public_ip_url` (api.ipify.org by default), from each monitored host, every 30 minutes, to learn the host's public address. Like any web request, it shows the service that address.

Widgets run the commands you configure. Updating rigtop on a remote host (when you ask) makes that host download the release from github.com.

Process command lines are shown with secrets hidden: values of options and variables named like a key, token or password (`--api-key`, `HF_TOKEN=`), passwords and tokens in URLs (`?token=`), the same names in JSON arguments, and authorization headers become `[redacted]`. A monitored host hides them before sending its processes over SSH. This is a best effort: a secret under an unusual name still shows.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
