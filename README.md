# netmon

Interactive CLI network monitor for macOS (with experimental Linux support): see **which apps
are using your bandwidth**, **how many packets are being lost**, and **whether your ISP link
is stable** — as a live terminal dashboard with tables and graphs, plus saved reports you can
review afterwards.

```text
┌ NETMON · iface en0 · apps: nettop · sample 1s ────────────── up 5m12s · indefinite ┐
│ ↓ 1.2 MB/s  ↑ 310 KB/s  Σ ↓ 380 MB ↑ 96 MB  peak ↓ 8.1 MB/s  1.1.1.1 27ms 0.0%loss │
├──────────────────── Throughput · en0 ─────────────────┬──── ICMP latency · ms ─────┤
│        ╭─╮      download ─────                        │      ╭╮  1.1.1.1 ─────     │
│ ═══════╯ ╰╮════ upload ──────                         │ ═════╯╰═ 8.8.8.8  ─────    │
├───────────────────────────────────────────────────────┴────────────────────────────┤
│ Apps by bandwidth · nettop                                                          │
│ ▶ Google Chrome Helper   72119   801.2 KB/s   12.3 KB/s   148.9 MB   2.0 MB        │
│   opencode.exe           16016   382.6 KB/s  105.3 KB/s   461.2 KB  105.3 KB        │
├───────────────────────────────────────┬────────────────────────────────────────────┤
│ ISP stability · ICMP loss & latency   │ Interfaces (* = ISP link)                  │
│ Target   Sent Lost Loss  Avg  Jit Grd │ *en0    1.2 MB/s   310.2 KB/s   380.1 MB   │
│ 1.1.1.1   312    0  0.0%  27.1  1.2 A │  lo0    8.2 MB/s     8.2 MB/s     2.1 GB   │
│ TCP retransmits: 3 (0.2/s)            │                                            │
└───────────────────────────────────────┴────────────────────────────────────────────┘
 1 · Live │ 2 · Reports │ 3 · Help
```

## What it measures

| Metric | Source | Notes |
| --- | --- | --- |
| Per-app bandwidth (↓/↑ per second + totals) | `nettop` CSV deltas (macOS) | External interfaces only — loopback excluded. Full process names resolved via `ps`. Runs under a pty (`script -q /dev/null`) because nettop block-buffers when piped. |
| Interface throughput, peaks, totals | `sysinfo` counter deltas | The "ISP link" interface is auto-detected from the default route (`route -n get default`), or set with `--interface`. |
| Packet loss | ICMP probes (`ping`) to each target | `sent` is derived from the observed `icmp_seq` range (replies **and** macOS timeout lines), so an in-flight packet is never miscounted as lost. Every individual drop is recorded as a timestamped event — immediately from macOS timeout lines, or when a later reply reveals missing seqs (Linux's silent loss). |
| Latency / jitter / ISP stability grade | ping RTTs | Jitter = RFC3550 interarrival EWMA. Grade score = `100 − 6·loss% − 0.8·min(jitter,30) − 0.05·min(avgRTT,200)` → A ≥90, B ≥78, C ≥62, D ≥45, F below. |

Drops are surfaced everywhere, not just as aggregates: red block markers along the latency-chart
baseline (one per dropped packet, live and in past reports), a **Last drop** recency column plus
color-coded Lost/Loss cells in the stability table, a running `⚠ N drops (last … ago)` headline
note, per-target drop counts in headless mode, and drop timestamps saved in every report.
Target is marked **DOWN** (red) after 15s without a reply.
| TCP retransmits | `netstat -s -p tcp` (macOS) / `/proc/net/snmp` (Linux) | Real-world loss evidence on actual app traffic, polled every 5s. |

## Build & install

```sh
cargo build --release
# binary at target/release/netmon — optionally:
cp target/release/netmon /usr/local/bin/
```

No root required on macOS. Linux per-app stats need `nethogs` installed (and root).

## Usage

```sh
netmon                              # run indefinitely (default), interactive dashboard
netmon -d 5m                        # monitor for 5 minutes, then save a report and exit
netmon -d 90                        # bare numbers are seconds; 0/inf = indefinite
netmon -i 2 --interface en1         # 2s sampling, specific ISP-link interface
netmon --ping-target 9.9.9.9 --ping-target 1.1.1.1 --ping-interval 2
netmon --no-ping                    # skip ICMP probing
netmon --headless -d 1h             # no TUI: one status line per interval (pipes/CI)
netmon --snapshot-interval 60       # save a windowed report every 60s (default 300; 0 = off)
netmon --report-dir ./reports       # custom report location
```

### Keys (TUI)

| Key | Action |
| --- | --- |
| `q` / `Esc` / `Ctrl-C` | Quit — a final report is **always** saved |
| `Tab`, `1` `2` `3` | Switch tabs: Live / Reports / Help |
| `p` | Pause/resume the live display (collectors keep running) |
| `s` | Save a snapshot report now |
| `r` | Reload the reports list (Reports tab) |
| `↑↓` / `jk` / `PgUp PgDn` | Scroll the apps table or reports list |

### Reports

Every run saves JSON reports to `~/Library/Application Support/netmon/reports`
(Linux: `~/.local/share/netmon/reports`):

- one **final** report when the run ends (exit, `q`, Ctrl-C, or duration expiry), covering the
  window since the last snapshot;
- a **snapshot** report every `--snapshot-interval` seconds during long runs.

Each report contains: window totals/averages, run peaks, per-target ICMP sent/received/lost,
min/avg/max RTT, window jitter, **drop-event timestamps** (redrawn as red markers on the
Reports-tab charts), stability score + grade, TCP retransmits, top apps by window
bytes, and a downsampled time series (≤3000 points) so the **Reports tab redraws the throughput
and latency charts for any past window**.

```sh
netmon reports list                 # newest first: window, avg rates, loss, grade
netmon reports show netmon-2026     # full id or unique prefix
netmon reports delete netmon-2026…
netmon reports clear --yes
```

## Platform notes

- **macOS** (primary target): everything works without root. `nettop` is wrapped in
  `script -q /dev/null` to defeat block buffering; killing the wrapper kills nettop (no orphans).
- **Linux**: interface/ping/TCP stats work as-is. Per-app stats use `nethogs -t` when installed
  (requires root) — marked *experimental*.
- **Other platforms**: per-app and TCP-retransmit collectors degrade to "unavailable"; the rest
  still works if `ping` exists.
- `sent` counts are estimates bounded by observed sequence numbers; right after a loss spike the
  percentage converges as later replies reveal the gap (Linux prints nothing for lost packets).

## Architecture

```text
main.rs ── cli.rs / config.rs          argument parsing, interface & report-dir resolution
state.rs                               Shared (Arc<Mutex>) counters + series, ViewData projection
collector/
  interfaces.rs   sysinfo counter deltas → throughput, peaks, chart series
  apps.rs         nettop CSV stream (macOS) / nethogs -t (Linux) → per-app deltas
  ping.rs         one thread per target, parses `time=`/`icmp_seq` → loss, RTT, jitter
  tcp.rs          netstat -s / /proc/net/snmp → retransmit deltas
report.rs         windowed Report builder (ReportCursor), grades, JSON persistence
tui/              ratatui app: live dashboard, reports browser (charts redrawn from series), help
headless.rs       one-line-per-interval mode
```

Collectors run on their own threads and publish into shared state; the UI polls events at ~12fps
and renders a cheap `ViewData` projection. Shutdown kills registered child processes, joins
threads, and always writes the final report.

## Tests

```sh
cargo test        # parser unit tests: nettop CSV rows (dotted/comma names), ping time/seq parsing
```
