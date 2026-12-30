use std::{
    fs::{self, File},
    io,
};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::settings::{remove_if_exists, Store};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
use linux as backend;
#[cfg(target_os = "windows")]
use windows as backend;

const BACKUP_FILE: &str = "wifi-address-backup.json";
pub const DEFAULT_DELAY_SECONDS: u32 = 3 * 60 * 60;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Network {
    interface: String,
    profile: String,
    name: String,
}

impl Network {
    pub fn label(&self) -> String {
        self.name.escape_default().to_string()
    }
}

#[derive(Deserialize, Serialize)]
struct Backup {
    network: Network,
    original_setting: String,
}

fn lock(store: &Store) -> Result<File> {
    let file = store.lock_file("wifi-address.lock")?;
    file.lock()?;
    Ok(file)
}

pub fn current_network() -> Result<Network> {
    backend::current_network()
}

pub fn check_network(network: &Network) -> Result<()> {
    if &current_network()? != network {
        bail!("The selected Wi-Fi network is no longer active");
    }
    backend::read_setting(network)?;
    Ok(())
}

pub fn set_auto(store: &Store, network: Option<Network>) -> Result<()> {
    let _operation = lock(store)?;
    let _settings = store.lock()?;
    let mut settings = store.load()?;
    if let Some(target) = &network {
        check_target(store, target)?;
        check_network(target)?;
    }
    settings.spoof_target = network;
    store.save(&settings)
}

pub fn randomize(store: &Store, network: &Network) -> Result<()> {
    let _operation = lock(store)?;
    change(store, network)
}

pub fn randomize_if_enabled(store: &Store, network: &Network) -> Result<bool> {
    let _operation = lock(store)?;
    if store.load()?.spoof_target.as_ref() != Some(network) {
        return Ok(false);
    }
    change(store, network)?;
    Ok(true)
}

fn change(store: &Store, network: &Network) -> Result<()> {
    if &current_network()? != network {
        bail!("The selected Wi-Fi network is no longer active");
    }

    let backup = check_target(store, network)?;
    let original = backend::read_setting(network)?;
    if backup.is_none() {
        let backup = Backup { network: network.clone(), original_setting: original.clone() };
        store.write(BACKUP_FILE, &serde_json::to_vec(&backup)?)?;
    }
    let address = random_address()?;
    if let Err(error) = backend::apply(network, &address, true) {
        return match backend::apply(network, &original, false) {
            Ok(()) => {
                if backup.is_none() {
                    remove_if_exists(&store.dir.join(BACKUP_FILE))?;
                }
                Err(error)
            }
            Err(recovery) => Err(error).context(format!(
                "Could not restore the previous Wi-Fi setting ({recovery:#}). Use Spoof reset to retry"
            )),
        };
    }
    Ok(())
}

pub fn reset(store: &Store) -> Result<bool> {
    let _operation = lock(store)?;
    {
        let _settings = store.lock()?;
        let mut settings = store.load()?;
        settings.spoof_target = None;
        store.save(&settings)?;
    }

    let Some(backup) = load_backup(store)? else {
        return Ok(false);
    };
    backend::apply(&backup.network, &backup.original_setting, false)?;
    remove_if_exists(&store.dir.join(BACKUP_FILE))?;
    Ok(true)
}

fn check_target(store: &Store, target: &Network) -> Result<Option<Backup>> {
    let backup = load_backup(store)?;
    if backup.as_ref().is_some_and(|saved| &saved.network != target) {
        bail!("Use Spoof reset to restore the previous Wi-Fi setting before changing networks");
    }
    Ok(backup)
}

fn load_backup(store: &Store) -> Result<Option<Backup>> {
    match fs::read(store.dir.join(BACKUP_FILE)) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).context("Could not read the Wi-Fi address backup")?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn random_address() -> Result<String> {
    let mut bytes = [0_u8; 6];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("Could not generate a random MAC address: {error}"))?;
    // Use a locally administered unicast address.
    bytes[0] = (bytes[0] & 0xfc) | 0x02;
    let [a, b, c, d, e, f] = bytes;
    Ok(format!("{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{f:02X}"))
}

#[cfg(target_os = "macos")]
mod backend {
    use super::*;

    fn unsupported<T>() -> Result<T> {
        bail!("Set Private Wi-Fi Address in macOS Wi-Fi settings. macOS controls the rotation schedule")
    }

    pub fn current_network() -> Result<Network> {
        unsupported()
    }

    pub fn read_setting(_: &Network) -> Result<String> {
        unsupported()
    }

    pub fn apply(_: &Network, _: &str, _: bool) -> Result<()> {
        unsupported()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_is_unicast_and_locally_administered() -> Result<()> {
        for _ in 0..64 {
            let address = random_address()?;
            let bytes = address.split(':').map(|part| u8::from_str_radix(part, 16))
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(bytes.len(), 6);
            assert_eq!(bytes[0] & 3, 2);
        }
        Ok(())
    }
}
