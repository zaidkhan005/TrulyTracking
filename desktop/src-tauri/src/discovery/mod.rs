//! LAN discovery over mDNS (DNS-SD) for phone ↔ desktop sync.
//!
//! The desktop advertises `_focusledger._tcp.local.` with TXT records
//! (`device_id`, `name`, `protocol`, `version`) and its local host name.
//! The Android companion browses the same service type with `NsdManager` and
//! matches the `device_id` from the scanned pairing QR, so sync keeps working
//! on local Wi-Fi when the desktop's IP address changes.
//!
//! Nothing leaves the local network segment: mDNS is link-local multicast.
//! Tailscale sync needs no discovery because the QR carries the Tailscale IP.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};

pub const SERVICE_TYPE: &str = "_focusledger._tcp.local.";
pub const TXT_DEVICE_ID: &str = "device_id";
pub const TXT_NAME: &str = "name";
pub const TXT_PROTOCOL: &str = "protocol";
pub const TXT_VERSION: &str = "version";
pub const PROTOCOL_VERSION: &str = "1";
/// Upper bound for a discovery window. Browsing blocks the calling thread.
pub const MAX_BROWSE_WINDOW: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    #[error("mDNS error: {0}")]
    Mdns(#[from] mdns_sd::Error),
    #[error("invalid discovery input: {0}")]
    Invalid(String),
}

/// One FocusLedger instance found on the local network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanService {
    pub instance: String,
    pub host: String,
    pub addresses: Vec<String>,
    pub port: u16,
    pub device_id: Option<String>,
    pub name: Option<String>,
    pub protocol: Option<String>,
}

impl LanService {
    fn from_resolved(resolved: &ResolvedService) -> Self {
        let mut addresses: Vec<String> = resolved
            .get_addresses_v4()
            .into_iter()
            .map(|ip| ip.to_string())
            .collect();
        addresses.sort();
        Self {
            instance: resolved.get_fullname().to_string(),
            host: resolved.get_hostname().to_string(),
            addresses,
            port: resolved.get_port(),
            device_id: resolved
                .get_property_val_str(TXT_DEVICE_ID)
                .map(str::to_string),
            name: resolved.get_property_val_str(TXT_NAME).map(str::to_string),
            protocol: resolved
                .get_property_val_str(TXT_PROTOCOL)
                .map(str::to_string),
        }
    }

    /// Base URL a phone or another client can use to reach this instance.
    pub fn base_url(&self) -> String {
        let host = self.host.trim_end_matches('.');
        format!("http://{host}:{}", self.port)
    }
}

/// DNS-SD instance names must be short, single-label UTF-8 text. Keep ASCII
/// letters, digits, spaces, hyphens and underscores so the name survives every
/// mDNS implementation (including Android's `NsdManager`).
pub fn sanitize_instance_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == ' ' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned
        .trim_matches(|ch: char| ch == '-' || ch == ' ')
        .trim();
    if trimmed.is_empty() {
        "FocusLedger Desktop".to_string()
    } else {
        trimmed.chars().take(40).collect()
    }
}

/// Build the `.local.` host name for the SRV/A records. Keeps only valid
/// hostname characters so mDNS answers resolve cleanly.
pub fn sanitize_host_name(raw: &str) -> String {
    let base = raw.trim().trim_end_matches('.');
    let base = base.strip_suffix(".local").unwrap_or(base);
    let cleaned: String = base
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let label = cleaned.trim_matches('-');
    if label.is_empty() {
        "focusledger.local.".to_string()
    } else {
        format!("{label}.local.")
    }
}

