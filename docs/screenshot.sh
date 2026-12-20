#!/bin/bash
# Regenerate the README screenshots.
#
# Runs the release binary in a tmux session (150x40), drives it through all
# four tabs with send-keys while a curl loop generates real traffic, grabs
# clean single-frame ANSI with capture-pane -e, scrubs identifying details
# (hostname, home dir, LAN MACs/IPs — length-preserving so layout survives),
# converts to HTML, and screenshots with headless Chrome at 2x.
#
# Needs: tmux (brew install tmux), Google Chrome, python3.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=docs/shots
TMP=$(mktemp -d /tmp/netmon-shots.XXXXXX)
mkdir -p "$OUT"
CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
HOSTNAME_STR=$(hostname)

cargo build --release

# Real background traffic so charts and the apps table are populated.
(while :; do curl -s -o /dev/null --max-time 8 "https://speed.cloudflare.com/__down?bytes=8000000"; done) &
TRAFFIC=$!
trap 'kill $TRAFFIC 2>/dev/null || true; tmux kill-session -t shots 2>/dev/null || true' EXIT

tmux kill-session -t shots 2>/dev/null || true
tmux new-session -d -s shots -x 150 -y 40
tmux send-keys -t shots "./target/release/netmon --with-gateway --ping-target 1.1.1.1 --ping-target 192.0.2.1 --snapshot-interval 0" Enter

sleep 25 # let charts, apps, and drop markers accumulate
tmux capture-pane -e -p -t shots >"$TMP/live.ansi"

tmux send-keys -t shots 2
sleep 1.5 # Reports tab
tmux send-keys -t shots Down
sleep 1 # select a clean report (skip the newest)
tmux capture-pane -e -p -t shots >"$TMP/reports.ansi"

tmux send-keys -t shots 3
sleep 2.5 # Devices tab — wait for the background ARP load to land before pinning
tmux send-keys -t shots p
sleep 1 # pin the selected device (router)
tmux send-keys -t shots s
sleep 7 # sweep the subnet, wait for it to land
tmux capture-pane -e -p -t shots >"$TMP/devices.ansi"

tmux send-keys -t shots 4
sleep 1 # Help tab
tmux capture-pane -e -p -t shots >"$TMP/help.ansi"

tmux send-keys -t shots q
sleep 3 # quit — the final report text prints to the pane
tmux capture-pane -e -p -t shots >"$TMP/report-text.ansi"

tmux kill-session -t shots
kill $TRAFFIC 2>/dev/null || true
trap - EXIT

# ANSI → HTML (SGR runs, 256-color palette) with scrubbing.
python3 - "$HOSTNAME_STR" "$TMP" <<'PYEOF'
import re, sys, html as htmlmod

hostname, tmp = sys.argv[1], sys.argv[2]

# Deterministic, length-preserving permutations for identifying values.
HEXD = "0123456789abcdef"
HEXM = "7e3b09a5f16c84d2"          # hex digit → hex digit
DIGM = str.maketrans("0123456789", "4937058162")  # digit → digit
HEXT = str.maketrans(HEXD, HEXM)

def scrub(text):
    text = text.replace(hostname, "studio-mac.local")
    # Short hostname — shows up in the device NAME column via ARP/mDNS.
    text = text.replace(hostname.split(".")[0], "studio-mac")
    text = text.replace("/Users/peason", "/Users/demo")
    # MACs (arp style: 1-2 hex digits per group).
    text = re.sub(
        r"\b[0-9a-fA-F]{1,2}(?::[0-9a-fA-F]{1,2}){5}\b",
        lambda m: ":".join(g.translate(HEXT) for g in m.group(0).split(":")),
        text,
    )
    # Private IPv4 ranges only; last two octets permuted digit-wise.
    def ip_sub(m):
        a, b, c, d = (int(m.group(i)) for i in range(1, 5))
        private = (a == 10) or (a == 192 and b == 168) or (a == 172 and 16 <= b <= 31)
        if not private:
            return m.group(0)
        return f"{a}.{b}." + m.group(3).translate(DIGM) + "." + m.group(4).translate(DIGM)
    return re.sub(r"\b(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})\b", ip_sub, text)

