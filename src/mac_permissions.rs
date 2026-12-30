use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::{
    session,
    settings::Store,
    spoof::{self, ConnectionAddresses, Network},
    tui,
};

#[derive(Deserialize, Serialize)]
pub enum MacAction {
    EnableAuto(Network),
    Random(Network),
    Reset(Network),
    Automatic(Network, Vec<ConnectionAddresses>),
}

impl MacAction {
    fn apply(self, store: &Store) -> Result<bool> {
        match self {
            Self::EnableAuto(network) => spoof::set_auto(store, Some(network))?,
            Self::Random(network) => {
                spoof::select(store, network.clone())?;
                spoof::randomize(store, &network)?;
            }
            Self::Reset(network) => spoof::reset(store, &network)?,
            Self::Automatic(network, routes) => {
                if !store.load()?.auto_spoof_enabled_on(&network)
                    || !spoof::connections_use_adapter(&network, &routes)?
                {
                    return Ok(false);
                }
                return spoof::randomize_if_enabled(store, &network);
            }
        }
        Ok(true)
    }
}

pub fn mac_action(store: &Store, action: MacAction) -> Result<bool> {
    #[cfg(windows)]
    if !windows::is_administrator() {
        return windows::request_mac_action(store, action);
    }
    action.apply(store)
}

pub fn run_interface(store: &Store) -> Result<()> {
    let _window = session::lock_interface(store)?;
    #[cfg(windows)]
    {
        use std::io::{self, IsTerminal};
        if io::stdin().is_terminal() && io::stdout().is_terminal() && !windows::is_administrator() {
            return match windows::launch_as_administrator("--administrator-ui", true) {
                Ok(_) => Ok(()),
                Err(error) => tui::run_with_notice(store, Some(format!("{error:#}"))),
            };
        }
    }
    tui::run(store)
}

#[cfg(windows)]
pub fn run_administrator_interface(store: &Store) -> Result<()> {
    windows::require_administrator()?;
    let _console = session::bind_current_console()?;
    // The original interface holds the lease until Windows starts this process.
    for _ in 0..40 {
        if let Ok(_window) = session::lock_interface(store) {
            return tui::run(store);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    anyhow::bail!("POLLUB WLAN is already open")
}

#[cfg(windows)]
pub fn run_administrator_action(store: &Store, payload: &str) -> Result<()> {
    windows::run_action(store, payload)
}

#[cfg(windows)]
pub fn start_administrator_login() -> Result<bool> {
    if windows::is_administrator() {
        return Ok(false);
    }
    windows::launch_as_administrator("--login-session", false)?;
    Ok(true)
}

#[cfg(windows)]
mod windows {
    use std::{
        env,
        io,
        os::windows::{
            ffi::OsStrExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::PathBuf,
    };

    use anyhow::{bail, Context};
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use windows_sys::Win32::{
        Foundation::{ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_ELEVATION_REQUIRED, WAIT_OBJECT_0},
        System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE},
        UI::{
            Shell::{IsUserAnAdmin, ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
            WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL},
        },
    };

    use super::*;

    const CANCELED_MAC_ACTION: u32 = 3;
    const ADMIN_REQUIRED: &str =
        "MAC address could not be changed because administrator privileges were not granted.";

    #[derive(Deserialize, Serialize)]
    struct Request {
        config_dir: PathBuf,
        action: MacAction,
    }

    pub(super) fn is_administrator() -> bool {
        // This only checks the current Windows access token.
        unsafe { IsUserAnAdmin() != 0 }
    }

    pub(super) fn require_administrator() -> Result<()> {
        if !is_administrator() {
            bail!("{ADMIN_REQUIRED}");
        }
        Ok(())
    }

    pub(super) fn launch_as_administrator(parameters: &str, visible: bool) -> Result<OwnedHandle> {
        let exe: Vec<u16> = env::current_exe()?.as_os_str().encode_wide().chain([0]).collect();
        let parameters: Vec<u16> = parameters.encode_utf16().chain([0]).collect();
        let verb: Vec<u16> = "runas".encode_utf16().chain([0]).collect();
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: verb.as_ptr(),
            lpFile: exe.as_ptr(),
            lpParameters: parameters.as_ptr(),
            nShow: if visible { SW_SHOWNORMAL } else { SW_HIDE },
            ..Default::default()
        };
        // The structure and all null-terminated strings stay valid through this call.
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error().is_some_and(|code| {
                [ERROR_CANCELLED, ERROR_ACCESS_DENIED, ERROR_ELEVATION_REQUIRED].contains(&(code as u32))
            }) {
                bail!("{ADMIN_REQUIRED}");
            }
            return Err(error).context("Could not request administrator privileges");
        }
        if info.hProcess.is_null() {
            bail!("Windows did not return a handle for the elevated process");
        }
        // SEE_MASK_NOCLOSEPROCESS transfers the process handle to this caller.
        Ok(unsafe { OwnedHandle::from_raw_handle(info.hProcess) })
    }

    pub(super) fn request_mac_action(store: &Store, action: MacAction) -> Result<bool> {
        let request = Request { config_dir: store.dir.clone(), action };
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&request)?);
        let process = launch_as_administrator(&format!("--administrator-mac {payload}"), false)?;
        // The owned handle remains live through the wait and exit-code query.
        if unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error()).context("Could not wait for the elevated MAC operation");
        }
        let mut code = 0;
        if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } == 0 {
            return Err(io::Error::last_os_error()).context("Could not read the elevated MAC operation result");
        }
        match code {
            0 => Ok(true),
            CANCELED_MAC_ACTION => Ok(false),
            _ => bail!("The elevated MAC operation failed. Confirm the adapter supports MAC changes and approve UAC with the same Windows account."),
        }
    }

    pub(super) fn run_action(store: &Store, payload: &str) -> Result<()> {
        require_administrator()?;
        let request: Request = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload)?)?;
        if request.config_dir != store.dir {
            bail!("The elevated process belongs to a different Windows account");
        }
        if !request.action.apply(store)? {
            std::process::exit(CANCELED_MAC_ACTION as i32);
        }
        Ok(())
    }
}
