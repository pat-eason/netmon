//! LAN device discovery: list the ARP cache, optionally sweeping the local
//! subnet first so quiet devices (a console mid-game, a printer) show up.
//!
//! Passive by default (`arp -a`). `--sweep` sends one UDP datagram per
//! address to port 9 (discard) — enough to make the kernel ARP-resolve every
//! host — waits for replies, then re-reads the cache. No root required.

use std::net::{IpAddr, Ipv4Addr};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::config::detect_default_interface;

#[derive(Clone)]
pub struct Device {
    pub ip: String,
    /// "(incomplete)" when the entry never resolved.
    pub mac: String,
    /// "?" when no hostname is known.
    pub host: String,
    pub iface: String,
    /// Friendly name: alias → ARP hostname → mDNS (filled by names::resolve_devices).
    pub name: String,
    /// MAC vendor from the IEEE OUI registry (filled by names::resolve_devices).
    pub vendor: String,
}

pub fn run_devices(sweep: bool) {
    let iface = detect_default_interface().unwrap_or_default();
    if sweep {
        match subnet_hosts(&iface) {
            Some(hosts) => {
                eprintln!("Sweeping {} addresses on {}…", hosts.len(), iface);
                udp_touch(&hosts);
                std::thread::sleep(Duration::from_millis(2500));
            }
            None => eprintln!(
                "Could not determine a sweepable subnet for {iface} — showing the passive ARP cache."
            ),
        }
    }
    let (devices, unresolved) = list_devices();
    println!(
        "{:<17} {:<19} {:<26} {:<28} IFACE",
        "IP", "MAC", "NAME", "VENDOR"
    );
    for d in &devices {
        let name = if d.name.is_empty() {
            "—".to_string()
        } else {
            truncate(&d.name, 26)
        };
        let vendor = if d.vendor.is_empty() {
            "—".to_string()
        } else {
            truncate(&d.vendor, 28)
        };
        println!(
            "{:<17} {:<19} {:<26} {:<28} {}",
            d.ip, d.mac, name, vendor, d.iface
        );
    }
    println!(
        "\n{} device(s){}{}",
        devices.len(),
        if sweep {
            " after sweep".to_string()
        } else {
            " in the passive ARP cache (use --sweep to probe every subnet address)".to_string()
        },
        if unresolved > 0 {
            format!(" · {unresolved} unresolved address(es) skipped")
        } else {
            String::new()
        }
    );
    println!(
        "Consoles often show no name; match by MAC or vendor (PS5: Settings → Network → Connection Status)."
    );
    if let Some(p) = crate::names::aliases_path() {
        println!(
            "Name your own devices in {} — e.g. {{\"ac:84:c6:3d:5a:27\": \"PS5\"}}",
            p.display()
        );
    }
}

/// Resolved ARP-cache devices (sorted by iface then IP), plus how many
/// unresolved entries were skipped. Multicast/broadcast entries are dropped —
/// they are not pinnable devices.
pub fn list_devices() -> (Vec<Device>, usize) {
    let all = arp_cache();
    let unresolved = all.iter().filter(|d| d.mac == "(incomplete)").count();
    let mut devices: Vec<Device> = all
        .into_iter()
        .filter(|d| d.mac != "(incomplete)" && !is_multicast(d))
        .collect();
    devices.sort_by(|a, b| {
        a.iface
            .cmp(&b.iface)
            .then(ip_key(&a.ip).cmp(&ip_key(&b.ip)))
    });
    crate::names::resolve_devices(&mut devices);
    (devices, unresolved)
}

fn is_multicast(d: &Device) -> bool {
    if d.mac == "ff:ff:ff:ff:ff:ff" {
        return true;
    }
    match d.ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(v)) => v.octets()[0] >= 224,
        Ok(IpAddr::V6(_)) => d.ip.to_lowercase().starts_with("ff"),
        Err(_) => true,
    }
}

/// Subnet hosts of the default interface, for a UI-initiated sweep.
pub fn sweep_subnet() -> Option<Vec<Ipv4Addr>> {
    let iface = detect_default_interface().unwrap_or_default();
    subnet_hosts(&iface)
}

/// Best-effort UDP touch of every host so the kernel ARP-resolves them.
pub fn touch(hosts: &[Ipv4Addr]) {
    udp_touch(hosts);
}

fn truncate(s: &str, n: usize) -> String {
    crate::format::truncate(s, n)
}

fn ip_key(s: &str) -> (u8, u32) {
    match s.parse::<IpAddr>() {
        Ok(IpAddr::V4(v)) => (0, u32::from(v)),
        _ => (1, 0),
    }
}

/// Every usable host address on the interface's IPv4 subnet, or None when the
/// subnet can't be determined or is larger than 4096 addresses.
fn subnet_hosts(iface: &str) -> Option<Vec<Ipv4Addr>> {
    if iface.is_empty() {
        return None;
    }
    let (ip, mask) = ipv4_and_mask(iface)?;
    let net = ip & mask;
    let bcast = ip | !mask;
    let usable = bcast.saturating_sub(net).saturating_sub(1);
    if usable == 0 || usable > 4096 {
        return None;
    }
    Some((net + 1..bcast).map(Ipv4Addr::from).collect())
}

