# netmon

Interactive CLI network monitor for macOS (with experimental Linux support): see **which apps
are using your bandwidth**, **exactly when packets are dropped**, and **whether your ISP link
is stable** — as a live terminal dashboard with tables and graphs, plus saved reports you can
review afterwards. No root required.

![The Live tab: throughput, per-app bandwidth, ICMP latency with drop markers, ISP stability](docs/shots/live.png)

Four tabs: **Live** (the dashboard above), **Reports** (browse and re-chart any saved window),
**Devices** (LAN inventory — pin any device as a live ping target mid-run), and **Help**.

## What it measures

| Metric | Source | Notes |
| --- | --- | --- |
| Per-app bandwidth (↓/↑ per second + totals) | `nettop` CSV deltas (macOS) | External interfaces only — loopback excluded. Full process paths resolved via `ps` and grouped by friendly name (all Chrome helpers → one **Google Chrome** row). Runs under a pty (`script -q /dev/null`) because nettop block-buffers when piped. |
| Interface throughput, peaks, totals | `sysinfo` counter deltas | The "ISP link" interface is auto-detected from the default route (`route -n get default`), or set with `--interface`. |
| Packet loss | ICMP probes (`ping`) to each target | `sent` is derived from the observed `icmp_seq` range (replies **and** macOS timeout lines), so an in-flight packet is never miscounted as lost. Every individual drop is recorded as a timestamped event — immediately from macOS timeout lines, or when a later reply reveals missing seqs (Linux's silent loss). |
| Latency / jitter / ISP stability grade | ping RTTs | Jitter = RFC3550 interarrival EWMA. Grade score = `100 − 6·loss% − 0.8·min(jitter,30) − 0.05·min(avgRTT,200)` → A ≥90, B ≥78, C ≥62, D ≥45, F below. |
| TCP retransmits | `netstat -s -p tcp` (macOS) / `/proc/net/snmp` (Linux) | Real-world loss evidence on actual app traffic, polled every 5s. |

Drops are surfaced everywhere, not just as aggregates: red block markers along the latency-chart
baseline (one per dropped packet, live and in past reports), a **Last drop** recency column plus
color-coded Lost/Loss cells in the stability table, a running `⚠ N drops (last … ago)` headline
note, per-target drop counts in headless mode, and drop timestamps saved in every report.
A target is marked **DOWN** (red) after 15s without a reply — the blackholed probe target in the
screenshot above shows exactly that.

## The dashboard

### Reports tab (`2`)

Every saved report is a browsable window: summary stats, per-target stability with drop
timestamps, top apps — and the throughput/latency charts **redrawn from the saved series**,
including red markers for every recorded drop.

![The Reports tab re-charting a past window](docs/shots/reports.png)

### Devices tab (`3`)

The LAN's ARP-cache inventory (IP · MAC · **NAME** · **VENDOR** · interface). NAME is your alias
from `aliases.json`, else the ARP hostname, else Bonjour/mDNS; VENDOR comes from the IEEE registry
bundled in the binary (see [Friendly names](#friendly-names)). `r` refresh and `s` subnet sweep
both run in the background — the UI stays responsive and quiet devices show up after a sweep.
`p` **pins the selected device as a live ping target mid-run** — no restart, and its
loss/drops/grade join the Live tab and every later report.

![The Devices tab after a subnet sweep, router pinned as a live ping target](docs/shots/devices.png)

### Help tab (`4`)

![The Help tab: metrics, keys, reports, CLI examples](docs/shots/help.png)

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
netmon --with-gateway               # also ping the router (segment device vs router vs ISP)
netmon --headless -d 1h             # no TUI: one status line per interval (pipes/CI)
netmon --snapshot-interval 60       # save a windowed report every 60s (default 300; 0 = off)
netmon --report-dir ./reports       # custom report location
netmon devices                      # list LAN devices (ARP cache)
netmon devices --sweep              # ... after probing every subnet address
netmon reports list                 # browse saved reports
```

### Keys (TUI)

| Key | Action |
| --- | --- |
| `q` / `Esc` / `Ctrl-C` | Quit — a final report is **always** saved |
| `Tab`, `1` `2` `3` `4` | Switch tabs: Live / Reports / Devices / Help |
| `p` | Pause/resume the live display (Live) · **pin the selected device as a live ping target** (Devices) |
| `s` | Save a snapshot report now (Live) · sweep the subnet (Devices) |
| `r` | Reload the reports list (Reports) · refresh the device list (Devices) |
| `↑↓` / `jk` / `PgUp PgDn` | Scroll the apps table, reports list, or devices table |

### Saved reports

Every run saves JSON reports to `~/Library/Application Support/netmon/reports`
(Linux: `~/.local/share/netmon/reports`):

- one **final** report when the run ends (exit, `q`, Ctrl-C, or duration expiry), covering the
  window since the last snapshot;
- a **snapshot** report every `--snapshot-interval` seconds during long runs.

Each report contains: window totals/averages, run peaks, per-target ICMP sent/received/lost,
min/avg/max RTT, window jitter, **drop-event timestamps** (redrawn as red markers on the
Reports-tab charts), stability score + grade (or `? probe error` when a probe child failed —
never a fake number), TCP retransmits, top apps by window bytes, and a downsampled time series
(≤3000 points).

On quit the final report also prints to the terminal (and `netmon reports show <id>` replays
any saved one):

![The final report printed on exit](docs/shots/report-text.png)

```sh
netmon reports list                 # newest first: window, avg rates, loss, grade
netmon reports show netmon-2026     # full id or unique prefix
netmon reports delete netmon-2026…
netmon reports clear --yes
```

### Friendly names

- **Apps** are grouped by friendly name: every Chrome helper process collapses into one
  **Google Chrome** row (the outermost `.app` bundle in the executable path wins), and
  reverse-DNS daemons fold to a readable name (`io.tailscale.ipn.macsys.network-extension` →
  **Tailscale**). The PID column shows `-` when several processes share a row.
- **Devices** get a **NAME** column — your alias, else the ARP hostname, else Bonjour/mDNS —
  and a **VENDOR** column from the IEEE OUI registry, bundled in the binary via the
  `oui-data` crate (MA-L/MA-M/MA-S registries, no downloads).
- **Alias your own devices** in `~/Library/Application Support/netmon/aliases.json`
  (Linux: `~/.local/share/netmon/aliases.json`):

  ```json
  { "ac:84:c6:3d:5a:27": "PS5", "192.168.1.50": "Desk Lamp" }
  ```

  Keys are MACs (any colon/dash style, case-insensitive) or IPs; aliases beat every other
  name source.

### Debugging another device (e.g. a PS5 reporting packet loss)

Per-app **bandwidth** is local-only (OS process tables), but the ICMP tooling works against
**any** IP — use it to segment a problem another device reports:

1. Find the device's IP: Devices tab (`3`) + `s`, or `netmon devices --sweep` — then match by
   MAC (PS5: Settings → Network → Connection Status shows its IP and MAC).
2. Pin it (`p`) — or from the shell run a long session covering all three segments:
   `netmon -d 2h --with-gateway --ping-target <device-ip> --ping-target 1.1.1.1`
3. Read the segments:
   - drops on the **device target**, gateway + ISP clean → the device's own link (Wi-Fi
     interference/distance/power-save — try wired) or its NIC;
   - drops on the **gateway** too → LAN/AP problem, or this Mac's own link;
   - **everything clean** while the device still reports loss → upstream of your router (ISP
     peering toward the game server), or the device deprioritizes ICMP under load.

Correlate exactly: after the session, `netmon reports show <id>` lists every drop timestamp —
compare them with when the device displayed packet loss.

Caveats: ping the device while it's awake (a sleeping console may ignore ICMP), and consoles
often deprioritize ICMP under heavy download — judge by sustained drops, not single spikes.
Pinning in the few seconds right after a subnet sweep can hit a silent-probe window while the
kernel's ARP state settles; reports flag it explicitly (`ERROR: ping child exited without any
output`) instead of faking 100% loss — pin before sweeping, or a few seconds after.

## Platform notes

- **macOS** (primary target): everything works without root. `nettop` is wrapped in
  `script -q /dev/null` to defeat block buffering; killing the wrapper kills nettop (no orphans).
- **Linux**: interface/ping/TCP stats work as-is. Per-app stats use `nethogs -t` when installed
  (requires root) — marked *experimental*. Silent loss (no timeout lines) is recovered from
  `icmp_seq` gaps.
- **Other platforms**: per-app and TCP-retransmit collectors degrade to "unavailable"; the rest
  still works if `ping` exists.

## Architecture

```text
main.rs ── cli.rs / config.rs          argument parsing, interface & report-dir resolution
devices.rs                             ARP-cache LAN discovery (optional UDP subnet sweep)
names.rs                               friendly names: .app bundles, aliases, OUI vendors, mDNS
state.rs                               Shared (Arc<Mutex>) counters + series, ViewData projection
collector/
  interfaces.rs   sysinfo counter deltas → throughput, peaks, chart series
  apps.rs         nettop CSV stream (macOS) / nethogs -t (Linux) → per-app deltas
  ping.rs         one thread per target: RTTs, timeout lines, seq-gap loss, stderr surfaced
  tcp.rs          netstat -s / /proc/net/snmp → retransmit deltas
report.rs         windowed Report builder (ReportCursor), grades, JSON persistence
tui/              ratatui app: live dashboard, reports browser, devices (pin → mid-run collector),
                  help
headless.rs       one-line-per-interval mode
```

Collectors run on their own threads and publish into shared state; the UI polls events at ~12fps
and renders a cheap `ViewData` projection. Devices-tab pins spawn real collectors mid-run (the
latency series is backfilled so charts and reports stay aligned); shutdown kills registered child
processes, joins every thread, and always writes the final report.

## Tests

```sh
cargo test    # 13 unit tests: nettop CSV rows, ping time/seq parsing, drop recording via
              # timeouts + seq gaps (deduped), ARP line parsing, duration parsing,
              # mid-run target addition (series alignment + dedup), friendly-name folding
              # (.app bundles, reverse-DNS, .exe), MAC/alias-key normalization, and
              # vendor lookup against the bundled IEEE registry
```

## Regenerating the screenshots

```sh
./docs/screenshot.sh    # tmux + headless Chrome; scrubs hostnames (long + short), home dir,
                        # and LAN MACs/IPs via length-preserving permutations
```
