# Codex widget for rigtop (experimental)

A rigtop [widget](../../../README.md#widgets) showing what is left of Codex's usage limits, with the time until they reset.

```
╭ Codex ─────────────────────────────────╮
│5h       ■■■······· 25% left · 1h07m    │
│week     ■■■■■■■··· 71% left · 3d11h    │
│as of 14:34                             │
╰────────────────────────────────────────╯
```

It is experimental: written from Codex's source (0.180) and tried with few real records, as its author hardly uses Codex. Reports are welcome.

## Setup

```toml
[[widgets]]
name = "Codex"
command = "/path/to/rigtop/contrib/widgets/codex/codex-widget"
interval_secs = 30
```

Widgets run on the machine that displays them. If Codex runs on another machine, run the widget there: `command = "ssh zefat /path/to/rigtop/contrib/widgets/codex/codex-widget"`. Requires Python 3 (standard library only).

`RIGTOP_CODEX_QUOTA=used` shows usage instead of what is left, `RIGTOP_CODEX_RESET=clock` the time of day of the reset. `CODEX_HOME` is where Codex keeps its files (`~/.codex`).

## Where the data comes from

Codex writes the limits the server reports with each reply into its session records, `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` (undocumented). The widget reads the end of the 10 records written last; it uses neither the network nor Codex's credentials. So:

- The numbers are those of the last reply on this machine. After 15 minutes the widget says how old they are (`as of 14:34`); use of Codex elsewhere, or in the cloud, shows only after the next reply here. A window that has reset since reads `reset (no newer data)`.
- With an API key instead of a ChatGPT plan there are no such limits.
- A model with a limit of its own comes below, under its name.
- Sessions that keep no record (`codex exec --ephemeral`) do not count.
