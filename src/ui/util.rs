//! Small platform helpers for the GUI.

use std::net::{IpAddr, UdpSocket};

/// Local wall-clock time as `HH:MM`.
#[cfg(windows)]
pub fn now_hhmm() -> String {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: SYSTEMTIME is plain old data and GetLocalTime only writes to it.
    let t = unsafe {
        let mut t: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    format!("{:02}:{:02}", t.wHour, t.wMinute)
}

/// UTC wall-clock time as `HH:MM` (non-Windows fallback).
#[cfg(not(windows))]
pub fn now_hhmm() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60)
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
