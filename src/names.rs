//! Friendly names for processes and LAN devices.
//!
//! Processes: the outermost `.app` bundle in the executable path collapses
//! every helper into one name ("Google Chrome"); reverse-DNS daemons fold to
//! a title-cased segment ("io.tailscale.ipn.macsys.network-extension" →
//! "Tailscale"); anything else passes through.
//!
//! Devices: user aliases (aliases.json in the app-data dir) win, then the ARP
//! hostname, then mDNS (cached for an hour), and a MAC-vendor column from the
//! IEEE registry bundled in the binary (oui-data crate).

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::devices::Device;

fn data_root() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "netmon").map(|d| d.data_dir().to_path_buf())
}

/// Where users can name their own devices: `{ "<mac-or-ip>": "PS5" }`.
pub fn aliases_path() -> Option<PathBuf> {
    data_root().map(|d| d.join("aliases.json"))
}

pub fn friendly_process(name: &str) -> String {
    // Outermost .app bundle wins: every Chrome helper lives under
    // "/Applications/Google Chrome.app/..." → "Google Chrome".
    if let Some(app) = name.split('/').find(|c| c.ends_with(".app")) {
        return app.trim_end_matches(".app").to_string();
    }
    let base = name.rsplit('/').next().unwrap_or(name);
    let base = base.strip_suffix(".exe").unwrap_or(base);
    // Reverse-DNS daemon names: io.tailscale.ipn.macsys.network-extension.
    if base.contains('.') && !base.contains(' ') {
        let segs: Vec<&str> = base.split('.').collect();
        if segs.len() >= 2 && !segs[1].chars().all(|c| c.is_ascii_digit()) {
            let head = if matches!(
                segs[0],
                "com" | "org" | "net" | "io" | "dev" | "co" | "app" | "local"
            ) {
                segs[1]
            } else {
                segs[0]
            };
            if !head.is_empty()
                && head
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return title_case(head);
            }
        }
    }
    base.to_string()
}

