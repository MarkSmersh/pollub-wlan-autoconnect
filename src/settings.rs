use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{bail, Context, Result};
use auto_launch::{AutoLaunch, AutoLaunchBuilder};
use keyring::Entry;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::spoof::{Network, DEFAULT_DELAY_SECONDS};

const APP_ID: &str = "pollub-wlan-autoconnect";

#[derive(Deserialize, Serialize)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

#[derive(Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub tray: bool,
    pub remember_accounts: bool,
    pub accounts: Vec<String>,
    pub spoof_adapter: Option<Network>,
    pub auto_spoof: bool,
    pub spoof_delay_seconds: u32,
    #[serde(skip_serializing)]
    spoof_target: Option<Network>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            tray: false,
            remember_accounts: true,
            accounts: Vec::new(),
            spoof_adapter: None,
            auto_spoof: false,
            spoof_delay_seconds: DEFAULT_DELAY_SECONDS,
            spoof_target: None,
        }
    }
}

pub struct Store {
    pub dir: PathBuf,
}

impl Store {
    pub fn open() -> Result<Self> {
        let dir = dirs::config_local_dir()
            .context("Could not locate your user configuration directory")?
            .join(APP_ID);
        fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    pub fn lock(&self) -> Result<File> {
        let lock = self.lock_file("settings.lock")?;
        lock.lock()?;
        Ok(lock)
    }

    pub fn lock_file(&self, name: &str) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.dir.join(name))
    }

    pub fn load(&self) -> Result<Settings> {
        match fs::read(self.dir.join("settings.json")) {
            Ok(bytes) => {
                let mut settings: Settings = serde_json::from_slice(&bytes)
                    .context("Could not read settings.json")?;
                if let Some(previous) = settings.spoof_target.take() {
                    if settings.spoof_adapter.is_none() {
                        settings.spoof_adapter = Some(previous);
                        settings.auto_spoof = true;
                    }
                }
                Ok(settings)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self, settings: &Settings) -> Result<()> {
        self.write("settings.json", &serde_json::to_vec_pretty(settings)?)
    }

    pub fn write(&self, name: &str, data: &[u8]) -> Result<()> {
        let mut file = NamedTempFile::new_in(&self.dir)?;
        file.write_all(data)?;
        file.as_file().sync_all()?;
        file.persist(self.dir.join(name))?;
        Ok(())
    }

    pub fn save_account(&self, credentials: Credentials) -> Result<()> {
        let _lock = self.lock()?;
        let mut settings = self.load()?;
        if !settings.remember_accounts {
            bail!("Account storage is off");
        }

        let entry = Entry::new(APP_ID, &credentials.username)?;
        if settings.accounts.contains(&credentials.username) {
            entry.set_password(&credentials.password)?;
        } else {
            // Record the username first so a crash cannot leave an unlisted vault entry.
            // If saving the password fails, remove the username again.
            settings.accounts.push(credentials.username);
            self.save(&settings)?;
            if let Err(error) = entry.set_password(&credentials.password) {
                settings.accounts.pop();
                self.save(&settings).context("Could not roll back account list")?;
                return Err(error).context("Could not save the password in the system credential store");
            }
        }

        Ok(())
    }

    pub fn select_account(&self, username: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut settings = self.load()?;
        let index = settings.accounts.iter().position(|name| name == username)
            .context("Account is no longer saved")?;
        settings.accounts.remove(index);
        settings.accounts.insert(0, username.to_owned());
        self.save(&settings)
    }

    pub fn remove_account(&self, username: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut settings = self.load()?;
        if settings.accounts.iter().any(|name| name == username) {
            delete_password(username)?;
            settings.accounts.retain(|name| name != username);
            self.save(&settings)?;
        }
        Ok(())
    }

    pub fn set_remember_accounts(&self, enabled: bool, confirmed: &Settings) -> Result<()> {
        let _lock = self.lock()?;
        let mut settings = self.load()?;
        if settings.remember_accounts != confirmed.remember_accounts
            || (!enabled && settings.accounts != confirmed.accounts)
        {
            bail!("Account settings changed. Open Config and try again");
        }
        if !enabled {
            while let Some(username) = settings.accounts.last() {
                delete_password(username)?;
                settings.accounts.pop();
                self.save(&settings)?;
            }
        }
        settings.remember_accounts = enabled;
        self.save(&settings)
    }
}

impl Settings {
    pub fn auto_target(&self) -> Option<&Network> {
        self.spoof_adapter.as_ref().filter(|_| self.auto_spoof)
    }

    pub fn auto_spoof_enabled_on(&self, network: &Network) -> bool {
        self.auto_target().is_some_and(|target| target.same_connection(network))
    }

    pub fn spoof_delay_seconds(&self) -> u32 {
        match self.spoof_delay_seconds {
            0 => DEFAULT_DELAY_SECONDS,
            delay => delay,
        }
    }

    pub fn saved_credentials(&self) -> Result<Credentials> {
        let username = self.accounts.first().filter(|_| self.remember_accounts)
            .context("Choose a saved account in Accounts first")?;
        self.credentials_for(username)
    }

    pub fn credentials_for(&self, username: &str) -> Result<Credentials> {
        if !self.remember_accounts || !self.accounts.iter().any(|name| name == username) {
            bail!("The account is no longer saved");
        }
        let password = Entry::new(APP_ID, username)?
            .get_password()
            .map_err(|_| anyhow::anyhow!(
                "Could not read the selected password. Unlock your system credential store or update the account"
            ))?;
        Ok(Credentials { username: username.to_owned(), password })
    }
}

fn delete_password(username: &str) -> Result<()> {
    match Entry::new(APP_ID, username)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error).context("Could not remove a password from the system credential store"),
    }
}

