# Changelog

All notable changes to rigtop are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/) (before 1.0, minor versions may
include breaking changes).

## [Unreleased]

## [0.42.0] - 2027-01-03

### Added

- TUI: while typing a filter, `Ctrl+W` deletes a word, `Ctrl+U` everything,
  and `↑` `↓` select a process.
- TUI: the process details scroll with `PgUp` and `PgDn` when they do not fit,
  and so do the current alerts in the alerts window as you pick one.
- TUI: the overview shows one line per host when the terminal is too small for
  the cards, and the tab bar moves along so that the open tab is in sight.

### Changed

- TUI: until you select a process, the top row stays the selected one as the
  list changes; `Home` returns to that.
- TUI: on a narrow terminal, the boxes are stacked instead of squeezed side by
  side, and the process table drops columns rather than cutting numbers.
- `rigtop` says when the file given with `--config` does not exist, and, when
  not started in a terminal, that it needs one.

### Fixed

- TUI: the selection stuck to the process that was on top at the start, so
  `k` could be about a process you had not picked.
- TUI: keys pressed with Ctrl or Alt acted as the plain key (`Ctrl+K` asked to
  kill) or were typed into the filter.
- TUI: process keys now say so when the process list is hidden.
- TUI: a mouse click or the wheel no longer reaches the process list behind
  the help, the alerts or a question, and snoozing stays on the alert you
  picked when the list changes.
- TUI: messages (e.g. why a host does not connect) were cut without a sign when
  too long, and did not show at all in the overview or with the process list
  hidden. The error of a configuration file says what is wrong in which
  line, and stays until the file is fixed (the GUI's has the reason too).
- TUI: `u` on a host that is not connected, or does not tell its version, says
  why there is nothing to update.
- `rigtop --watch`: the time the computer slept no longer counts as silence of
  the hosts, which raised "unreachable" alerts on waking up.
- Widgets: a command whose JSON does not fit (e.g. an unknown `level`) showed
  the raw JSON; the widget now says what is wrong. `null` counts as left out,
  and numbers are taken where text is expected.

### Security

- More secrets in process command lines are hidden: tokens in URLs
  (`?token=`), in JSON arguments, and under names that end in a word such as
  `password` or `token` without a separator (`PGPASSWORD=`).

## [0.41.0] - 2026-12-27

### Added

- Widgets can announce changes: a command lists what it watches (`watch` in
  its JSON), and `notify`, `sound` and `notify_min_secs` of the widget turn on
  a desktop notification and a sound in the GUI, or the terminal's in the TUI.
  `sound` is `true` for the system's notification sound, or a sound file.
  The Claude Code widget uses it to tell when a session has finished its turn
  or needs an answer.
- Desktop notifications on Windows, for alerts, new releases and widgets.
- `contrib/widgets/codex/` (experimental): a widget with Codex's usage limits,
  read from its session records.
- The process list shows which model an inference server serves, and on which
  port, before its command (vLLM and its workers, SGLang, `llama-server`, Text
  Generation Inference, `mlx_lm.server`); the process details have it as
  "Serves". Read from the command line, so not for Ollama.
- `[appearance] palette = "colorblind"`: states, meters and graphs run from
  blue over yellow to a pinkish red instead of from green to red, in the TUI
  and the GUI.

## [0.40.0] - 2026-12-27

### Added

- Processes added up by program, i.e. by name (`G` in the TUI, "by program" in
  the GUI): how many, CPU, memory, disk, GPU and VRAM. `Enter` or a click lists
  the processes of one. Kept as `[tui] groups`.
- The process tree folds: `Space` for the selected process and `E` for all in
  the TUI, the triangles and "fold all" in the GUI. A folded process shows
  what it and the processes under it use together, and how many those are;
  ending, pausing and renicing still reach only the process itself.
- `--colors 256`, or `[tui] colors = "256"`, draws the TUI in the 256-color
  palette, for terminals without 24-bit colors (macOS's Terminal before
  macOS 26).
- What listens on a port (Linux): `:8080` in the filter also finds the
  processes listening on 8080, and the process details list the ports of a
  process. Without root the ports of other users' processes cannot be matched;
  they show as "unknown" rather than "none", like those of processes with a
  network of their own (containers).
- A `!` in front of the filter leaves processes out: `!firefox` lists all but
  what `firefox` finds.
- `[alerts] swap_warning_percent` warns when this much of the swap is in use
  (TUI, GUI and `--watch`). Off by default.

### Fixed

- Long intervals (`[sampling] interval` and `[watch] interval`): from 20 s on,
  remote hosts never connected ("no data from the agent (timed out)"), as the
  agent took its first sample a whole interval late; hosts showed as stale
  between two samples; `--watch` reported hosts as unreachable when the
  interval was longer than `offline_after`; and `+` in the TUI made an
  interval above 10 s shorter (`-` one below 250 ms longer).
- Text that is not UTF-8 no longer hides what comes with it: a login message
  of a remote host (the host never connected), a UPS's model name (no UPS
  shown), a mount point (btrfs filesystems without theirs) and process names
  Linux cut in the middle of a character (no thread count and nice value).
- A `[watch] command` or widget command that leaves a program running in the
  background held up everything after it, beyond its timeout: later alerts
  were not sent. Output that is not UTF-8 is shown instead of nothing.
- Saving settings (`v` and the process table in the TUI, hosts and sensors in
  the GUI) replaced a symlinked `config.toml` (dotfiles) with a plain file,
  and made a private one readable by others. If the link leads to a place
  that cannot be written to, the settings are no longer saved, and a message
  says so.
- Updating rigtop on a host (`u`) where Homebrew installed it replaced
  Homebrew's link instead of pointing to `brew upgrade rigtop`.
- An update to a release that does not run on the system (glibc older than
  2.35) replaced the working copy before it found out. `install.sh` now tries
  the new program first and changes nothing if it does not start.
- Editing the list of hosts while rigtop asked whether to update one could
  make "yes" update another host.
- The process details no longer crash on an impossible run time sent by a
  remote host, and a widget with a huge `interval_secs` (to run it only once)
  shows its output.
- Absurd numbers from a remote host no longer make error counts of btrfs and
  ZFS devices wrap round to "no errors", nor stop the agent (an endless time
  between lookups of the public address).
- Two rigtops saving settings or snoozed alerts at the same moment could mix
  their files or lose the change.
- Alerts that lasted through a restart were sent again when the alert history
  had been trimmed since they appeared (after 1000 events).
- Every setting went back to its default for a moment when an editor saved the
  configuration by emptying the file first. Edits are read once the file has
  stopped changing.
- `zpool`, which hangs while a pool is suspended, no longer stops every other
  reading of that host; nor do `systemctl` and `iw` when systemd or a Wi-Fi
  driver does not answer.
- Linux: a mount that does not answer (sshfs or rclone after the connection
  broke) no longer stops every reading of that host, or rigtop from starting.
  It keeps its last numbers.
- A damaged time in the alert history no longer stops the program.