fn title_case(s: &str) -> String {
    s.split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// "0:17:88:4c:fc:9a" / "AC-84-C6-3D-5A-27" → "0017884cfc9a"
pub fn normalize_mac(mac: &str) -> String {
    mac.split([':', '-'])
        .map(|g| format!("{:0>2}", g.trim()))
        .collect::<String>()
        .to_lowercase()
}

fn normalize_alias_key(k: &str) -> String {
    let k = k.trim().to_lowercase();
    if k.contains(':') || k.contains('-') {
        normalize_mac(&k)
    } else {
        k
    }
}

pub fn load_aliases() -> HashMap<String, String> {
    let Some(path) = aliases_path() else {
        return HashMap::new();
    };
    let Ok(txt) = std::fs::read_to_string(&path) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_str::<HashMap<String, String>>(&txt) else {
        eprintln!("netmon: ignoring malformed aliases file {}", path.display());
        return HashMap::new();
    };
    raw.into_iter()
        .map(|(k, v)| (normalize_alias_key(&k), v))
        .collect()
}

/// MAC vendor from the bundled IEEE registry (oui-data crate: MA-L/MA-M/MA-S,
/// no downloads). ALL-CAPS organization names get title-cased for display.
pub fn vendor_of(mac: &str) -> Option<String> {
    oui_data::lookup(mac).map(|r| pretty_org(r.organization()))
}

pub fn pretty_org(org: &str) -> String {
    let letters: Vec<char> = org.chars().filter(|c| c.is_alphabetic()).collect();
    if !letters.is_empty() && letters.iter().all(|c| c.is_uppercase()) {
        org.split_whitespace()
            .map(|w| {
                let mut c = w.chars();
                match c.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        org.to_string()
    }
}

/// Bonjour/mDNS name for a LAN IP (macOS only), ".local" stripped.
#[cfg(target_os = "macos")]
pub fn mdns_name(ip: &str) -> Option<String> {
    let out = Command::new("dscacheutil")
        .args(["-q", "host", "-a", "ip", ip])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(rest) = line.trim().strip_prefix("name:") {
            let n = rest.trim().trim_end_matches(".local").to_string();
            if !n.is_empty() {
                return Some(n);
            }
        }
    }
    None
}

#[cfg(not(target_os = "macos"))]
pub fn mdns_name(_ip: &str) -> Option<String> {
    None
}

/// Fill in `name` (alias → ARP hostname → mDNS) and `vendor` (OUI) for a
/// device list. Slow by design (mDNS per device, registry load) — callers
/// run it on background threads.
pub fn resolve_devices(devices: &mut [Device]) {
    let aliases = load_aliases();
    // Reverse mDNS is slow (~200 ms per unnamed device) and rarely changes —
    // cache results for an hour next to the reports.
    let cache_path = data_root().map(|d| d.join("mdns-cache.json"));
    let mut cache: HashMap<String, (Option<String>, u64)> = cache_path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|txt| serde_json::from_str(&txt).ok())
        .unwrap_or_default();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut dirty = false;
    for d in devices.iter_mut() {
        let mac = normalize_mac(&d.mac);
        if let Some(v) = vendor_of(&d.mac) {
            d.vendor = v;
        }
        if let Some(a) = aliases
            .get(mac.as_str())
            .or_else(|| aliases.get(d.ip.as_str()))
        {
            d.name = a.clone();
        } else if d.host != "?" && !d.host.is_empty() {
            d.name = d.host.clone();
        } else {
            let cached = cache
                .get(&d.ip)
                .filter(|(_, t)| t + 3600 > now)
                .map(|(n, _)| n.clone());
            let name = match cached {
                Some(n) => n,
                None => {
                    let n = mdns_name(&d.ip);
                    cache.insert(d.ip.clone(), (n.clone(), now));
                    dirty = true;
                    n
                }
            };
            if let Some(n) = name {
                d.name = n;
            }
        }
    }
    if dirty {
        if let (Some(p), Ok(txt)) = (&cache_path, serde_json::to_string(&cache)) {
            let _ = std::fs::write(p, txt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_collapses_app_bundles() {
        assert_eq!(
            friendly_process("/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Versions/1.0/Helpers/Google Chrome Helper (Aperitif).app/Contents/MacOS/Google Chrome Helper (Aperitif)"),
            "Google Chrome"
        );
        assert_eq!(
            friendly_process("/Applications/Safari.app/Contents/MacOS/Safari"),
            "Safari"
        );
    }

    #[test]
    fn friendly_folds_reverse_dns_and_exes() {
        assert_eq!(
            friendly_process("io.tailscale.ipn.macsys.network-extension"),
            "Tailscale"
        );
        assert_eq!(
            friendly_process("com.microsoft.edgemac.helper"),
            "Microsoft"
        );
        assert_eq!(friendly_process("opencode.exe"), "opencode");
        assert_eq!(friendly_process("curl"), "curl");
        assert_eq!(friendly_process("python3.14"), "python3.14");
        assert_eq!(
            friendly_process("Google Chrome Helper (Aperitif)"),
            "Google Chrome Helper (Aperitif)"
        );
    }

    #[test]
    fn macs_and_alias_keys_normalize() {
        assert_eq!(normalize_mac("0:17:88:4c:fc:9a"), "0017884cfc9a");
        assert_eq!(normalize_mac("AC-84-C6-3D-5A-27"), "ac84c63d5a27");
        assert_eq!(normalize_alias_key("AC:84:C6:3D:5A:27"), "ac84c63d5a27");
        assert_eq!(normalize_alias_key("192.168.1.50"), "192.168.1.50");
    }

    #[test]
    fn vendor_lookup_hits_bundled_registry() {
        let v = vendor_of("0:0:0:0:0:0").unwrap_or_default();
        assert!(v.to_uppercase().contains("XEROX"), "got {v:?}");
        assert_eq!(pretty_org("SONY CORPORATION"), "Sony Corporation");
        assert_eq!(
            pretty_org("Arcadyan Technology Corp."),
            "Arcadyan Technology Corp."
        );
    }
}
