use std::io::{self, Write};

use anyhow::{bail, Result};

use crate::{
    session::{self, Session},
    settings::{self, Credentials, Store},
    spoof,
};

pub fn run(store: &Store) -> Result<()> {
    loop {
        println!("\nPOLLUB WLAN\n1. Start\n2. Accounts\n3. Config\n4. Stop\n5. Spoof random\n6. Spoof reset\n0. Exit");
        let status = session::status(store);
        if !status.is_empty() {
            println!("Last login status: {status}");
        }
        let result = match prompt("> ")?.as_deref() {
            Some("1") => start(store),
            Some("2") => accounts(store),
            Some("3") => config(store),
            Some("4") => session::stop(store).map(|running| {
                println!("{}", if running { "Stop requested" } else { "No login session is running" });
            }),
            Some("5") => spoof_random(store),
            Some("6") => spoof_reset(store),
            Some("0") | None => return Ok(()),
            _ => continue,
        };
        if let Err(error) = result {
            eprintln!("{error:#}");
        }
    }
}

fn spoof_random(store: &Store) -> Result<()> {
    let network = spoof::current_network()?;
    if prompt(&format!("Change the Wi-Fi address on {}? Wi-Fi will briefly disconnect. [y/N] ", network.label()))?.as_deref() == Some("y") {
        spoof::randomize(store, &network)?;
        println!("Random Wi-Fi address applied.");
    }
    Ok(())
}

fn spoof_reset(store: &Store) -> Result<()> {
    if prompt("Restore the previous Wi-Fi address setting and turn off auto-spoof? [y/N] ")?.as_deref() == Some("y") {
        if spoof::reset(store)? {
            println!("Previous Wi-Fi address setting restored. Auto-spoof is off.");
        } else {
            println!("Auto-spoof is off. There is no saved Wi-Fi address setting to restore.");
        }
    }
    Ok(())
}

fn start(store: &Store) -> Result<()> {
    let settings = store.load()?;
    let credentials = if let Some(username) = settings.accounts.first().filter(|_| settings.remember_accounts) {
        println!("1. Use {username}\n2. Enter credentials for this session\n0. Back");
        match prompt("> ")?.as_deref() {
            Some("1") => {
                let _lock = store.lock()?;
                store.load()?.credentials_for(username)?
            }
            Some("2") => credentials()?,
            _ => return Ok(()),
        }
    } else {
        credentials()?
    };

    if settings.tray {
        session::start_in_tray(credentials)?;
        println!("Login started in the tray. You can close this terminal.");
        Ok(())
    } else {
        println!("Starting login. Use Ctrl+C to exit or --stop from another terminal.");
        Session::begin(store)?.run(credentials, false, true, || {})
    }
}