/// A running mDNS advertisement. Dropping it unregisters the service and
/// stops the daemon background thread.
pub struct Advertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Advertiser {
    /// Advertise the local FocusLedger server on `port` over mDNS with the
    /// host's current addresses (auto-updated when interfaces change).
    pub fn start(
        port: u16,
        device_id: &str,
        device_name: &str,
        version: &str,
    ) -> Result<Self, DiscoveryError> {
        if port == 0 {
            return Err(DiscoveryError::Invalid("port must not be zero".to_string()));
        }
        let device_id = device_id.trim();
        if device_id.is_empty() {
            return Err(DiscoveryError::Invalid(
                "device_id must not be empty".to_string(),
            ));
        }
        let daemon = ServiceDaemon::new()?;
        let instance = sanitize_instance_name(device_name);
        let host = sanitize_host_name(device_name);
        let properties: std::collections::HashMap<String, String> = [
            (TXT_DEVICE_ID, device_id),
            (TXT_NAME, device_name),
            (TXT_PROTOCOL, PROTOCOL_VERSION),
            (TXT_VERSION, version),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
        let info = ServiceInfo::new(SERVICE_TYPE, &instance, &host, (), port, properties)?
            .enable_addr_auto();
        let fullname = info.get_fullname().to_string();
        daemon.register(info)?;
        Ok(Self { daemon, fullname })
    }

    pub fn fullname(&self) -> &str {
        &self.fullname
    }
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}

/// Browse for FocusLedger services for at most `window` (capped at
/// [`MAX_BROWSE_WINDOW`]). Blocks the calling thread; call it from a blocking
/// task on the server runtime.
///
/// `exclude_device_id` drops the local machine's own advertisement.
pub fn browse_for(
    window: Duration,
    exclude_device_id: Option<&str>,
) -> Result<Vec<LanService>, DiscoveryError> {
    let window = window.min(MAX_BROWSE_WINDOW);
    let daemon = ServiceDaemon::new()?;
    let receiver = daemon.browse(SERVICE_TYPE)?;
    let deadline = Instant::now() + window;
    let mut found: BTreeMap<String, LanService> = BTreeMap::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match receiver.recv_timeout(remaining) {
            Ok(ServiceEvent::ServiceResolved(resolved)) => {
                let service = LanService::from_resolved(&resolved);
                if exclude_device_id.is_some() && service.device_id.as_deref() == exclude_device_id
                {
                    continue;
                }
                found.insert(service.instance.clone(), service);
            }
            Ok(_) => {}
            Err(mdns_sd::RecvTimeoutError::Timeout) => break,
            Err(mdns_sd::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = daemon.stop_browse(SERVICE_TYPE);
    let _ = daemon.shutdown();
    Ok(found.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_names_are_safe_and_short() {
        assert_eq!(
            sanitize_instance_name("Zaid's MacBook Pro"),
            "Zaid-s MacBook Pro"
        );
        assert_eq!(sanitize_instance_name("   "), "FocusLedger Desktop");
        assert_eq!(sanitize_instance_name("---"), "FocusLedger Desktop");
        let long = sanitize_instance_name(&"a".repeat(100));
        assert_eq!(long.len(), 40);
        assert!(!sanitize_instance_name("desk\n.local").contains('\n'));
    }

    #[test]
    fn host_names_end_in_local_dot() {
        assert_eq!(sanitize_host_name("zaids-mac.local"), "zaids-mac.local.");
        assert_eq!(sanitize_host_name("Zaid's Mac!"), "zaid-s-mac.local.");
        assert_eq!(sanitize_host_name(""), "focusledger.local.");
        assert_eq!(sanitize_host_name("..."), "focusledger.local.");
    }

    #[test]
    fn base_url_strips_trailing_dot() {
        let service = LanService {
            instance: "FocusLedger Desktop._focusledger._tcp.local.".to_string(),
            host: "zaids-mac.local.".to_string(),
            addresses: vec!["192.168.1.20".to_string()],
            port: 4321,
            device_id: Some("desktop-abc".to_string()),
            name: Some("Zaid's Mac".to_string()),
            protocol: Some("1".to_string()),
        };
        assert_eq!(service.base_url(), "http://zaids-mac.local:4321");
    }

    #[test]
    fn advertiser_rejects_invalid_input() {
        assert!(matches!(
            Advertiser::start(0, "desktop-abc", "Desk", "0.1.0"),
            Err(DiscoveryError::Invalid(_))
        ));
        assert!(matches!(
            Advertiser::start(4321, "  ", "Desk", "0.1.0"),
            Err(DiscoveryError::Invalid(_))
        ));
    }

    #[test]
    fn advertiser_registers_and_browse_finds_it_or_network_is_unavailable() {
        // Multicast may be blocked in some sandboxes; a registration error is
        // tolerated, but when registration works the same-host browse must
        // either see the service or time out cleanly without an error.
        let advertiser =
            match Advertiser::start(4321, "desktop-test-id", "FocusLedger Test", "0.1.0") {
                Ok(advertiser) => advertiser,
                Err(error) => {
                    eprintln!("mDNS multicast unavailable in this environment: {error}");
                    return;
                }
            };
        assert!(advertiser.fullname().contains("_focusledger._tcp.local."));
        let found = browse_for(Duration::from_millis(1500), None).expect("browse starts");
        eprintln!("mDNS browse found {} service(s)", found.len());
        for service in &found {
            assert_eq!(service.port, 4321);
            assert!(service.base_url().starts_with("http://"));
        }
        if found
            .iter()
            .any(|service| service.device_id.as_deref() == Some("desktop-test-id"))
        {
            let excluded = browse_for(Duration::from_millis(800), Some("desktop-test-id"))
                .expect("browse starts");
            assert!(excluded
                .iter()
                .all(|service| service.device_id.as_deref() != Some("desktop-test-id")));
        }
    }
}
