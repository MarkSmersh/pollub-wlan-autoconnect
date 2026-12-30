use std::process::Command;

use anyhow::{bail, Context, Result};

use super::{AdapterKind, Network};

fn nmcli(args: &[&str]) -> Result<String> {
    let output = Command::new("nmcli")
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .context("MAC rotation on Linux requires NetworkManager and nmcli")?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        bail!("NetworkManager could not complete the adapter operation: {}", reason.trim());
    }
    Ok(String::from_utf8(output.stdout)?.trim_end_matches('\n').to_owned())
}

pub fn connected_networks() -> Result<Vec<Network>> {
    let list = nmcli(&["--terse", "--escape", "no", "--fields", "TYPE,UUID,DEVICE,NAME",
        "connection", "show", "--active"])?;
    Ok(parse_networks(&list))
}

fn parse_networks(list: &str) -> Vec<Network> {
    list.lines().filter_map(|line| {
        let mut fields = line.splitn(4, ':');
        let kind = match fields.next()? {
            "802-11-wireless" | "wifi" => AdapterKind::Wifi,
            "802-3-ethernet" | "ethernet" => AdapterKind::Ethernet,
            _ => return None,
        };
        let profile = fields.next()?;
        let interface = fields.next()?;
        if profile.is_empty() || interface.is_empty() || interface == "--" {
            return None;
        }
        Some(Network {
            interface: interface.into(),
            profile: profile.into(),
            name: fields.next()?.into(),
            adapter_name: interface.into(),
            kind,
        })
    }).collect()
}

fn mac_setting(network: &Network) -> &'static str {
    match network.kind {
        AdapterKind::Wifi => "802-11-wireless.cloned-mac-address",
        AdapterKind::Ethernet => "802-3-ethernet.cloned-mac-address",
    }
}

pub fn read_setting(network: &Network) -> Result<String> {
    nmcli(&["--get-values", mac_setting(network), "--escape", "no",
        "connection", "show", "uuid", &network.profile])
}

pub fn apply(network: &Network, setting: &str, rotating: bool) -> Result<()> {
    let active = connected_networks()?.iter().any(|entry| entry.same_connection(network));
    if rotating && !active {
        bail!("The selected adapter is no longer connected to this network");
    }

    let setting = if setting == "--" { "" } else { setting };
    nmcli(&["--wait", "15", "connection", "modify", "uuid", &network.profile, mac_setting(network), setting])?;
    if active {
        nmcli(&["--wait", "25", "connection", "up", "uuid", &network.profile,
            "ifname", &network.interface])?;
    }
    if rotating {
        let address = nmcli(&["--get-values", "GENERAL.HWADDR", "--escape", "no",
            "device", "show", &network.interface])?;
        if !address.eq_ignore_ascii_case(setting) {
            bail!("The adapter driver did not apply the random address");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_ethernet_and_wifi_with_their_own_mac_settings() {
        let list = "802-3-ethernet:uuid-1:eth0:Campus: Wired\n\
                    802-11-wireless:uuid-2:wlan0:Campus Wi-Fi\n\
                    vpn:uuid-3:tun0:VPN\n\
                    802-3-ethernet:uuid-4:--:Inactive";
        let adapters = parse_networks(list);
        assert_eq!(adapters.len(), 2);
        assert_eq!(adapters[0].interface, "eth0");
        assert_eq!(adapters[0].name, "Campus: Wired");
        assert_eq!(mac_setting(&adapters[0]), "802-3-ethernet.cloned-mac-address");
        assert_eq!(adapters[1].interface, "wlan0");
        assert_eq!(mac_setting(&adapters[1]), "802-11-wireless.cloned-mac-address");
    }
}