fn accounts(store: &Store) -> Result<()> {
    let settings = store.load()?;
    if !settings.remember_accounts {
        println!("Account storage is off. Enable it in Config to save an account.");
        return Ok(());
    }
    for (index, username) in settings.accounts.iter().enumerate() {
        let active = if index == 0 { " (selected)" } else { "" };
        println!("{}. {username}{active}", index + 1);
    }
    println!("a. Add or update account\ns. Select account\nr. Remove account\n0. Back");
    match prompt("> ")?.as_deref() {
        Some("a") => store.save_account(credentials()?),
        Some("s") => {
            if let Some(username) = choose_account(&settings.accounts)? {
                store.select_account(username)?;
            }
            Ok(())
        }
        Some("r") => {
            if let Some(username) = choose_account(&settings.accounts)? {
                if prompt(&format!("Remove {username} and its password? [y/N] "))?.as_deref() == Some("y") {
                    store.remove_account(username)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn config(store: &Store) -> Result<()> {
    let settings = store.load()?;
    let autostart = settings::autostart().and_then(|entry| Ok(entry.is_enabled()?));
    let autostart_label = match &autostart {
        Ok(enabled) => on_off(*enabled),
        Err(_) => "unavailable",
    };
    let auto_spoof_label = settings.spoof_target.as_ref()
        .map_or_else(|| "off".to_owned(), |network| format!("on for {}", network.label()));
    println!("1. Tray [{}]\n2. Autostart [{}]\n3. Save accounts [{}]\n4. Auto-spoof [{}]\n5. Delay [{} seconds]\n0. Back",
        on_off(settings.tray), autostart_label, on_off(settings.remember_accounts),
        auto_spoof_label, settings.spoof_delay_seconds());
    match prompt("> ")?.as_deref() {
        Some("1") => {
            let _lock = store.lock()?;
            let mut settings = store.load()?;
            settings.tray = !settings.tray;
            store.save(&settings)?;
            println!("Tray is {} for the next login session.", on_off(settings.tray));
        }
        Some("2") => {
            let _lock = store.lock()?;
            let entry = settings::autostart()?;
            if entry.is_enabled()? {
                entry.disable()?;
                println!("Autostart is off.");
            } else {
                store.load()?.saved_credentials()?;
                entry.enable()?;
                println!("Autostart is on for the next desktop login.");
            }
        }
        Some("3") => {
            let settings = store.load()?;
            if settings.remember_accounts && !settings.accounts.is_empty()
                && prompt("Remove all saved accounts and passwords? [y/N] ")?.as_deref() != Some("y")
            {
                return Ok(());
            }
            store.set_remember_accounts(!settings.remember_accounts, &settings)?;
            println!("Account storage is {}.", on_off(!settings.remember_accounts));
        }
        Some("4") => {
            if settings.spoof_target.is_some() {
                spoof::set_auto(store, None)?;
                println!("Auto-spoof is off.");
            } else {
                let network = spoof::current_network()?;
                if prompt(&format!("Enable auto-spoof for {}? [y/N] ", network.label()))?.as_deref() == Some("y") {
                    spoof::set_auto(store, Some(network))?;
                    println!("Auto-spoof is on.");
                }
            }
        }
        Some("5") => {
            if let Some(value) = prompt("Delay in seconds (0 restores the 10800-second default): ")? {
                let seconds = value.parse::<u32>()
                    .map_err(|_| anyhow::anyhow!("Enter a nonnegative whole number of seconds"))?;
                let _lock = store.lock()?;
                let mut settings = store.load()?;
                settings.spoof_delay_seconds = seconds;
                store.save(&settings)?;
                println!("Auto-spoof delay is {} seconds.", settings.spoof_delay_seconds());
            }
        }
        _ => (),
    }
    Ok(())
}

fn on_off(enabled: bool) -> &'static str {
    if enabled { "on" } else { "off" }
}

fn choose_account(accounts: &[String]) -> Result<Option<&str>> {
    if accounts.is_empty() {
        bail!("There are no saved accounts");
    }
    let Some(choice) = prompt("Account number (0 to go back): ")? else {
        return Ok(None);
    };
    if choice == "0" {
        return Ok(None);
    }
    let index = choice.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
    match index.and_then(|n| accounts.get(n)) {
        Some(username) => Ok(Some(username)),
        None => bail!("Choose one of the listed account numbers"),
    }
}

fn credentials() -> Result<Credentials> {
    let username = prompt("Campus email: ")?.unwrap_or_default();
    if username.is_empty() || username.chars().any(char::is_control) {
        bail!("Enter a valid campus username");
    }
    let password = rpassword::prompt_password("Password: ")?;
    if password.is_empty() {
        bail!("Enter a password");
    }
    Ok(Credentials { username, password })
}

fn prompt(label: &str) -> io::Result<Option<String>> {
    print!("{label}");
    io::stdout().flush()?;
    let mut input = String::new();
    if io::stdin().read_line(&mut input)? == 0 {
        return Ok(None);
    }
    Ok(Some(input.trim().to_owned()))
}
