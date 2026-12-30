use std::process::Command;

use anyhow::{bail, Context, Result};

use super::Network;

const MAC_SETTING: &str = "802-11-wireless.cloned-mac-address";

fn nmcli(args: &[&str]) -> Result<String> {
    let output = Command::new("nmcli")
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .context("MAC rotation on Linux requires NetworkManager and nmcli")?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        bail!("NetworkManager could not update Wi-Fi: {}", reason.trim());
    }
    Ok(String::from_utf8(output.stdout)?.trim_end_matches('\n').to_owned())
}

pub fn current_network() -> Result<Network> {
    let list = nmcli(&["--terse", "--escape", "no", "--fields", "TYPE,UUID,DEVICE",
        "connection", "show", "--active"])?;
    let mut wifi = list.lines().filter_map(|line| {
        let mut fields = line.splitn(3, ':');
        match (fields.next()?, fields.next()?, fields.next()?) {
            ("802-11-wireless" | "wifi", uuid, device) if !device.is_empty() => Some((uuid, device)),
            _ => None,
        }
    });
    let (uuid, device) = wifi.next().context("Connect to the campus Wi-Fi first")?;
    if wifi.next().is_some() {
        bail!("Disconnect other Wi-Fi interfaces before choosing a network");
    }
    let name = nmcli(&["--get-values", "802-11-wireless.ssid", "--escape", "no",
        "connection", "show", "uuid", uuid])?;
    Ok(Network { interface: device.into(), profile: uuid.into(), name })
}

pub fn read_setting(network: &Network) -> Result<String> {
    nmcli(&["--get-values", MAC_SETTING, "--escape", "no",
        "connection", "show", "uuid", &network.profile])
}

pub fn apply(network: &Network, setting: &str, rotating: bool) -> Result<()> {
    let active = current_network().as_ref().is_ok_and(|wifi| wifi == network);
    if rotating && !active {
        bail!("The selected Wi-Fi network is no longer active");
    }

    let setting = if setting == "--" { "" } else { setting };
    nmcli(&["--wait", "15", "connection", "modify", "uuid", &network.profile, MAC_SETTING, setting])?;
    if active {
        nmcli(&["--wait", "25", "connection", "up", "uuid", &network.profile,
            "ifname", &network.interface])?;
    }
    if rotating {
        let address = nmcli(&["--get-values", "GENERAL.HWADDR", "--escape", "no",
            "device", "show", &network.interface])?;
        if !address.eq_ignore_ascii_case(setting) {
            bail!("The Wi-Fi driver did not apply the random address");
        }
    }
    Ok(())
}
