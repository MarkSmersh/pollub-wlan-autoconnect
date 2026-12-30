use std::{ffi::OsString, io, os::windows::ffi::OsStringExt, path::PathBuf, process::Command};

use anyhow::{bail, Context, Result};

use super::{ConnectionAddresses, Network};

fn query(
    operation: &str,
    network: Option<&Network>,
    setting: &str,
    route: Option<&ConnectionAddresses>,
) -> Result<String> {
    let mut buffer = [0_u16; 260];
    // GetSystemDirectoryW fills this buffer with Windows' trusted system directory.
    let size = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(
            buffer.as_mut_ptr(), buffer.len() as u32,
        )
    } as usize;
    if size == 0 {
        return Err(io::Error::last_os_error()).context("Could not locate the Windows system directory");
    }
    if size >= buffer.len() {
        bail!("The Windows system directory path is too long");
    }
    let powershell = PathBuf::from(OsString::from_wide(&buffer[..size])).join(r"WindowsPowerShell\v1.0\powershell.exe");
    let mut command = Command::new(powershell);
    command
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(include_str!("windows.ps1"))
        .env("POLLUB_WIFI_OPERATION", operation)
        .env("POLLUB_WIFI_VALUE", setting);
    if let Some(network) = network {
        command.env("POLLUB_WIFI_INTERFACE", &network.interface)
            .env("POLLUB_WIFI_PROFILE", &network.profile);
    }
    if let Some(route) = route {
        command.env("POLLUB_ROUTE_LOCAL", route.local.to_string())
            .env("POLLUB_ROUTE_REMOTE", route.remote.to_string());
    }
    crate::session::hide_console(&mut command);
    let output = command.output().context("Could not open Windows PowerShell for network adapter settings")?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        bail!("{}", reason.trim());
    }
    Ok(String::from_utf8(output.stdout)?.trim_end_matches(['\r', '\n']).to_owned())
}

pub fn connected_networks() -> Result<Vec<Network>> {
    serde_json::from_str(&query("connected", None, "", None)?)
        .context("Could not read the connected Windows network adapters")
}

pub fn read_setting(network: &Network) -> Result<String> {
    query("read", Some(network), "", None)
}

pub fn connection_uses_adapter(network: &Network, connection: &ConnectionAddresses) -> Result<bool> {
    serde_json::from_str(&query("route", Some(network), "", Some(connection))?)
        .context("Could not verify the Windows portal route")
}

pub fn apply(network: &Network, setting: &str, rotating: bool) -> Result<()> {
    query(if rotating { "rotate" } else { "restore" }, Some(network), setting, None)?;
    Ok(())
}