/// Interface IPv4 address + netmask as u32s, parsed from `ifconfig` (macOS)
/// or `ip -4 addr` (Linux) — same command-based approach as config.rs.
fn ipv4_and_mask(iface: &str) -> Option<(u32, u32)> {
    #[cfg(target_os = "macos")]
    {
        // inet 192.168.5.148 netmask 0xffffff00 broadcast 192.168.5.255
        let out = Command::new("ifconfig")
            .arg(iface)
            .stderr(Stdio::null())
            .output()
            .ok()?;
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let t: Vec<&str> = line.split_whitespace().collect();
            if let Some(i) = t.iter().position(|x| *x == "inet") {
                let ip: u32 = t.get(i + 1)?.parse::<Ipv4Addr>().ok()?.into();
                if let Some(j) = t.iter().position(|x| *x == "netmask") {
                    let hex = t.get(j + 1)?.trim_start_matches("0x");
                    let mask = u32::from_str_radix(hex, 16).ok()?;
                    return Some((ip, mask));
                }
            }
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        // inet 192.168.5.148/24 brd 192.168.5.255 scope global dynamic en0
        let out = Command::new("ip")
            .args(["-4", "addr", "show", "dev", iface])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let t: Vec<&str> = line.split_whitespace().collect();
            if let Some(i) = t.iter().position(|x| *x == "inet") {
                let (ip_s, prefix_s) = t.get(i + 1)?.split_once('/')?;
                let ip: u32 = ip_s.parse::<Ipv4Addr>().ok()?.into();
                let prefix: u32 = prefix_s.parse().ok()?;
                let mask = if prefix == 0 {
                    0
                } else if prefix >= 32 {
                    u32::MAX
                } else {
                    u32::MAX << (32 - prefix)
                };
                return Some((ip, mask));
            }
        }
        None
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = iface;
        None
    }
}

/// Best-effort: one UDP byte per host to the discard port, gently paced so
/// the kernel's ARP queue keeps up. Errors are expected and ignored.
fn udp_touch(hosts: &[Ipv4Addr]) {
    use std::net::UdpSocket;
    let sock = match UdpSocket::bind("0.0.0.0:0") {
        Ok(s) => s,
        Err(_) => return,
    };
    let _ = sock.set_nonblocking(true);
    for (i, h) in hosts.iter().enumerate() {
        let _ = sock.send_to(&[0u8; 1], (IpAddr::V4(*h), 9));
        if i % 256 == 255 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn arp_cache() -> Vec<Device> {
    let out = match Command::new("arp").arg("-a").output() {
        Ok(o) => o,
        Err(_) => return Vec::new(),
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(parse_arp_line)
        .collect()
}

pub fn parse_arp_line(line: &str) -> Option<Device> {
    // macOS: ? (192.168.5.34) at a4:b1:c1:d4:e5:f6 on en0 ifscope [ethernet]
    // Linux: ? (192.168.5.34) at a4:b1:c1:d4:e5:f6 [ether] on wlan0
    let t: Vec<&str> = line.split_whitespace().collect();
    if t.len() < 4 || t[2] != "at" {
        return None;
    }
    let ip = t[1]
        .trim_start_matches('(')
        .trim_end_matches(')')
        .to_string();
    if ip.parse::<IpAddr>().is_err() {
        return None;
    }
    let mac = if t[3] == "(incomplete)" || t[3] == "<incomplete>" {
        "(incomplete)".to_string()
    } else {
        t[3].to_string()
    };
    let iface = t
        .iter()
        .position(|&x| x == "on")
        .and_then(|i| t.get(i + 1))
        .map(|s| s.to_string())
        .unwrap_or_else(|| "?".to_string());
    Some(Device {
        ip,
        mac,
        host: t[0].to_string(),
        iface,
        name: String::new(),
        vendor: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_macos_and_linux_arp_lines() {
        let d = parse_arp_line("? (192.168.5.34) at a4:b1:c1:d4:e5:f6 on en0 ifscope [ethernet]")
            .unwrap();
        assert_eq!(d.ip, "192.168.5.34");
        assert_eq!(d.mac, "a4:b1:c1:d4:e5:f6");
        assert_eq!(d.host, "?");
        assert_eq!(d.iface, "en0");

        let l = parse_arp_line("? (192.168.5.1) at ac:84:c6:3d:5a:27 [ether] on wlan0").unwrap();
        assert_eq!(l.mac, "ac:84:c6:3d:5a:27");
        assert_eq!(l.iface, "wlan0");

        let inc = parse_arp_line("? (192.168.5.99) at (incomplete) on en0 ifscope").unwrap();
        assert_eq!(inc.mac, "(incomplete)");

        assert!(parse_arp_line("garbage").is_none());
        assert!(parse_arp_line("not an ip (x.y.z.w) at ff on en0").is_none());
    }
}