### Changed

- Local times come from the `jiff` crate, as `chrono` is no longer maintained
  (RUSTSEC-2026-0543). They look the same.

## [0.39.0] - 2026-12-23

### Added

- `[sampling] interval` in the configuration sets the time between samples of
  `rigtop` and `rigtop-gui` ("500ms", "2s", ...), for launchers that cannot
  pass `--interval-ms`, which still takes precedence. Edits apply while
  rigtop runs. Durations in the configuration now take milliseconds (#16).
- TUI: a storage box too short for its lines says how many are left out,
  instead of dropping RAID arrays and ZFS pools silently.

### Changed

- Many CPU cores in little room are drawn as one bar per core (with the
  core's readings on hover in the GUI). The GUI cut the last row of the core
  grid in half; the TUI's CPU box could fill the terminal.
- The memory meters of what is free or can be freed (Avail, Cached, ARC,
  Free) have one calm color: they turned red the more memory was available.
- The remaining time of an md resync is in hours and minutes ("eta 8h19m").
- TUI: the process list of an overview box gets shorter (down to three) before
  the sections below it are left out, so a low terminal still shows the disks
  of a NAS.
- TUI: names cut off in the process table end in "…"; the CPU graph keeps a
  column away from the readings next to it; the hints in the tab bar are left
  out whole when they do not fit.
- GUI: the readings on top of the CPU and network graphs have a shade behind
  them, the network interface's label is in front of its list, and "config…"
  looks like the buttons next to it.
- GUI: a host without a GPU has no empty GPU panel; the others take its room.

### Fixed

- TUI: without the CPU graph (e.g. 32 cores on 80 or 100 columns), the last
  row of the core grid was missing, so every fifth or sixth core did not show.

### Security

- Updated serde_json (RUSTSEC-2026-0649, -0650, -0659), which reads what the
  agents of remote hosts send, and url (RUSTSEC-2026-0592).

## [0.38.0] - 2026-12-21

### Added

- GPU memory (VRAM junction) and hotspot temperatures, next to the VRAM bar
  and on overview cards. NVIDIA: NVML's memory temperature on data-center
  cards; on GeForce cards (where NVML has none) the driver's NvAPI on Linux,
  through thermal queries NVIDIA does not document (read-only, no root;
  `[gpu] nvapi = false` turns them off). AMD: amdgpu's `mem` and `junction`
  sensors. A memory temperature of 100 °C or more is a warning
  (`[alerts] gpu_memory_warning_celsius`).
- Secrets in process command lines are hidden (`[redacted]`): values of
  options and environment variables named like a key, token or password
  (`--api-key`, `--hf-token=`, `HF_TOKEN=`), passwords in URLs and
  authorization headers. A remote host hides them before sending its
  processes over SSH.
- ECC errors of the system memory since boot (Linux EDAC), in the memory
  panel's title ("ECC ok", "ECC 3 corrected"). Uncorrected errors are
  critical; corrected ones are a warning from
  `[alerts] memory_ecc_corrected_warning` (1 by default, 0 turns it off).
- Errors of a network interface in the last hour (Linux: receive and
  transmit errors, such as CRC errors from a bad cable) are a warning
  (`[alerts] network_errors_warning`, 1 by default), and show next to the
  link speed of the interface on display ("err 12").

## [0.37.0] - 2026-11-28

### Changed

- Windows: `winget install rigtop` installs the Microsoft Store package
  (through winget's `msstore` source), now the one way to get rigtop with
  winget. The separate winget-pkgs package (never published) is withdrawn.
- GUI: an overview card has a red border while its host is unreachable or
  has a critical alert (#10).
- A pressure stall reading marked as an alert shows the figure the alert is
  on (memory: "some" over a minute, I/O: "full" over a minute), so it matches
  the alert's text. It could read "io 0%" in yellow once a stall had ended,
  while the minute's average was still over the threshold.
- GUI: the buttons of the LibreHardwareMonitor window and of the confirmation
  before a signal are lowercase, like those of the other windows.

### Fixed

- Alerts of numbered devices no longer get mixed up: snoozing "GPU 0 at 88°C"
  also snoozed GPU 1, and an alert of `nvme1n1`, `md1` or `/mnt/disk2` could
  be taken for the one of `nvme0n1`, `md0` or `/mnt/disk1`. Snoozes made with
  an earlier version end, as their alerts now have other keys.
- A btrfs scrub that found errors without correcting any no longer reads
  "corrected 0 errors".
- GUI: saving hosts or sensor names no longer reloads the configuration file
  it just wrote.
- `rigtop --watch`: a snooze of a remote host's alerts also covers the
  "unreachable" alert raised before the host ever answered.
- GUI: on a narrow network panel, an interface's rates move to the tooltip
  of its name instead of running past the panel's edge.
- TUI: on a narrow terminal, the key hints under the process list end
  between two hints instead of in the middle of one.

## [0.36.2] - 2026-11-23

### Fixed

- GUI: graphs no longer shimmer while they move. One sample took 2 points,
  which is not a whole number of pixels when the window is zoomed or the
  display is scaled (2.76 pixels at 138%), so peaks grew and shrank and
  slopes widened and narrowed on every update. A sample now takes a whole
  number of pixels.
- GUI: a graph over a time span (1m to 24h) covers that span over its whole
  width. It showed only the newest half.

## [0.36.1] - 2026-11-23

### Fixed

- Graphs over a time span (1m to 24h) no longer stretch and shrink on every
  update. Their columns are now fixed in time, so a finished column keeps its
  value and only moves left; before, every new sample shifted all the column
  boundaries, and peaks and the network graph's scale changed with them.

## [0.36.0] - 2026-11-22

### Added

- Widgets: a row can carry a `hint`, which the GUI shows when the pointer
  rests on the row.
- Claude Code widget: with claude-spillway 0.10, the weekly limit of Fable
  alone (`fable`), and the limits of every Claude account that goes through
  it, each under the account's name (`RIGTOP_CLAUDE_ACCOUNTS=current` keeps
  to the one used most recently).
- Claude Code widget: the sessions of every account's configuration
  directory, not only `~/.claude`: those in claude-spillway's
  `accounts.profiles`, or in `RIGTOP_CLAUDE_CONFIG_DIRS`. A session's hint
  names its account.

### Changed

- Claude Code widget: a quota window shows how long until it resets
  (`61% left · 4h23m`, `83% left · 6d15h`) instead of the time of day, which
  was cut off for the weekly window. The time of the reset is in the row's
  hint; `RIGTOP_CLAUDE_RESET=clock` swaps the two (and the time of day comes
  without the weekday when the reset is within 24 hours).

### Fixed

- TUI: the two lines under the CPU cores no longer run off the box when it is
  narrow (with the widget column, for one): the 5- and 15-minute load
  averages, the fans, the clock and further temperatures give way, in that
  order, before the CPU temperature, the power, the battery or the UPS.
- TUI overview: mount points get a column as wide as the longest one
  (`/boot/efi` rather than `/bo…`), and the hint "l: toggle this machine"
  leaves the corner of the box below it.

## [0.35.1] - 2026-11-13

### Fixed
- The overview's cards in the GUI no longer flicker: at some window sizes
  and zoom levels, a row of cards changed its layout with every frame, its
  CPU graph growing and shrinking or coming and going. Each card counted
  its graphs (rounded to the pixel grid) as text it had to make room for,
  so each frame's layout undid the one before.
- A card's title leaves out what does not fit next to the host name (the
  host's own name first, then the uptime, the SSH round trip, the agent's
  version and "reboot needed"); the host name's hover text lists it. These
  notes were drawn over the host name on narrow cards, and past the card's
  edge they moved the whole card over its neighbor.
- A new zoom or window size no longer shows one frame laid out for the old
  one: the overview lays the frame out again before it is shown.

## [0.35.0] - 2026-11-13

### Added
- Windows on Arm: native builds of `rigtop` and `rigtop-gui`, as a zip
  (`aarch64-pc-windows-msvc`), from Scoop, and in the Microsoft Store's
  package (Arm PCs ran the x64 build under emulation). Built and tested on
  GitHub's Arm runners only, not yet on a PC; the GPUs of Arm PCs are not
  shown (GPU readings come from NVIDIA's library).

## [0.34.0] - 2026-11-12

### Added
- `[overview] process_columns` picks the columns of the process list on the
  overview's cards, next to the program names: `"cpu"`, `"memory"`, `"gpu"`
  and `"vram"` by default (the GPU ones on hosts with a GPU), and also
  `"disk"` (I/O), `"user"` and `"command"`. A card shows as many as it is
  wide enough for; they come in the order of the host view's table.

### Changed
- The process list of an overview card is a table as wide as the card, with
  columns that stay where they are, in the GUI and the TUI. In the GUI the
  columns were sized by the names shown, so every column moved from one
  update to the next as the longest name came and went, and the list
  filled only half of the card; in the TUI it was 36 characters wide
  whatever the box's width. Now the numbers are in fixed, right-aligned
  columns at the right edge and the program names take the rest; GPU use
  joins VRAM by default. In the GUI, rows are faintly striped and a name
  cut short shows whole on hover.

## [0.33.0] - 2026-11-12

### Added
- rigtop is on the Microsoft Store
  (<https://apps.microsoft.com/detail/9n6jmv1qndck>), the recommended way to
  install it on Windows 11: signed, and updated by the Store. The README
  says what differs in the Store's copy.
- The Store's texts and screenshots live in `packaging/msix/store/` and go
  to the Store through its submission API: each tag makes a draft
  submission with the new package, and the Microsoft Store workflow
  (`msstore.yml`) commits it. No secret is stored (GitHub OIDC, through
  akivajp/msstore-submit).

### Fixed
- A Windows host whose rigtop comes from the Microsoft Store or Scoop could
  not be monitored over SSH: Windows gives SSH sessions the system's `PATH`
  only, not the user's, where both put rigtop. When `rigtop` is not found
  on a Windows host, rigtop now tries the Store's copy
  (`%LOCALAPPDATA%\Microsoft\WindowsApps\rigtop.exe`) and then Scoop's
  (`%USERPROFILE%\scoop\shims\rigtop.exe`), as it tries `~/.local/bin` and
  `~/.cargo/bin` elsewhere. Checked against a Windows 11 with the Store's
  package, also with nobody signed in there.
- A Windows in another language than English (checked with Japanese) that
  did not find `rigtop` was not recognized as such: the host stayed at
  "connection closed (exit status: 1)", since cmd.exe's message is in the
  system's code page and its bytes ended the reading of the errors. It now
  says that rigtop was not found, and where it looked.

## [0.32.0] - 2026-11-09

### Added
- An MSIX package for the Microsoft Store (`packaging/msix/`, built by the
  release workflow as the artifact `store-msix`, not attached to the GitHub
  release). It has the GUI in the Start menu and the terminal version as the
  command `rigtop`. From the package, rigtop keeps its
  configuration file and alert histories in the package's `LocalState`
  folder (where an editor can see them), does not look for new versions
  (the Store updates it), and "set up…" explains how to set up
  LibreHardwareMonitor instead of installing it.

### Changed
- The Windows executables carry the Visual C++ runtime (static linking), so
  they start on a fresh Windows without the Visual C++ Redistributable
  (`VCRUNTIME140.dll`).
- `--demo` no longer looks for new releases: there is nothing to update in
  the showcase, and its notice ended up in screenshots taken with an older
  build.

## [0.31.0] - 2026-11-08

### Added
- Per-process use of AMD and Intel GPUs (Linux): Gpu% and VRAM in the
  process table, the details and the per-container summary, from the
  drivers' fdinfo (amdgpu, i915 and xe; no root, for processes of the user
  rigtop runs as). A process's Gpu% is its busiest engine (3D, compute,
  video encode or decode), like the GPU column of Windows' Task Manager,
  so a hardware transcoding job shows up. Open files are listed every 5
  seconds to find the GPU descriptors, which added about 0.04% of a CPU
  core on a desktop with 830 processes. Checked with a VAAPI encode on a
  Radeon iGPU (100%, as the driver's counters show) and on a Radeon 780M
  laptop. Remote hosts need rigtop 0.31 for it.

### Changed
- The process list keeps its sort column and order, the tree view and the
  kernel threads and containers choices between runs, for every host: the
  TUI writes them to `[tui]` of the configuration file as the keys change
  them (`sort`, `sort_descending`, `tree`, `kernel_threads`,
  `containers`; an edit to the file applies at once), the GUI with its
  window state.
- NVIDIA GPUs: a process's Gpu% is also its busiest engine, the video
  encoder and decoder counting next to the SMs, so an NVENC transcode
  shows 50% (its encoder) instead of 13% (its SMs).

### Fixed
- ZFS hosts looked out of memory: Linux counts ZFS's read cache, the ARC,
  as memory in use, and since OpenZFS 2.3 the ARC may grow to nearly all
  of it, so the memory bars filled up and `memory 90% used` warnings went
  off on idle NAS boxes. The part of the ARC it would give back (above
  `zfs_arc_min`) now counts as available, not used, as htop and btop do,
  and the ARC gets its own row in the host view's memory panel (read from
  `/proc/spl/kstat/zfs/arcstats`, no root needed). Checked in a virtual
  machine with OpenZFS 2.2: with a 936 MiB ARC, memory in use went from
  65% to 20%. Remote hosts need rigtop 0.31 for it.

## [0.30.0] - 2026-11-08

### Added
- UPSes, from Network UPS Tools' `upsd` (its plain-text protocol at
  `127.0.0.1:3493` by default, `[ups] address`; no root, nothing more to
  install): the charge and the power drawn next to the CPU and GPU power
  (`UPS 100% 73W`, `UPS on battery 72% 25m` during a power failure), in
  overview cards too, with the model, runtime, load and mains voltage in
  the GUI's tooltip. Running on battery, and a low battery then, are
  critical alerts that last the whole power failure; a battery to replace,
  an overload, the bypass, the output off and lost readings are warnings.
  A UPS read before stays listed with "no data" while upsd does not
  answer. The demo's NAS has a UPS. Remote hosts need rigtop 0.30 for it.
  Checked against NUT 2.8's upsd with its dummy-ups driver.
- TUI: `?` (or `F1`) lists the keys that work on the screen shown, in two
  columns on a small terminal; any key closes the list. The tab bar and
  the process box's hints point to it.
- TUI overview: `u: update agents (N)` in the tab bar when remote hosts run
  an older rigtop, like the GUI's button (`u` already updated them all).
- The container column names virtual machines too: libvirt's (QEMU/KVM,
  checked with a libvirt domain) and other machines registered with
  systemd-machined, and Proxmox VE's guests by their id (`vm 100`,
  `ct 101`; from the cgroups Proxmox VE uses, not yet tried on a Proxmox
  host). The per-container summary adds them up like containers. The
  demo's workstation runs a virtual machine.

