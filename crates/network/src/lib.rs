//! Shared NetworkManager security semantics and existing 802.1X profile activation.
use std::{
    io,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Open,
    EnhancedOpen,
    Personal,
    Enterprise,
    Unsupported,
}

pub fn security(label: &str) -> Security {
    let label = label.trim().to_ascii_uppercase();
    if label.is_empty() || label == "--" {
        Security::Open
    } else if label.contains("802.1X")
        || label.contains("8021X")
        || label.contains("EAP")
        || label.contains("ENTERPRISE")
        || label.contains("SUITE-B")
    {
        Security::Enterprise
    } else if label.split_whitespace().any(|part| part.starts_with("OWE"))
        && !label.contains("PSK")
        && !label.contains("WEP")
    {
        Security::EnhancedOpen
    } else if label.contains("WEP")
        || label.contains("WPA")
        || label.contains("SAE")
        || label.contains("PSK")
    {
        Security::Personal
    } else {
        Security::Unsupported
    }
}

pub fn fields(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut escaped = false;
    for character in line.chars() {
        match character {
            ':' if !escaped => fields.push(String::new()),
            '\\' if !escaped => {
                escaped = true;
                continue;
            }
            other => fields.last_mut().expect("initial field").push(other),
        }
        escaped = false;
    }
    if escaped {
        fields.last_mut().expect("initial field").push('\\');
    }
    fields
}

fn nmcli(args: &[&str], timeout: Duration) -> io::Result<String> {
    if timeout.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "NetworkManager timeout",
        ));
    }
    let output = Command::new("timeout")
        .args([
            "--kill-after=1s",
            &format!("{:.3}s", timeout.as_secs_f64().max(0.001)),
            "nmcli",
        ])
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "NetworkManager: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    String::from_utf8(output.stdout).map_err(io::Error::other)
}

/// Use saved NetworkManager EAP settings, including the user's CA validation,
/// identity and secret agent. Never construct an insecure default EAP profile.
/// Returns false if a profile must be configured using NetworkManager's editor.
pub fn connect_saved_enterprise(ssid: &str, bssid: &str) -> io::Result<bool> {
    let until = Instant::now() + Duration::from_secs(12);
    let list = nmcli(
        &["-t", "-f", "UUID,TYPE", "connection", "show"],
        Duration::from_secs(3),
    )?;
    for line in list.lines() {
        let row = fields(line);
        let [uuid, kind] = row.as_slice() else {
            continue;
        };
        if !matches!(kind.as_str(), "802-11-wireless" | "wifi") {
            continue;
        }
        let left = until.saturating_duration_since(Instant::now());
        let values = nmcli(
            &[
                "-g",
                "802-11-wireless.ssid,802-11-wireless-security.key-mgmt",
                "connection",
                "show",
                "uuid",
                uuid,
            ],
            left.min(Duration::from_secs(3)),
        )?;
        let mut lines = values.lines();
        let name = lines.next().unwrap_or_default();
        let mode = lines.next().unwrap_or_default();
        if fields(name).join(":") == ssid
            && matches!(mode, "wpa-eap" | "wpa-eap-suite-b-192" | "ieee8021x")
        {
            nmcli(
                &[
                    "--wait",
                    "20",
                    "connection",
                    "up",
                    "uuid",
                    uuid,
                    "ap",
                    bssid,
                ],
                Duration::from_secs(25),
            )?;
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_eap_and_enhanced_open() {
        assert_eq!(security("--"), Security::Open);
        assert_eq!(security("OWE-TM"), Security::EnhancedOpen);
        assert_eq!(security("WPA2 WPA3"), Security::Personal);
        assert_eq!(security("WPA2 802.1X"), Security::Enterprise);
        assert_eq!(security("WPA-EAP-SUITE-B-192"), Security::Enterprise);
        assert_eq!(security("unknown"), Security::Unsupported);
    }
    #[test]
    fn parses_escaped_nmcli_fields() {
        assert_eq!(fields(r"a\:b:c\\d"), vec!["a:b", "c\\d"]);
    }
}
