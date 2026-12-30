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

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum AdapterKind {
    #[default]
    Wifi,
    Ethernet,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Network {
    interface: String,
    profile: String,
    name: String,
    #[serde(default)]
    adapter_name: String,
    #[serde(default)]
    kind: AdapterKind,
}

impl Network {
    pub fn label(&self) -> String {
        let adapter_name = if self.adapter_name.is_empty() {
            &self.interface
        } else {
            &self.adapter_name
        };
        let kind = match self.kind {
            AdapterKind::Wifi => "Wi-Fi",
            AdapterKind::Ethernet => "Ethernet",
        };
        format!("{} ({kind}, {})", adapter_name.escape_debug(), self.name.escape_debug())
    }

    pub fn same_connection(&self, other: &Self) -> bool {
        self.interface == other.interface && self.profile == other.profile && self.kind == other.kind
    }

    pub fn same_setting(&self, other: &Self) -> bool {
        self.kind == other.kind && if cfg!(windows) {
            self.interface == other.interface
        } else {
            self.profile == other.profile
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Backup {
    network: Network,
    original_setting: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SavedBackups {
    List(Vec<Backup>),
    Previous(Backup),
}

fn lock(store: &Store) -> Result<File> {
    let file = store.lock_file("wifi-address.lock")?;
    file.lock()?;
    Ok(file)
}

pub fn connected_networks() -> Result<Vec<Network>> {
    let mut networks = backend::connected_networks()?;
    networks.sort_by_key(Network::label);
    Ok(networks)
}

pub fn check_network(network: &Network) -> Result<()> {
    require_connected(network)?;
    backend::read_setting(network)?;
    Ok(())
}

fn require_connected(network: &Network) -> Result<()> {
    if !backend::connected_networks()?.iter().any(|active| active.same_connection(network)) {
        bail!("The selected adapter is no longer connected to this network");
    }
    Ok(())
}

pub fn select(store: &Store, network: Network) -> Result<()> {
    let _operation = lock(store)?;
    require_connected(&network)?;
    let _settings = store.lock()?;
    let mut settings = store.load()?;
    settings.spoof_adapter = Some(network);
    store.save(&settings)
}

pub fn set_auto(store: &Store, enabled_on: Option<Network>) -> Result<()> {
    let _operation = lock(store)?;
    if let Some(target) = &enabled_on {
        check_network(target)?;
    }
    let _settings = store.lock()?;
    let mut settings = store.load()?;
    settings.auto_spoof = enabled_on.is_some();
    if let Some(network) = enabled_on {
        settings.spoof_adapter = Some(network);
    }
    store.save(&settings)
}

pub fn randomize(store: &Store, network: &Network) -> Result<()> {
    let _operation = lock(store)?;
    change(store, network)
}

pub fn randomize_if_enabled(store: &Store, network: &Network) -> Result<bool> {
    let _operation = lock(store)?;
    if !store.load()?.auto_target().is_some_and(|current| current.same_connection(network)) {
        return Ok(false);
    }
    change(store, network)?;
    Ok(true)
}

fn change(store: &Store, network: &Network) -> Result<()> {
    require_connected(network)?;
    let address = random_address()?;
    let mut backups = load_backups(store)?;
    let new_backup = !backups.iter().any(|saved| saved.network.same_setting(network));
    let original = backend::read_setting(network)?;
    if new_backup {
        backups.push(Backup { network: network.clone(), original_setting: original.clone() });
        save_backups(store, &backups)?;
    }
    if let Err(error) = backend::apply(network, &address, true) {
        let restore = match backend::read_setting(network) {
            Ok(current) if current == original => Ok(()),
            _ => backend::apply(network, &original, false),
        };
        return match restore {
            Ok(()) => {
                if new_backup {
                    backups.pop();
                    save_backups(store, &backups)?;
                }
                Err(error)
            }
            Err(recovery) => Err(error).context(format!(
                "Could not restore the previous adapter setting ({recovery:#}). Use Spoof reset to retry"
            )),
        };
    }
    Ok(())
}

pub fn saved_networks(store: &Store) -> Result<Vec<Network>> {
    Ok(load_backups(store)?.into_iter().map(|backup| backup.network).collect())
}

pub fn reset(store: &Store, network: &Network) -> Result<()> {
    let _operation = lock(store)?;
    let mut backups = load_backups(store)?;
    let index = backups.iter().position(|saved| saved.network.same_setting(network))
        .context("The saved adapter setting was already restored")?;
    {
        let _settings = store.lock()?;
        let mut settings = store.load()?;
        settings.auto_spoof = false;
        store.save(&settings)?;
    }

    let backup = &backups[index];
    backend::apply(&backup.network, &backup.original_setting, false)?;
    backups.remove(index);
    save_backups(store, &backups)
}

fn save_backups(store: &Store, backups: &[Backup]) -> Result<()> {
    if backups.is_empty() {
        remove_if_exists(&store.dir.join(BACKUP_FILE))?;
    } else {
        store.write(BACKUP_FILE, &serde_json::to_vec(backups)?)?;
    }
    Ok(())
}

fn load_backups(store: &Store) -> Result<Vec<Backup>> {
    match fs::read(store.dir.join(BACKUP_FILE)) {
        Ok(bytes) => match serde_json::from_slice(&bytes).context("Could not read the adapter address backup")? {
            SavedBackups::List(backups) => Ok(backups),
            SavedBackups::Previous(backup) => Ok(vec![backup]),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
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

    pub fn connected_networks() -> Result<Vec<Network>> {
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
