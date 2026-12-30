use std::io::{self, IsTerminal, Write};

use anyhow::{bail, Result};

use crate::{
    mac_permissions::{self, MacAction},
    session::{self, Session},
    settings::{self, Credentials, Store},
    spoof,
};

mod interactive;

pub fn run(store: &Store) -> Result<()> {
    run_with_notice(store, None)
}

pub fn run_with_notice(store: &Store, startup_notice: Option<String>) -> Result<()> {
    if io::stdin().is_terminal() && io::stdout().is_terminal() {
        return interactive::run(store, startup_notice);
    }
    if let Some(message) = startup_notice {
        eprintln!("{message}");
    }

    loop {
        println!("\nPOLLUB WLAN\n1. Start\n2. Accounts\n3. Config\n4. Stop\n5. Spoof random\n6. Spoof reset\n0. Exit");
        let status = session::status(store);
        if !status.is_empty() {
            println!("Last login status: {status}");
        }
        if let Some(seconds) = session::auto_spoof_seconds(store) {
            println!("Next MAC change in {seconds} seconds");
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
    let settings = store.load()?;
    let Some(network) = choose_connected_adapter(settings.spoof_adapter.as_ref())? else {
        return Ok(());
    };
    if prompt(&format!("Change the MAC address on {}? This will briefly disconnect it. [y/N] ", network.label()))?.as_deref() == Some("y") {
        mac_permissions::mac_action(store, MacAction::Random(network))?;
        println!("Random MAC address applied.");
    }
    Ok(())
}

fn spoof_reset(store: &Store) -> Result<()> {
    let backups = spoof::saved_networks(store)?;
    if backups.is_empty() {
        if prompt("There are no saved addresses. Turn off auto-spoof? [y/N] ")?.as_deref() == Some("y") {
            spoof::set_auto(store, None)?;
            println!("Auto-spoof is off.");
        }
        return Ok(());
    }
    let settings = store.load()?;
    let preferred = backups.iter().find(|saved| {
        settings.spoof_adapter.as_ref().is_some_and(|adapter| saved.same_setting(adapter))
    });
    let network = choose_adapter(&backups, preferred)?;
    if let Some(network) = network {
        if prompt(&format!("Restore the MAC setting on {} and turn off auto-spoof? [y/N] ", network.label()))?.as_deref() == Some("y") {
            mac_permissions::mac_action(store, MacAction::Reset(network.clone()))?;
            println!("Previous MAC setting restored. Auto-spoof is off.");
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
    let adapter = settings.spoof_adapter.as_ref().map_or_else(|| "choose".to_owned(), spoof::Network::label);
    println!("1. Tray [{}]\n2. Autostart [{}]\n3. Save accounts [{}]\n4. Auto-spoof [{}]\n5. Delay [{} seconds]\n6. Spoof adapter [{}]\n0. Back",
        on_off(settings.tray), autostart_label, on_off(settings.remember_accounts),
        on_off(settings.auto_spoof), settings.spoof_delay_seconds(), adapter);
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
            if settings.auto_spoof {
                spoof::set_auto(store, None)?;
                println!("Auto-spoof is off.");
            } else {
                let Some(network) = choose_connected_adapter(settings.spoof_adapter.as_ref())? else {
                    return Ok(());
                };
                if prompt(&format!("Enable auto-spoof for {}? [y/N] ", network.label()))?.as_deref() == Some("y") {
                    mac_permissions::mac_action(store, MacAction::EnableAuto(network))?;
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
        Some("6") => {
            if let Some(network) = choose_connected_adapter(settings.spoof_adapter.as_ref())? {
                let label = network.label();
                spoof::select(store, network)?;
                println!("Selected {label}.");
            }
        }
        _ => (),
    }
    Ok(())
}

fn choose_connected_adapter(preferred: Option<&spoof::Network>) -> Result<Option<spoof::Network>> {
    let adapters = spoof::connected_networks()?;
    if adapters.is_empty() {
        bail!("Connect an Ethernet or Wi-Fi adapter first");
    }
    Ok(choose_adapter(&adapters, preferred)?.cloned())
}

fn choose_adapter<'a>(
    adapters: &'a [spoof::Network],
    preferred: Option<&spoof::Network>,
) -> Result<Option<&'a spoof::Network>> {
    choose_adapter_with_prompt(adapters, preferred, prompt)
}

fn choose_adapter_with_prompt<'a>(
    adapters: &'a [spoof::Network],
    preferred: Option<&spoof::Network>,
    mut read_choice: impl FnMut(&str) -> io::Result<Option<String>>,
) -> Result<Option<&'a spoof::Network>> {
    for (index, adapter) in adapters.iter().enumerate() {
        let marker = if preferred.is_some_and(|selected| adapter.same_connection(selected)) {
            " [selected]"
        } else {
            ""
        };
        println!("{}. {}{marker}", index + 1, adapter.label());
    }
    println!("0. Back");
    let count = adapters.len();
    loop {
        let Some(choice) = read_choice("Adapter number: ")? else {
            return Ok(None);
        };
        match choice.parse::<usize>() {
            Ok(0) => return Ok(None),
            Ok(number) if number <= count => return Ok(Some(&adapters[number - 1])),
            _ => println!("Choose an adapter from 1 to {count}, or enter 0 to go back."),
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_uses_one_based_numbers_and_retries_invalid_input() -> Result<()> {
        let adapters: Vec<spoof::Network> = serde_json::from_str(r#"[
            {"interface":"eth0","profile":"wired","name":"Wired","kind":"ethernet"},
            {"interface":"wlan0","profile":"wifi","name":"Campus"}
        ]"#)?;
        let chosen = |answers: &[&str]| {
            let mut answers = answers.iter();
            choose_adapter_with_prompt(&adapters, Some(&adapters[1]), |_| {
                Ok(answers.next().map(|value| (*value).to_owned()))
            })
        };

        assert!(chosen(&["9", "", "1"])?.unwrap().same_connection(&adapters[0]));
        assert!(chosen(&["2"])?.unwrap().same_connection(&adapters[1]));
        assert!(chosen(&["0"])?.is_none());
        assert!(chosen(&[])?.is_none());
        Ok(())
    }
}