### Fixed
- GUI overview in a narrow window (below about 1250 px with the widget
  column, 870 px without): cards no longer reach past the window or under
  the widget column, and the buttons of the tab bar move to a line below
  the tabs instead of being drawn over them. A long value (`12% 1.5G/2.0G
  53°C`) no longer pushes a card wider than the others.
- GUI: a short memory panel leaves out rows (Free, then Cached) instead of
  cutting the last one in half, and a narrow process panel moves its
  checkboxes to a second line instead of past its edge.
- TUI storage box in a narrow column (e.g. a 120-column terminal with the
  widget column): drive rows were cut at its edge, hiding the SMART state
  and turning `59°C` into `59`. Rows now leave out the least useful parts
  first (wear, the age of a recent result, the number of btrfs devices;
  the request time for every drive at once, so the columns line up);
  healthy drives that still do not fit share one line (`SMART ok · 3
  drives · wear 3-4%`), and a drive with a problem gets a line of its own
  under its row. Device names line up at the longest one.
- TUI: GPU names were cut at 22 characters however wide the box; they now
  take the room the readings leave, so a narrow box shows every reading
  (`fan 30%` was cut to `fan 3`) and a wide one the whole name. The
  interface list of the network box shortens a long Wi-Fi link instead of
  cutting the rates.