BASE = ["#000000","#cd3131","#14a514","#c6c41c","#3869fc","#dd40dd","#17a2b8","#cccccc",
        "#555555","#f14c4c","#23d123","#f5f543","#3b8eea","#e867e8","#3ddbd9","#ffffff"]

def color256(n):
    if n < 16:  return BASE[n]
    if n < 232:
        v = n - 16
        steps = [0, 95, 135, 175, 215, 255]
        r, g, b = steps[v // 36], steps[(v // 6) % 6], steps[v % 6]
        return f"#{r:02x}{g:02x}{b:02x}"
    g = 8 + (n - 232) * 10
    return f"#{g:02x}{g:02x}{g:02x}"

def line_to_html(line):
    out, pos = [], 0
    fg = bg = None
    bold = dim = ital = rev = False
    def run(text):
        if not text:
            return ""
        f, b = (bg, fg) if rev else (fg, bg)
        style = []
        if f: style.append(f"color:{f}")
        if b: style.append(f"background:{b}")
        if bold: style.append("font-weight:bold")
        if dim: style.append("opacity:.72")
        if ital: style.append("font-style:italic")
        esc = htmlmod.escape(scrub(text))
        return f'<span style="{";".join(style)}">{esc}</span>' if style else esc
    for m in re.finditer(r"\x1b\[([0-9;]*)m", line):
        out.append(run(line[pos:m.start()]))
        pos = m.end()
        codes = [int(c) if c else 0 for c in m.group(1).split(";")]
        i = 0
        while i < len(codes):
            c = codes[i]
            if c == 0: fg = bg = None; bold = dim = ital = rev = False
            elif c == 1: bold = True
            elif c == 2: dim = True
            elif c == 3: ital = True
            elif c == 7: rev = True
            elif 30 <= c <= 37: fg = BASE[c - 30]
            elif 90 <= c <= 97: fg = BASE[c - 82]
            elif c == 39: fg = None
            elif c == 38 and codes[i + 1:i + 2] == [5]: fg = color256(codes[i + 2]); i += 2
            elif 40 <= c <= 47: bg = BASE[c - 40]
            elif 100 <= c <= 107: bg = BASE[c - 92]
            elif c == 49: bg = None
            elif c == 48 and codes[i + 1:i + 2] == [5]: bg = color256(codes[i + 2]); i += 2
            i += 1
    out.append(run(line[pos:]))
    return "".join(out)

for name in ["live", "reports", "devices", "help", "report-text"]:
    raw = open(f"{tmp}/{name}.ansi", encoding="utf-8", errors="replace").read()
    lines = raw.split("\n")
    while lines and not lines[-1].replace("\x1b[m", "").strip():
        lines.pop()
    body = "\n".join(line_to_html(l) for l in lines)
    page = (
        "<html><head><meta charset='utf-8'><style>"
        "body{margin:0;padding:14px;background:#0d1117}"
        "pre{margin:0;font-family:Menlo,monospace;font-size:13px;line-height:17px;"
        "color:#c9d1d9;white-space:pre}"
        "</style></head><body><pre>" + body + "</pre></body></html>"
    )
    open(f"{tmp}/{name}.html", "w").write(page)
    print(name, len(lines), "lines")
PYEOF

# HTML → PNG at 2x for crisp text.
for name in live reports devices help report-text; do
	LINES=$(python3 -c "print(sum(1 for _ in open('$TMP/$name.html').read().split('<pre>')[1].split('</pre>')[0].split(chr(10))))")
	H=$((LINES * 17 + 28))
	"$CHROME" --headless --disable-gpu --hide-scrollbars --force-device-scale-factor=2 \
		--window-size=1210,"$H" --screenshot="$OUT/$name.png" "file://$TMP/$name.html" 2>/dev/null
	echo "→ $OUT/$name.png"
done
rm -rf "$TMP"
