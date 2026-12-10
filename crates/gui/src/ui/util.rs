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

/// Whether a capture device is a Bluetooth headset in hands-free mode.
/// Opening it switches the headset to its telephone profile, which makes
/// both directions narrow-band (muffled) until the microphone is released.
pub fn is_bluetooth_hands_free(device_name: &str) -> bool {
    let n = device_name.to_lowercase();
    ["hands-free", "handsfree", "ハンズフリー"]
        .iter()
        .any(|k| n.contains(k))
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

#[cfg(test)]
mod bluetooth_tests {
    use super::is_bluetooth_hands_free;

    #[test]
    fn detects_hands_free_names() {
        assert!(is_bluetooth_hands_free(
            "Headset (WH-1000XM4 Hands-Free AG Audio)"
        ));
        assert!(is_bluetooth_hands_free(
            "ヘッドセット (Buds ハンズフリー AG オーディオ)"
        ));
        assert!(!is_bluetooth_hands_free("Microphone (Realtek(R) Audio)"));
    }
}