- Windows: "config…" → "open the file" opens the file in Notepad when no
  app is associated with `.toml` files, as the README says. Windows
  showed its "choose an app" dialog instead, as ShellExecute reports
  success then; the association is now looked up first.

## [0.29.0] - 2026-11-06

### Added
- The CPU clock in the host view, as "Clock 1.9/5.7GHz": the average
  over the cores, then the fastest one (idle cores pull the average down;
  the fastest shows whether the CPU boosts). The core grid still shows
  each core's clock when its cells have room.

## [0.28.0] - 2026-11-05

### Added
- The network panel shows the interface's addresses (IPv4, then the
  first IPv6 one with how many more; all of them in the GUI's tooltip),
  for remote hosts too. `i` in the TUI and "IP" in the GUI hide them, e.g.
  for a screenshot (`[network] show_addresses` sets the default). The
  demo shows addresses reserved for documentation.
- `[network] public_ip = true` (off by default) also shows each host's
  public IPv4 address, looked up from that host every 30 minutes
  (`public_ip_interval`) with `public_ip_url` (api.ipify.org by default)
  through the system's `curl`. Remote hosts need rigtop 0.28 for it.

### Changed
- Claude Code widget: rows are indented like a tree (a session's status
  under its project, its `ctx` and subagents under the session), busy
  sessions show how long they have been working, and working sessions
  (busy, or waiting on background work) are listed the longest at it
  first.

## [0.27.0] - 2026-11-05

### Changed
- An integrated GPU on a host that also has a discrete one (e.g. the Radeon
  graphics of a Ryzen desktop next to an NVIDIA card) takes one line in the
  host view's GPU panel instead of its meters and graph, and is left out of
  overview cards, so the discrete GPUs get the room. `[gpu] integrated`
  chooses `"compact"` (the default), `"hide"` or `"full"` (as before). A
  host with only an integrated GPU shows it in full; its alerts are kept.

## [0.26.2] - 2026-11-01

### Changed
- GUI overview: the cards of a row line up like in the TUI, each section
  starting at the same height on every card; detail rows and graphs are
  sized for the whole row. Lines that wrap are measured and taken into
  account on the next frame.

## [0.26.1] - 2026-11-01

### Changed
- TUI overview: the cards of a row line up, each section (alerts, CPU,
  GPU, memory, processes, network, storage) starting on the same line in
  every card, padded to the card that needs the most rows; graphs get the
  same height across the row.

## [0.26.0] - 2026-11-01

### Added
- ZFS pools in depth (Linux): the layout (raidz1, mirror, 2 × mirror, log,
  cache and spare devices), each device's state and read, write and
  checksum errors, the last or running scrub or resilver, permanent data
  errors and the pool's size, from `zpool status -p` and `zpool list -p`
  every 30 seconds (no root needed where `/dev/zfs` is open to everyone,
  the default on Ubuntu and others; `zpool` only runs when there are
  pools). Data errors are critical alerts; a device with errors or not
  ONLINE, and a running resilver, are warnings. An ONLINE pool with errors
  shows "errors" instead of "ok". The GUI lists every device in the pool
  name's tooltip. Checked on raidz1 and mirror pools in a virtual machine,
  with an offline device, checksum errors and unrecoverable data errors.

## [0.25.0] - 2026-11-01

### Changed
- Overview cards use room to spare: first for details (the CPU model, each
  GPU's name and power, swap in the TUI, each disk's I/O, busy share,
  request time and temperature), then for the CPU and network history
  graphs, which the TUI now draws too. Small cards look as before.

## [0.24.0] - 2026-11-01

### Added
- Update every remote host that runs an older rigtop at once: "update
  agents (N)…" in the GUI's tab bar, `u` in the TUI's overview. The
  updates run side by side, and each host reconnects when its own is done.
  Windows hosts, which update with Scoop, are left out.

### Changed
- Process names cut to 15 characters by Linux (`gnome-keyring-d`) show in
  full from the command line (`gnome-keyring-daemon`, also scripts such as
  `networkd-dispatcher`), and Node.js processes named after their main
  thread (`MainThread`) show as `node`. This also helps
  `[watch] processes` match them.
- Overview cards leave out GPUs with neither a utilization nor a memory
  reading (an Intel iGPU showed only `--%`); the host view still lists
  them.

## [0.23.0] - 2026-11-01

### Added
- "config…" in the GUI (next to "hosts…") opens the configuration file in
  the default app, Notepad on Windows when nothing opens `.toml` files, or
  shows its folder; `rigtop --edit-config` opens it in `$VISUAL` or
  `$EDITOR` and checks it once closed. A missing file is first created with
  every setting commented out at its default.
