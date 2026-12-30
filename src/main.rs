mod mac_permissions;
mod portal;
mod session;
mod settings;
mod spoof;
mod tray;
mod tui;

use std::env;

use anyhow::{bail, Result};
use session::Session;
use settings::{Credentials, Store};

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if matches!(args.as_slice(), [option] if option == "--help" || option == "-h") {
        println!("pollub-wlan-autoconnect [USERNAME PASSWORD | --stop | --status]");
        println!("Run without arguments for Start, Accounts, Config, and Spoof.");
        return Ok(());
    }

    let store = Store::open()?;
    match args.as_slice() {
        [] => mac_permissions::run_interface(&store),
        #[cfg(windows)]
        [option] if option == "--tray-open" => session::run_console_interface(&store),
        #[cfg(windows)]
        [option] if option == "--administrator-ui" => mac_permissions::run_administrator_interface(&store),
        #[cfg(windows)]
        [option, payload] if option == "--administrator-mac" => mac_permissions::run_administrator_action(&store, payload),
        [option] if option == "--status" => {
            let status = session::status(&store);
            println!("{}", if status.is_empty() { "No login status yet" } else { &status });
            if let Some(seconds) = session::auto_spoof_seconds(&store) {
                println!("Next MAC change in {seconds} seconds");
            }
            Ok(())
        }
        [option] if option == "--stop" => {
            println!("{}", if session::stop(&store)? { "Stop requested" } else { "No login session is running" });
            Ok(())
        }
        [option] if option == "--tray-session" => session::tray_session(&store),
        [option] if option == "--autostart" => autostart(&store),
        #[cfg(windows)]
        [option] if option == "--login-session" => login_session(&store),
        [username, password] => {
            let credentials = Credentials { username: username.clone(), password: password.clone() };
            Session::begin(&store)?.run(credentials, false, true, || {})
        }
        _ => bail!("Run with --help for usage"),
    }
}

#[cfg(windows)]
fn autostart(store: &Store) -> Result<()> {
    if store.load()?.auto_spoof && !session::is_running(store)? {
        match mac_permissions::start_administrator_login() {
            Ok(true) => return Ok(()),
            Ok(false) => (),
            Err(error) => eprintln!("{error:#}"),
        }
    }
    let mut command = std::process::Command::new(env::current_exe()?);
    command.arg("--login-session")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    session::hide_console(&mut command);
    command.spawn()?;
    Ok(())
}

#[cfg(not(windows))]
fn autostart(store: &Store) -> Result<()> {
    login_session(store)
}

fn login_session(store: &Store) -> Result<()> {
    let session = Session::begin(store)?;
    let result: Result<_> = (|| {
        let _lock = store.lock()?;
        let settings = store.load()?;
        Ok((settings.saved_credentials()?, settings.tray))
    })();
    match result {
        Ok((credentials, tray)) => session.run(credentials, tray, false, || {}),
        Err(error) => {
            session.status(&format!("Autostart could not sign in: {error:#}"));
            Err(error)
        }
    }
}
