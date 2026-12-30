use std::process::Command;

use anyhow::{bail, Context, Result};

use super::Network;

fn query(operation: &str, network: Option<&Network>, setting: &str) -> Result<String> {
    let mut command = Command::new("powershell.exe");
    command
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(include_str!("windows.ps1"))
        .env("POLLUB_WIFI_OPERATION", operation)
        .env("POLLUB_WIFI_VALUE", setting);
    if let Some(network) = network {
        command.env("POLLUB_WIFI_INTERFACE", &network.interface)
            .env("POLLUB_WIFI_PROFILE", &network.profile);
    }
    crate::session::hide_console(&mut command);
    let output = command.output().context("Could not open Windows PowerShell for Wi-Fi settings")?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        bail!("{}", reason.trim());
    }
    Ok(String::from_utf8(output.stdout)?.trim_end_matches(['\r', '\n']).to_owned())
}

pub fn current_network() -> Result<Network> {
    serde_json::from_str(&query("current", None, "")?).context("Could not read the Windows Wi-Fi connection")
}

pub fn read_setting(network: &Network) -> Result<String> {
    query("read", Some(network), "")
}

pub fn apply(network: &Network, setting: &str, rotating: bool) -> Result<()> {
    query(if rotating { "rotate" } else { "restore" }, Some(network), setting)?;
    Ok(())
}