- "alerts first" next to "include this machine" in the GUI's overview, kept
  between runs.
- What each container uses (processes, CPU, memory, GPU, VRAM) above the
  process table: "containers" in the GUI, where a click on one lists its
  processes, and `C` in the TUI.
- The round trip to each remote host (`12ms`, every 5 seconds, yellow from
  500 ms) in its card and CPU panel titles, from a new ping message of the
  protocol. Remote hosts need rigtop 0.23 or later for it.

### Changed
- `[overview] alerts_first` is off by default: cards keep the configured
  order, so that a warning (or a pending reboot one deals with later) does
  not move them around. Set it to `true`, or tick "alerts first" in the
  GUI, for the previous behavior.

## [0.22.0] - 2026-11-01

### Added
- Snooze alerts for 1 hour, 1 day or until they clear: from the list of
  current alerts at the top of the alert window ("alerts…" in the GUI, `a`
  then `z` in the TUI). Snoozed alerts leave status dots, cards,
  notifications and the `rigtop --watch` command (the front-ends share the
  list in `~/.local/state/rigtop/snoozed.json`) without logging a clearing,
  and are announced again if still there when the snooze ends.
- Pause and resume processes (SIGSTOP / SIGCONT), and change their
  priority by 5 nice steps: `p`, `]` and `[` in the TUI, the right-click
  menu in the GUI (Linux, macOS). Pausing asks first; paused processes are
  marked `stopped`, and the nice value is in the details. Remote hosts need
  rigtop 0.22 or later for these.
- Battery time left (Linux): until empty or full at the recent, smoothed
  rate (`72% -12W 2h33m`), and its health, the full charge as a share of
  the design capacity: in the tooltip, and next to the charge once below
  80% (`health 77%`).

## [0.21.0] - 2026-10-31

### Added
- "Stall" next to the load average (Linux): the share of time tasks waited
  for the CPU, memory or I/O (pressure stall information, the last 10
  seconds), for each one of at least 1%; the GUI's tooltip has the details.
  It explains slowness the usage figures miss, such as memory reclaim or a
  disk holding everything up. Waiting for memory over
  `[alerts] memory_pressure_warning_percent` (10%) of the last minute, and
  every task waiting for I/O over `io_pressure_warning_percent` (30%), are
  warnings.
- `[watch] processes = ["train.py", "rsync"]`: `rigtop --watch` finds
  these programs on every host, by name or by a file in their command line,
  and runs the command when one exits ("train.py (pid 1234) exited after
  3h12m"), whatever the `level`. Remote hosts need rigtop 0.21 or later.
- Disk request time in the storage panel (Linux): the average time a
  request took since the last sample (`0.3ms`, `12ms`), yellow from 100 ms
  and red from 500 ms, so a member of a RAID that slowed down (retrying
  reads, failing) stands out from the others.
- Alert thresholds per host: `[hosts.alerts]` under a `[[hosts]]` entry
  replaces the keys of `[alerts]` it gives for that host (a laptop that
  runs hot, a file server kept fuller). Typos fail the load, naming the
  host. The GUI's host editor keeps them.

### Changed
- Intel CPUs (Linux): each core's temperature is shown next to its meter,
  like btop, instead of a `Core 0`, `Core 1`, ... list after the load
  average; only `Package id 0` stays there. Remote hosts need rigtop 0.21
  or later for this; older ones show the list as before.

## [0.20.0] - 2026-10-30

### Added
- Widget rows can color their label (`label_level`), and headings take the
  row's `level`. A `"separator": true` row draws a line between sections.

### Changed
- Claude Code widget: working sessions come first, in green down to the
  context bar; sessions waiting for you follow, most recent first. A
  permission prompt stays yellow; a session whose turn ended is yellow for
  an hour, then grey on one line, and left out (counted on one line) after
  2 hours. Both times can be changed (`RIGTOP_CLAUDE_FRESH_SECS`,
  `RIGTOP_CLAUDE_HIDE_SECS`). A project's name is yellow while one of its
  sessions waits for you, else green while one works, else grey. A line
  separates the usage limits from the sessions.

## [0.19.0] - 2026-10-30

### Added
- Memory alerts: memory in use above `[alerts] memory_warning_percent`
  (90%, page cache not counted) is a warning, and a process stopped by the
  kernel's OOM killer is a critical alert for an hour (Linux; counted from
  `/proc/vmstat` while rigtop runs, with the likely process: the largest
  one that went away at that moment). GPU memory has
  `gpu_memory_warning_percent`, off by default since PyTorch, JAX and
  TensorFlow reserve most of the VRAM up front.
- "reboot needed" next to the uptime (Linux) when an update waits for a
  reboot: `/run/reboot-required` on Debian and Ubuntu (the packages in the
  tooltip), or a running kernel whose modules are gone (Arch and others).
- Notify when a process exits, e.g. a training run: `x` in the TUI (alert
  history, status line and terminal bell), "Notify when it exits" in the
  GUI's process menu (desktop notification, whatever the notification
  level, and alert history). Also works for hosts in the overview: the
  agent keeps watched processes in its limited process list
  (`watch_processes` in the agent protocol, announced in its greeting;
  older agents are left alone and the details say they cannot tell).
- Filesystems filling up: one that will be full within
  `[alerts] filesystem_full_warning_hours` (24) at the growth of the last
  half hour is a warning ("/srv full in ~5h12m"). Measured by the agent,
  so remote hosts need 0.19 or later; it takes ten minutes of history.

## [0.18.0] - 2026-10-29

### Added
- `rigtop --watch`: watches this machine and the configured hosts without
  a screen and runs the `[watch] command` when an alert appears or clears
  (`RIGTOP_HOST`, `RIGTOP_SEVERITY`, `RIGTOP_CHANGE`, `RIGTOP_ALERT` and
  `RIGTOP_MESSAGE` in its environment), e.g. to post to ntfy, a chat webhook
  or mail. A host unreachable for `offline_after` (3 minutes) is a critical
  alert. Its own alert history keeps a restart from sending alerts again.
  Meant to run as a systemd user service (see the README);
  `rigtop --test-alert` runs the command once with a sample alert.
- Linux: a Container column in the process table, for processes in Docker,
  Podman, Kubernetes (containerd, CRI-O), LXC or systemd-nspawn containers,
  from their cgroup. Names come from `docker ps` / `podman ps` when the user
  may run them (otherwise the short id); the column is hidden on hosts
  without containers. It can be sorted, and the filter matches it.
- NVIDIA: the GPU title shows why its clocks are held down ("power cap"
  when it runs at its power limit; "slowed: thermal", "hw thermal", "power
  brake" or "hw slowdown" when the hardware slows it down, which is also a
  warning) and ECC memory errors since the driver loaded (uncorrected ones
  are a critical alert). The GUI shows the PCIe link in the GPU name's
  tooltip.
- Process details: `Enter` in the TUI, a double-click (or right-click →
  "Details…") in the GUI shows the selected process's parents, children,
  user, container, start time, usage, GPU use and whole command line.

