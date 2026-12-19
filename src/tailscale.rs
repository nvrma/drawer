//! Machines on your tailnet, listed without adding them by hand.
//!
//! drawer asks the Tailscale client already on this computer, with
//! `tailscale status --json`. That command only reads: drawer never changes
//! Tailscale's settings, and never writes a tailnet machine to your ssh config
//! unless you save it yourself. Connecting still goes through your own `ssh`,
//! with the usual host-key checks.
//!
//! Names come from the network, so they're checked against a strict character
//! set before they can reach an ssh command line.

use std::collections::HashSet;
use std::net::IpAddr;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;

use crate::hosts::Host;

/// Systems with no ssh server to log in to.
const NO_SHELL: [&str; 3] = ["ios", "android", "tvos"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Device {
    /// Short name, the first part of `dns_name`.
    pub name: String,
    /// Full MagicDNS name, without the trailing dot.
    pub dns_name: String,
    pub ips: Vec<IpAddr>,
    pub os: String,
    pub online: bool,
    /// Unix time, for machines that are offline.
    pub last_seen: Option<i64>,
    /// Yours, a tagged server, or shared with you. False for the personal
    /// devices of other people on the same tailnet.
    pub mine: bool,
    /// Runs Tailscale SSH, so logging in needs no password or key.
    pub tailscale_ssh: bool,
}

impl Device {
    /// Whether an ssh `HostName` means this device.
    pub fn is_at(&self, hostname: &str) -> bool {
        let h = hostname.trim_end_matches('.').trim_matches(['[', ']']);
        h.eq_ignore_ascii_case(&self.dns_name)
            || h.eq_ignore_ascii_case(&self.name)
            || h.parse::<IpAddr>().is_ok_and(|ip| self.ips.contains(&ip))
    }

    /// `linux`, `macOS`, `windows`: as Tailscale spells it.
    pub fn system(&self) -> &str {
        if self.os.is_empty() { "unknown system" } else { &self.os }
    }

    /// `offline · 3d ago`, or `offline`.
    pub fn offline_text(&self) -> String {
        match self.last_seen {
            Some(t) => format!("offline · {}", ago(chrono::Utc::now().timestamp() - t)),
            None => "offline".into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tailnet {
    /// MagicDNS suffix, e.g. `tail1234.ts.net`.
    pub name: String,
    /// This computer can look up MagicDNS names. If not, machines are reached
    /// by their Tailscale address.
    pub dns: bool,
    pub devices: Vec<Device>,
}

impl Tailnet {
    /// What to hand `ssh` to reach `d`.
    fn dest(&self, d: &Device) -> Option<String> {
        if self.dns {
            return Some(d.dns_name.clone());
        }
        d.ips.iter().find(|ip| ip.is_ipv4()).or(d.ips.first()).map(|ip| ip.to_string())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Status {
    /// No Tailscale client on this computer, or it hasn't been asked yet.
    #[default]
    Absent,
    /// Installed but not connected, in a word or two.
    Off(&'static str),
    On(Tailnet),
}

/// `DRAWER_NO_TAILSCALE=1` leaves Tailscale alone entirely.
pub fn enabled() -> bool {
    std::env::var_os("DRAWER_NO_TAILSCALE").is_none_or(|v| v.is_empty())
}

/// Where the client may be. The macOS app carries its command line inside the
/// bundle and doesn't put it on PATH.
#[cfg(not(windows))]
const CLIENTS: [&str; 4] = [
    "tailscale",
    "/usr/local/bin/tailscale",
    "/opt/homebrew/bin/tailscale",
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
];

/// The Windows installer puts it on PATH and in Program Files.
#[cfg(windows)]
const CLIENTS: [&str; 2] = ["tailscale", r"C:\Program Files\Tailscale\tailscale.exe"];

/// Ask the local client. None means it didn't answer in time; keep whatever
/// was known before.
pub async fn status() -> Option<Status> {
    let mut installed = false;
    for client in CLIENTS {
        let run = tokio::process::Command::new(client)
            .args(["status", "--json"])
            // The macOS app binary is also the GUI; this makes it a plain CLI.
            .env("TAILSCALE_BE_CLI", "1")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output();
        let out = match tokio::time::timeout(Duration::from_secs(4), run).await {
            Err(_) => return None,
            Ok(Err(_)) => continue,
            Ok(Ok(out)) => out,
        };
        installed = true;
        let Some((mut status, me)) = parse(&out.stdout) else { continue };
        if let Status::On(t) = &mut status {
            t.dns = resolves(&me).await;
        }
        return Some(status);
    }
    Some(if installed { Status::Off("off") } else { Status::Absent })
}

/// Whether MagicDNS works here, by looking this computer's own name up. It can
/// be on for the tailnet and still off on this computer.
async fn resolves(me: &Device) -> bool {
    if me.dns_name.is_empty() {
        return false;
    }
    let look = tokio::net::lookup_host((me.dns_name.as_str(), 22));
    match tokio::time::timeout(Duration::from_millis(1500), look).await {
        Ok(Ok(mut addrs)) => addrs.any(|a| me.ips.contains(&a.ip())),
        _ => false,
    }
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && !s.starts_with(['-', '.'])
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

fn device(v: &Value) -> Option<Device> {
    let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default();
    let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    let filled = |k: &str| v.get(k).and_then(Value::as_array).is_some_and(|a| !a.is_empty());
    let dns_name = text("DNSName").trim_end_matches('.').to_string();
    if !valid_name(&dns_name) {
        return None;
    }
    let name = dns_name.split('.').next().unwrap_or_default().to_string();
    let ips = v
        .get("TailscaleIPs")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|ip| ip.as_str()?.parse().ok()).collect())
        .unwrap_or_default();
    Some(Device {
        name,
        dns_name,
        ips,
        os: text("OS").chars().filter(|c| c.is_ascii_alphanumeric()).take(16).collect(),
        online: flag("Online") && !flag("Expired"),
        last_seen: chrono::DateTime::parse_from_rfc3339(text("LastSeen"))
            .ok()
            .map(|t| t.timestamp())
            // "Never" and "right now" both arrive as the year 1.
            .filter(|t| *t > 0),
        mine: false,
        tailscale_ssh: filled("sshHostKeys"),
    })
}

/// Read `tailscale status --json`. Returns the status and this computer.
fn parse(json: &[u8]) -> Option<(Status, Device)> {
    let v: Value = serde_json::from_slice(json).ok()?;
    match v.get("BackendState")?.as_str()? {
        "Running" => {}
        "NeedsLogin" | "NeedsMachineAuth" => return Some((Status::Off("signed out"), Device::default())),
        "Starting" | "NoState" => return Some((Status::Off("starting"), Device::default())),
        _ => return Some((Status::Off("off"), Device::default())),
    }
    let name = v.get("MagicDNSSuffix").and_then(Value::as_str).unwrap_or_default().to_string();
    let this = v.get("Self").unwrap_or(&Value::Null);
    let me = device(this).unwrap_or_default();
    let user = this.get("UserID").and_then(Value::as_i64);
    let mut devices: Vec<Device> = v
        .get("Peer")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|peers| peers.values())
        // Not machines of this tailnet: people you shared something with, and
        // VPN exit nodes (Mullvad adds hundreds).
        .filter(|p| p.get("ShareeNode").and_then(Value::as_bool) != Some(true))
        .filter(|p| p.get("Location").is_none_or(Value::is_null))
        .filter_map(|p| {
            let mut d = device(p)?;
            let tagged = p.get("Tags").and_then(Value::as_array).is_some_and(|t| !t.is_empty());
            let shared = p.get("AltSharerUserID").and_then(Value::as_i64).is_some_and(|id| id != 0);
            d.mine = tagged || shared || p.get("UserID").and_then(Value::as_i64) == user;
            Some(d)
        })
        .filter(|d| !NO_SHELL.contains(&d.os.to_ascii_lowercase().as_str()))
        .collect();
    devices.sort_by(|a, b| a.dns_name.cmp(&b.dns_name));
    Some((Status::On(Tailnet { name, dns: false, devices }), me))
}

/// The machine list: everything in the ssh config, then the tailnet machines
/// it doesn't already cover, online ones first.
///
/// A config machine whose address is a tailnet machine isn't listed twice; it
/// just learns whether that machine is online.
pub fn merge(config: &[Host], tailnet: Option<&Tailnet>) -> Vec<Host> {
    let mut out = config.to_vec();
    let Some(t) = tailnet else { return out };
    let mut covered = HashSet::new();
    for h in &mut out {
        let at = h.hostname.as_deref().unwrap_or(&h.alias);
        if let Some(d) = t.devices.iter().find(|d| d.is_at(at)) {
            covered.insert(d.dns_name.as_str());
            h.device = Some(d.clone());
        }
    }
    let mut taken: HashSet<String> = config.iter().map(|h| h.alias.clone()).collect();
    let mut found = Vec::new();
    for d in t.devices.iter().filter(|d| !covered.contains(d.dns_name.as_str())) {
        let Some(dest) = t.dest(d) else { continue };
        // A config machine with the same name goes somewhere else (the same
        // box over your LAN, say), so both stay reachable.
        let alias = [d.name.clone(), format!("{}-ts", d.name), d.dns_name.clone()]
            .into_iter()
            .find(|a| !taken.contains(a))
            .unwrap_or_else(|| d.dns_name.clone());
        taken.insert(alias.clone());
        found.push(Host {
            hostname: Some(dest.clone()),
            dest: Some(dest),
            device: Some(d.clone()),
            ..Host::new(alias)
        });
    }
    let online = |h: &Host| h.device.as_ref().is_some_and(|d| d.online);
    found.sort_by(|a, b| online(b).cmp(&online(a)).then_with(|| a.alias.cmp(&b.alias)));
    out.extend(found);
    out
}

/// `5m ago`, `3h ago`, `12d ago`.
fn ago(secs: i64) -> String {
    match secs {
        i64::MIN..60 => "just now".into(),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86_400 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"{
      "BackendState": "Running",
      "MagicDNSSuffix": "tail1234.ts.net",
      "Self": {"DNSName": "laptop.tail1234.ts.net.", "OS": "linux", "UserID": 7, "TailscaleIPs": ["100.64.0.1"], "Online": true},
      "Peer": {
        "a": {"DNSName": "media.tail1234.ts.net.", "OS": "linux", "UserID": 7, "Online": true,
              "TailscaleIPs": ["100.64.0.2", "fd7a::2"], "LastSeen": "0001-01-01T00:00:00Z", "sshHostKeys": ["ssh-ed25519 AAAA"]},
        "b": {"DNSName": "attic.tail1234.ts.net.", "OS": "linux", "UserID": 7, "Online": false,
              "TailscaleIPs": ["100.64.0.3"], "LastSeen": "2026-11-30T10:00:00Z"},
        "c": {"DNSName": "phone.tail1234.ts.net.", "OS": "iOS", "UserID": 7, "Online": true, "TailscaleIPs": ["100.64.0.4"]},
        "d": {"DNSName": "ci.tail1234.ts.net.", "OS": "linux", "UserID": 99, "Tags": ["tag:ci"], "Online": true, "TailscaleIPs": ["100.64.0.5"]},
        "e": {"DNSName": "sams-mac.tail1234.ts.net.", "OS": "macOS", "UserID": 8, "Online": true, "TailscaleIPs": ["100.64.0.6"]},
        "f": {"DNSName": "media.other-net.ts.net.", "OS": "linux", "UserID": 9, "AltSharerUserID": 9, "Online": true, "TailscaleIPs": ["100.64.0.7"]},
        "g": {"DNSName": "se-sto-wg-001.mullvad.ts.net.", "OS": "", "UserID": 1, "Online": true, "Location": {"Country": "Sweden"}, "TailscaleIPs": ["100.64.0.8"]},
        "h": {"DNSName": "theirs.x.ts.net.", "OS": "linux", "UserID": 3, "ShareeNode": true, "TailscaleIPs": ["100.64.0.9"]},
        "i": {"DNSName": "-oProxyCommand=x.ts.net.", "OS": "linux", "UserID": 7, "Online": true, "TailscaleIPs": ["100.64.0.10"]},
        "j": {"DNSName": "", "HostName": "funnel-ingress-node", "OS": "linux", "Online": true, "TailscaleIPs": ["100.64.0.11"]}
      }
    }"#;

    fn tailnet() -> Tailnet {
        match parse(STATUS.as_bytes()) {
            Some((Status::On(t), me)) => {
                assert_eq!(me.dns_name, "laptop.tail1234.ts.net");
                Tailnet { dns: true, ..t }
            }
            other => panic!("{other:?}"),
        }
    }

    fn at(alias: &str, hostname: &str) -> Host {
        Host { hostname: Some(hostname.into()), source: Some("/c".into()), ..Host::new(alias) }
    }

    #[test]
    fn lists_machines_you_can_log_in_to() {
        let t = tailnet();
        let names: Vec<_> = t.devices.iter().map(|d| d.dns_name.as_str()).collect();
        // No phone, exit node, sharee, nameless node or hostile name.
        assert_eq!(
            names,
            [
                "attic.tail1234.ts.net",
                "ci.tail1234.ts.net",
                "media.other-net.ts.net",
                "media.tail1234.ts.net",
                "sams-mac.tail1234.ts.net"
            ]
        );
        let mine: Vec<_> = t.devices.iter().map(|d| d.mine).collect();
        assert_eq!(mine, [true, true, true, true, false]);
        assert!(t.devices[3].tailscale_ssh && t.devices[3].last_seen.is_none());
        assert!(!t.devices[0].online && t.devices[0].last_seen.is_some());
    }

    #[test]
    fn says_why_it_is_off() {
        let off = |s: &str| parse(format!(r#"{{"BackendState":"{s}"}}"#).as_bytes()).unwrap().0;
        assert_eq!(off("Stopped"), Status::Off("off"));
        assert_eq!(off("NeedsLogin"), Status::Off("signed out"));
        assert_eq!(off("Starting"), Status::Off("starting"));
        assert!(parse(b"failed to connect to local tailscaled").is_none());
        // A running client with nobody else on the tailnet.
        assert!(matches!(
            parse(br#"{"BackendState":"Running","Peer":null}"#),
            Some((Status::On(t), _)) if t.devices.is_empty()
        ));
    }

    #[test]
    fn adds_what_the_config_does_not_cover() {
        let t = tailnet();
        // By full name, by address and by short name: all the same machine.
        for hostname in ["media.tail1234.ts.net", "MEDIA.tail1234.ts.net.", "100.64.0.2", "fd7a::2"] {
            let hosts = merge(&[at("box", hostname)], Some(&t));
            assert!(hosts[0].device.as_ref().is_some_and(|d| d.online), "{hostname}");
            assert!(!hosts[1..].iter().any(|h| h.dest.as_deref() == Some("media.tail1234.ts.net")), "{hostname}");
        }
        // Online first, then by name; the config keeps its own order on top.
        let hosts = merge(&[at("zed", "192.168.1.2"), at("ci", "192.168.1.9")], Some(&t));
        let names: Vec<_> = hosts.iter().map(|h| h.alias.as_str()).collect();
        assert_eq!(names, ["zed", "ci", "ci-ts", "media", "media-ts", "sams-mac", "attic"]);
        assert!(hosts[0].device.is_none() && hosts[1].device.is_none());
        assert!(hosts[2].is_tailnet() && !hosts[1].is_tailnet());
        assert_eq!(hosts[2].dest(), "ci.tail1234.ts.net");
        assert_eq!(merge(&[at("zed", "x")], None).len(), 1);
    }

    #[test]
    fn falls_back_to_addresses_without_magicdns() {
        let t = Tailnet { dns: false, ..tailnet() };
        let hosts = merge(&[], Some(&t));
        let media = hosts.iter().find(|h| h.device.as_ref().unwrap().dns_name == "media.tail1234.ts.net").unwrap();
        assert_eq!(media.dest(), "100.64.0.2");
    }

    #[test]
    fn time_since() {
        assert_eq!(ago(-5), "just now");
        assert_eq!(ago(59), "just now");
        assert_eq!(ago(61), "1m ago");
        assert_eq!(ago(7300), "2h ago");
        assert_eq!(ago(86_400 * 14 + 5), "14d ago");
    }
}
