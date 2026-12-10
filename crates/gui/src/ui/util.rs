//! Small platform helpers for the GUI.

use std::net::{IpAddr, UdpSocket};

/// Local wall-clock time as `HH:MM`.
pub fn now_hhmm() -> String {
    chrono::Local::now().format("%H:%M").to_string()
}

/// Best-effort list of local IP addresses that peers could connect to.
///
/// Asks the OS which source address it would use towards a public address and
/// towards the Tailscale CGNAT range. `connect` on a UDP socket only selects a
/// route; no packet is sent.
pub fn local_addresses() -> Vec<IpAddr> {
    let mut out = Vec::new();
    for probe in ["8.8.8.8:80", "100.100.100.100:80"] {
        let ip = UdpSocket::bind("0.0.0.0:0")
            .and_then(|s| s.connect(probe).map(|_| s))
            .and_then(|s| s.local_addr())
            .map(|a| a.ip());
        if let Ok(ip) = ip
            && !ip.is_unspecified()
            && !out.contains(&ip)
        {
            out.push(ip);
        }
    }
    out
}

/// Whether `ip` is in the CGNAT range used by Tailscale and many other VPNs.
pub fn is_vpn_like(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (64..128).contains(&o[1])
        }
        IpAddr::V6(_) => false,
    }
}