### Changed
- The overview puts hosts that need attention first (unreachable or with a
  critical alert, then with warnings); the others keep their order. Tabs
  keep the configured order. `[overview] alerts_first = false` turns this
  off.

## [0.17.0] - 2026-10-29

### Added
- Panels can be hidden: "panels…" in the GUI (next to "reset layout";
  kept with the layout, which "reset layout" restores) and `v` in the TUI,
  then `m`, `g`, `s`, `n`, `p` for memory, GPU, storage, network and
  processes (kept in the configuration as `[tui] hidden_panels`). The
  other panels take the room; the CPU panel always stays.
- The widget column can also be switched from those menus ("Widgets" in
  "panels…", `w` in the TUI's `v` menu), next to the existing "widgets"
  button and `w` key. The TUI now keeps the choice as
  `[tui] show_widgets`, so it survives a restart.

## [0.16.0] - 2026-10-29

### Added
- ZFS pools (Linux): each imported pool's health from
  `/proc/spl/kstat/zfs/<pool>/state` (no root needed) in the storage box
  and on overview cards. `DEGRADED`, `FAULTED`, `UNAVAIL`, `REMOVED` and
  `SUSPENDED` raise a critical alert, other states than `ONLINE` a warning.
- Failed systemd units (Linux): `systemctl list-units --state=failed`,
  looked up every 30 seconds, raises a warning per unit
  (`systemd: nginx.service failed`); `[alerts] ignored_units` lists units
  not to warn about.
- The alert history (TUI `a`, GUI "alerts…") is kept between runs, in
  `~/.local/state/rigtop/alerts-tui.jsonl` / `alerts-gui.jsonl` (the local
  data directory on macOS and Windows), so what happened overnight is
  still there after a restart. Alerts still present when rigtop starts
  are not logged again. Older events show their date.
- Homebrew: `brew install akivajp/tap/rigtop` (macOS on Apple Silicon,
  Linux x86_64 and aarch64), from the release binaries. rigtop's own
  update leaves a Homebrew install alone and points to `brew upgrade rigtop`.

## [0.15.0] - 2026-10-29

### Added
- Remote hosts that cannot be reached say for how long and since when, in
  their overview card, tab (GUI: on hover) and title: `offline for 5m
  (since 14:03)`, counted from their last data.
- Claude Code widget: a `ctx` row under each session with how full its
  context window is (yellow from 70%, red from 90%), from the last reply in
  its transcript; 1M tokens for current Claude models and `[1m]` ones,
  200K for older ones (`RIGTOP_CLAUDE_CONTEXT_WINDOW` overrides it).

## [0.14.0] - 2026-10-29

### Changed
- Remote hosts: when `rigtop` is not on the PATH of the SSH session, the
  agent is looked for in `~/.local/bin` (where the install script puts it)
  before `~/.cargo/bin`, both for monitoring and for updating it.

## [0.13.0] - 2026-10-28

### Added
- Update checks: rigtop looks for a new release on github.com at startup
  and every hour, and says so in the title. `U` in the TUI, or the button
  in the GUI, installs it in place of the running program after you
  confirm (through the release's `install.sh`); it runs after a restart,
  which the GUI offers. The GUI also announces a new release with a desktop
  notification (Linux and macOS). Copies from `cargo install` or a package
  manager get the command to update them, and Windows gets directions.
  `[updates]` sets `check`, `interval` (e.g. `"1h"`, `"30m"`, `"1d"`) and
  `notify`.

## [0.12.0] - 2026-10-28

### Added
- Edits to the configuration file apply while rigtop runs (TUI and GUI),
  checked every second: sensor names, alert thresholds, notifications and
  the overview at once; hosts added to `[[hosts]]` connect and removed ones
  disconnect, while the others keep their connection and history; widgets,
  and this machine's collector for `[smart]`, `[btrfs]` and `[lhm]`,
  restart. A file that cannot be read is reported and the settings in use
  are kept.
- Updating rigtop on remote hosts that run an older version: `u` in the
  TUI, or a click on the "agent 0.10.1 · update…" note in the GUI. After
  you confirm, the release's `install.sh` of your version runs over SSH and
  replaces the rigtop the agent runs, then the host reconnects. Copies from
  `cargo install` or a package manager, and Windows hosts, get directions
  instead.

## [0.11.0] - 2026-10-28

### Added
- Process table: a Disk column with each process's reads plus writes per
  second, sortable (in the GUI, hovering shows reads and writes apart).
  Blank when idle, and for other users' processes on Linux, whose counters
  only root can read; on Windows the counters include all of a process's
  I/O, not only disks. Narrow tables give up Thr before it.
- TUI: alert history (`a`), like the GUI's: the alerts of every host as
  they appeared and cleared, with times. Until opened, the tab bar (or the
  CPU box title with one host) shows the number of new alerts in the color
  of the worst.
- Process tree: `e` in the TUI, "tree" in the GUI. Processes go under
  their parents, siblings in the sort order; a filter keeps the parents of
  the processes it finds.

### Fixed
- macOS: the memory panel's Avail no longer overlaps Used (their sum was
  more than the total). Avail is now what Used leaves of the total, as in
  Activity Monitor, and Cached shows the file-backed pages (#1).

## [0.10.1] - 2026-10-28

### Added
- An install script for Linux and macOS, attached to each release:
  `curl -fsSL https://github.com/akivajp/rigtop/releases/latest/download/install.sh | sh`
  puts the binaries in `~/.local/bin` after checking them against
  `SHA256SUMS` (`--version`, `--bin-dir`, `--tui-only`).

### Fixed
- macOS: no more "NVIDIA GPUs unavailable" note about `nvml.dll`; NVML,
  which NVIDIA does not ship for macOS, is no longer loaded there (#2).

## [0.10.0] - 2026-10-27

### Added
- Graph time spans of 6 and 24 hours, drawn from per-minute averages kept
  beside the samples (a day at the default interval, about 12 KB per graph).
- GUI: alert history. "alerts…" (in the tab bar, or the CPU panel title with
  one host) lists the alerts of every host as they appeared and cleared,
  with times; until opened it shows the number of new alerts in the color of
  the worst. Useful where desktop notifications are off (Windows).
- An application icon: in the Windows executable (Explorer, Start menu),
  the GUI window, and the Debian package's desktop entry
  (`crates/rigtop-gui/assets/rigtop.svg`).
- Remote hosts running another rigtop version show it in their title
  (`agent 0.8.2`, with a hint to update) in the TUI and the GUI. Snapshots
  carry the version of the rigtop that took them; for older agents it comes
  from their greeting.

## [0.9.0] - 2026-10-26

### Added
- Graph time span: fit to the width (one sample per pixel or braille dot,
  as before), or the last 1, 5, 15 minutes or hour, averaged or stretched to
  the width; `g` in the TUI, the "graph" button in the GUI's CPU panel title
  (remembered between runs). The same span applies to every host. Graphs
  keep 4096 samples (over an hour at the default interval).
- `[alerts]` in the configuration sets when readings become alerts:
  filesystem usage (90% warning, 97% critical), and new warnings for hot
  CPUs (96 °C), GPUs (85 °C) and drives (70 °C, from SMART or the NVMe
  sensor); 0 turns one off. Remote hosts are judged by the viewer's
  settings.
- GUI: a "Sensors" window (the "sensors…" button under the CPU cores, or a
  click on a sensor's name) lists every temperature and fan channel with its
  reading, to name it or hide it; saved to `[sensors]` in the configuration
  file with the rest of the file left as it was.
- Debian packages in the releases (`amd64` with the GUI and a desktop entry,
  `arm64` with the terminal UI), and a Scoop manifest for Windows
  (`packaging/scoop/rigtop.json`, adds a Start menu shortcut).
- `--demo` (TUI and GUI): made-up data for three hosts (a workstation
  training on two GPUs, a laptop on battery, a NAS with alerts) to try the
  interface; every poll is a second of made-up time, so a short
  `--interval-ms` fast-forwards. The README screenshots use it.

### Fixed
- TUI: the CPU model no longer runs into the core grid next to the graph

## [0.8.2] - 2026-10-26

### Added

- GUI: a "widgets" button (next to "hosts…") hides and shows the widget
  column, remembered between runs

### Fixed

- GUI on narrow windows (e.g. with the widget column): the process table
  drops Command, Thr, User, VRAM and Gpu% in that order instead of hiding
  Cpu% and Mem off the edge; the CPU model no longer runs into the core
  grid, which also gets a denser cell for short panels; the CPU info rows,
  GPU names, drive rows and btrfs rows wrap instead of being cut off; link
  speeds move to a tooltip so network rates stay visible; the title clock
  hides when the controls need its place; the overview puts cards side by
  side when one column would leave them too short for all their sections

## [0.8.1] - 2026-10-26

### Added

- Widgets: `"gauge_style": "level"` draws a row's gauge in its level color,
  for amounts left (where a full bar is good)
- `contrib/widgets/claude-code/`: usage windows shown as what is left
  (`RIGTOP_CLAUDE_QUOTA=used` for usage); idle sessions show for how long
  and whether they wait for you or for background tasks and subagents;
  session names without the project prefix

## [0.8.0] - 2026-10-26

### Added

- Widgets: a column on the right (GUI and TUI, in the overview and host
  views) with a built-in large clock and `[[widgets]]` fed by any command
  that prints text or JSON rows (labels, values, gauges, colors); `w`
  toggles it in the TUI
- `contrib/widgets/claude-code/`: a widget showing Claude Code's usage
  limits (5-hour and weekly), running sessions and active subagents

## [0.7.1] - 2026-10-26

### Fixed

- Windows: NVMe drive temperatures from LibreHardwareMonitor ("Composite
  Temperature", or numbered sensors), and values it sends as text with
  units

## [0.7.0] - 2026-10-26

### Added

- GUI (Linux, macOS): desktop notifications when a new alert appears on
  any host, also while minimized (`[notifications] level`: `critical` by default,
  `warning` or `off`); alerts present at startup are not announced;
  `rigtop-gui --test-notification` shows a sample one
- Windows: drive health from LibreHardwareMonitor (wear, spare capacity,
  temperature, power-on hours) in the SMART rows, as `disk0`, `disk1`...
  like Disk Management; drives without a disk row also show their
  temperature (and the model on hover in the GUI)

### Changed

- NVIDIA: per-process GPU utilization, the costliest NVML query (about
  2 ms per GPU), is skipped for GPUs no process uses and while only the
  overview's top processes are wanted

## [0.6.0] - 2026-10-26

### Added

- Linux: AMD and Intel GPUs in the GPU panel and on overview cards (usage,
  VRAM, temperature, clock, and power of discrete cards) from sysfs, named
  from the driver or the PCI ID database; unknown values show as `--`; the
  GUI's GPU panel switches to shorter rows when several GPUs do not fit
- `sudo rigtop --install-collector` sets up the root timer that collects
  SMART data and btrfs scrub results (the files of `contrib/collect/` are
  built in, so `cargo install` is enough); `--uninstall-collector` removes it

### Changed

- btrfs: errors are reported per device name (`nvme0n1: 3`) instead of
  btrfs device id, looked up with the `BTRFS_IOC_DEV_INFO` ioctl (no root
  needed); alerts name the affected drives too

## [0.5.1] - 2026-10-26

### Fixed

- Overview: Linux hosts listed fewer processes than configured, because
  busy kernel threads took places in the top list the agent sends and
  were then hidden; the agent now leaves them out
- Overview: the process list (and the GUI's swap row) keeps its height
  when there are fewer entries, so the sections below no longer jump

## [0.5.0] - 2026-10-25

### Added

- Laptops (Linux): battery charge and charge/discharge power in the Power
  line (`Bat 72% -12W`) and on overview cards; batteries of mice and
  keyboards are left out
- AMD APUs (Linux): without readable RAPL, the APU's SoC power (amdgpu
  `PPT`) is shown as `SoC` and counted in the total
- README: a Linux section with the packages per distribution (Debian /
  Ubuntu and Arch) and a udev rule that lets the admin group read RAPL

### Changed

- Discrete AMD GPUs' power is no longer reported as integrated GPU power
- Linux: collecting processes no longer refreshes every thread, which cut
  the agent's CPU use to about a quarter on a desktop with thousands of
  browser threads; thread counts now come from `/proc/<pid>/stat`
- Remote hosts: when `rigtop` is not on the `PATH` of the SSH session,
  the default agent command falls back to `~/.cargo/bin/rigtop --agent`

## [0.4.0] - 2026-10-25

### Added

- Windows: temperatures, fans and CPU package power from
  LibreHardwareMonitor's web server (`data.json`, default
  `http://127.0.0.1:8085`; `[lhm] url` in the configuration), with a
  note in the CPU panel while it cannot be read
- Windows GUI: "set up…" installs LibreHardwareMonitor with winget when
  needed, turns its web server on for this computer only and starts it

## [0.3.0] - 2026-10-25

### Added

- Multi-host monitoring: hosts from `[[hosts]]` in the configuration and
  repeated `--host` options, each with its own tab (this machine
  included), plus an overview of all hosts that rigtop opens on
- Overview cards list alerts (storage errors, missing devices, failing
  SMART, degraded or resyncing md arrays, nearly full filesystems, hot
  GPUs) and then sections in priority order (CPU, GPU, memory, top
  processes, network, storage by default) as far as there is room; the
  order is configurable globally (`[overview] sections`), per host
  (`sections`) and in the GUI per card; `[overview] include_local` and a
  toggle decide whether this machine gets a card
- TUI: tab bar with status dots, `Tab` / `0`-`9` / mouse to switch views,
  `l` to toggle this machine in the overview
- Hosts not shown in detail send only their top processes
  (`[overview] processes`, default 10)
- GUI: "hosts…" window to add, edit, test and remove remote hosts; they
  are saved to `[[hosts]]` in the configuration file, leaving the rest of
  the file untouched

### Changed

- `--host` can be given several times, and `rigtop --host x` now opens the
  overview of this machine and `x` instead of `x` alone

## [0.2.0] - 2026-10-25

### Added

- Remote monitoring over SSH: `rigtop --host <destination>` and
  `rigtop-gui --host <destination>` run `rigtop --agent` on the remote host
  through the system `ssh` and show its data, including killing processes
  there. No daemon or open port is needed; the agent exits with the
  connection and the client reconnects automatically. `--remote-command`
  sets the remote command
- `rigtop --agent`: streams snapshots as JSON lines on stdout and takes
  commands on stdin (protocol version 1)

### Fixed

- `rigtop-gui` no longer grows its memory while the window is hidden
  (minimized or screen locked): data is now taken in even when nothing is
  drawn, and the queue between the collector and the UI is bounded

## [0.1.0] - 2026-10-25

First release.

### Added

- `rigtop`: btop-inspired terminal UI
  - CPU total graph and per-core meters, CPU temperatures (Tctl/Tccd on AMD),
    CPU package + GPU power total, fan speeds
  - Memory, GPUs (NVIDIA via NVML: utilization, VRAM, temperature, power),
    network with link speeds (Wi-Fi bit rate and signal on Linux)
  - Storage health: filesystem usage, per-device I/O with NVMe temperature,
    SMART status and age, btrfs RAID profiles with live error counters and
    the last scrub, mdadm array state
  - Process list with per-process GPU usage and VRAM, sorting, filtering,
    kernel thread toggle, SIGTERM/SIGKILL behind a confirmation, mouse support
  - Layout adapts to the terminal size; clock in the CPU box
  - `--dump-json` prints one snapshot for scripting and debugging
- `rigtop-gui`: native GUI (egui) with the same panels, resizable and
  rearrangeable, zoomable (Ctrl + wheel, Ctrl + `+`/`-`/`0`), with the layout
  and zoom restored on start
- Configuration file (`config.toml`) for sensor names and hidden channels
- `contrib/collect`: root systemd timer that collects SMART data and btrfs
  scrub results for rigtop without running rigtop as root
- Windows support (CPU, memory, processes, network with link speeds, drives,
  NVIDIA GPUs; temperatures, fans and CPU power are not available yet)

[Unreleased]: https://github.com/akivajp/rigtop/compare/v0.42.0...HEAD
[0.42.0]: https://github.com/akivajp/rigtop/compare/v0.41.0...v0.42.0
[0.41.0]: https://github.com/akivajp/rigtop/compare/v0.40.0...v0.41.0
[0.40.0]: https://github.com/akivajp/rigtop/compare/v0.39.0...v0.40.0
[0.39.0]: https://github.com/akivajp/rigtop/compare/v0.38.0...v0.39.0
[0.38.0]: https://github.com/akivajp/rigtop/compare/v0.37.0...v0.38.0
[0.37.0]: https://github.com/akivajp/rigtop/compare/v0.36.2...v0.37.0
[0.36.2]: https://github.com/akivajp/rigtop/compare/v0.36.1...v0.36.2
[0.36.1]: https://github.com/akivajp/rigtop/compare/v0.36.0...v0.36.1
[0.36.0]: https://github.com/akivajp/rigtop/compare/v0.35.1...v0.36.0
[0.35.1]: https://github.com/akivajp/rigtop/compare/v0.35.0...v0.35.1
[0.35.0]: https://github.com/akivajp/rigtop/compare/v0.34.0...v0.35.0
[0.34.0]: https://github.com/akivajp/rigtop/compare/v0.33.0...v0.34.0
[0.33.0]: https://github.com/akivajp/rigtop/compare/v0.32.0...v0.33.0
[0.32.0]: https://github.com/akivajp/rigtop/compare/v0.31.0...v0.32.0
[0.31.0]: https://github.com/akivajp/rigtop/compare/v0.30.0...v0.31.0
[0.30.0]: https://github.com/akivajp/rigtop/compare/v0.29.0...v0.30.0
[0.29.0]: https://github.com/akivajp/rigtop/compare/v0.28.0...v0.29.0
[0.28.0]: https://github.com/akivajp/rigtop/compare/v0.27.0...v0.28.0
[0.27.0]: https://github.com/akivajp/rigtop/compare/v0.26.2...v0.27.0
[0.26.2]: https://github.com/akivajp/rigtop/compare/v0.26.1...v0.26.2
[0.26.1]: https://github.com/akivajp/rigtop/compare/v0.26.0...v0.26.1
[0.26.0]: https://github.com/akivajp/rigtop/compare/v0.25.0...v0.26.0
[0.25.0]: https://github.com/akivajp/rigtop/compare/v0.24.0...v0.25.0
[0.24.0]: https://github.com/akivajp/rigtop/compare/v0.23.0...v0.24.0
[0.23.0]: https://github.com/akivajp/rigtop/compare/v0.22.0...v0.23.0
[0.22.0]: https://github.com/akivajp/rigtop/compare/v0.21.0...v0.22.0
[0.21.0]: https://github.com/akivajp/rigtop/compare/v0.20.0...v0.21.0
[0.20.0]: https://github.com/akivajp/rigtop/compare/v0.19.0...v0.20.0
[0.19.0]: https://github.com/akivajp/rigtop/compare/v0.18.0...v0.19.0
[0.18.0]: https://github.com/akivajp/rigtop/compare/v0.17.0...v0.18.0
[0.17.0]: https://github.com/akivajp/rigtop/compare/v0.16.0...v0.17.0
[0.16.0]: https://github.com/akivajp/rigtop/compare/v0.15.0...v0.16.0
[0.15.0]: https://github.com/akivajp/rigtop/compare/v0.14.0...v0.15.0
[0.14.0]: https://github.com/akivajp/rigtop/compare/v0.13.0...v0.14.0
[0.13.0]: https://github.com/akivajp/rigtop/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/akivajp/rigtop/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/akivajp/rigtop/compare/v0.10.1...v0.11.0
[0.10.1]: https://github.com/akivajp/rigtop/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/akivajp/rigtop/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/akivajp/rigtop/compare/v0.8.2...v0.9.0
[0.8.2]: https://github.com/akivajp/rigtop/compare/v0.8.1...v0.8.2
[0.8.1]: https://github.com/akivajp/rigtop/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/akivajp/rigtop/compare/v0.7.1...v0.8.0
[0.7.1]: https://github.com/akivajp/rigtop/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/akivajp/rigtop/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/akivajp/rigtop/compare/v0.5.1...v0.6.0
[0.5.1]: https://github.com/akivajp/rigtop/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/akivajp/rigtop/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/akivajp/rigtop/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/akivajp/rigtop/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/akivajp/rigtop/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/akivajp/rigtop/releases/tag/v0.1.0