pub fn autostart() -> Result<AutoLaunch> {
    let executable = env::current_exe()?;
    let executable = executable.to_str().context("The executable path must be valid Unicode")?;
    Ok(AutoLaunchBuilder::new()
        .set_app_name(APP_ID)
        .set_app_path(executable)
        .set_args(&["--autostart"])
        .build()?)
}

pub fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_settings_use_the_default_spoof_delay() -> Result<()> {
        let mut settings: Settings = serde_json::from_str(r#"{"tray":true}"#)?;
        assert!(settings.tray);
        assert!(settings.auto_target().is_none());
        assert_eq!(settings.spoof_delay_seconds(), 10_800);
        settings.spoof_delay_seconds = 42;
        assert_eq!(settings.spoof_delay_seconds(), 42);
        settings.spoof_delay_seconds = 0;
        assert_eq!(settings.spoof_delay_seconds(), 10_800);
        Ok(())
    }

    #[test]
    fn existing_auto_spoof_target_is_kept_as_the_selected_adapter() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store { dir: directory.path().into() };
        store.write("settings.json", br#"{"spoof_target":{"interface":"wlan0","profile":"campus","name":"Campus"}}"#)?;
        let mut settings = store.load()?;
        assert!(settings.auto_target().is_some());
        settings.auto_spoof = false;
        store.save(&settings)?;
        let saved = store.load()?;
        assert!(saved.spoof_adapter.is_some());
        assert!(saved.auto_target().is_none());
        Ok(())
    }

    #[test]
    fn account_storage_defaults_on_and_can_be_disabled() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store { dir: directory.path().into() };
        let defaults = store.load()?;
        assert!(defaults.remember_accounts);
        assert!(!defaults.tray);
        assert!(defaults.accounts.is_empty());

        store.set_remember_accounts(false, &defaults)?;
        assert!(!store.load()?.remember_accounts);
        assert!(store.save_account(Credentials {
            username: "test@example.org".into(),
            password: "pass word!".into(),
        }).is_err());
        Ok(())
    }
}
