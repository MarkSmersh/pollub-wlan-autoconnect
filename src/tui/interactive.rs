use std::{
    io::stdout,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use crossterm::{
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
};

use crate::{
    mac_permissions::{self, MacAction},
    session::{self, Session},
    settings::{self, Credentials, Settings, Store},
    spoof::{self, Network},
};

mod view;

const SESSION_REFRESH: Duration = Duration::from_millis(500);
const HOME_ACTIONS: [&str; 3] = [
    "Start sign-in",
    "One-time sign-in",
    "Stop sign-in",
];
const SPOOF_ACTIONS: [&str; 2] = ["Spoof random", "Spoof reset"];
const CONFIG_FIELDS: [&str; 6] = [
    "System tray",
    "Autostart",
    "Save accounts",
    "Auto-spoof",
    "Delay",
    "Spoof adapter",
];

pub(super) fn run(store: &Store, startup_notice: Option<String>) -> Result<()> {
    let mut app = App::new(store)?;
    if let Some(message) = startup_notice {
        app.notify(message, true);
    }
    let mut terminal = ratatui::try_init()?;
    let result: Result<()> = (|| {
        execute!(stdout(), EnableBracketedPaste)?;
        let mut next_refresh = Instant::now();
        loop {
            app.finish_tasks();
            if Instant::now() >= next_refresh {
                app.refresh_session();
                next_refresh = Instant::now() + SESSION_REFRESH;
            }
            terminal.draw(|frame| view::draw(frame, &app))?;
            if !event::poll(Duration::from_millis(150))? {
                continue;
            }
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    match app.key(key) {
                        Ok(true) => return Ok(()),
                        Ok(false) => (),
                        Err(error) => app.notify(format!("{error:#}"), true),
                    }
                }
                Event::Paste(value) => app.paste(&value),
                _ => (),
            }
        }
    })();
    let paste_result = execute!(stdout(), DisableBracketedPaste);
    let restore_result = ratatui::try_restore();
    result
        .and(paste_result.map_err(Into::into))
        .and(restore_result.map_err(Into::into))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Start,
    Accounts,
    Config,
    Spoof,
}

impl Page {
    const ALL: [Self; 4] = [Self::Start, Self::Accounts, Self::Config, Self::Spoof];

    fn index(self) -> usize {
        match self {
            Self::Start => 0,
            Self::Accounts => 1,
            Self::Config => 2,
            Self::Spoof => 3,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Start => "Start",
            Self::Accounts => "Accounts",
            Self::Config => "Config",
            Self::Spoof => "Spoof",
        }
    }
}

#[derive(Clone, Copy)]
enum PickerAction {
    Select,
    EnableAuto,
    Rotate,
    Restore,
}

enum ConfirmAction {
    DisableStorage(Settings),
    RemoveAccount(String),
    SetAuto(Option<Network>),
    Rotate(Network),
    Restore(Network),
}

enum Dialog {
    Credentials {
        save: bool,
        username: String,
        password: String,
        password_focused: bool,
    },
    Delay(String),
    Picker {
        purpose: PickerAction,
        adapters: Vec<Network>,
        row: usize,
        number: String,
    },
    Confirm {
        title: &'static str,
        message: String,
        action: ConfirmAction,
    },
}

enum TaskResult {
    Notice(String),
    Picker(PickerAction, Vec<Network>),
}

struct Task {
    label: &'static str,
    worker: JoinHandle<Result<TaskResult>>,
}

struct Notice {
    message: String,
    error: bool,
}

struct Login {
    stop: Arc<AtomicBool>,
    worker: JoinHandle<Result<()>>,
}

struct App<'a> {
    store: &'a Store,
    settings: Settings,
    autostart: Option<bool>,
    page: Page,
    rows: [usize; Page::ALL.len()],
    running: bool,
    status: String,
    auto_spoof_seconds: Option<u64>,
    dialog: Option<Dialog>,
    notice: Option<Notice>,
    task: Option<Task>,
    login: Option<Login>,
}

impl Drop for App<'_> {
    fn drop(&mut self) {
        if let Some(login) = self.login.take() {
            login.stop.store(true, Ordering::Relaxed);
            let _ = login.worker.join();
        }
    }
}

impl<'a> App<'a> {
    fn new(store: &'a Store) -> Result<Self> {
        let mut app = Self {
            store,
            settings: store.load()?,
            autostart: autostart_enabled(),
            page: Page::Start,
            rows: [0; Page::ALL.len()],
            running: false,
            status: String::new(),
            auto_spoof_seconds: None,
            dialog: None,
            notice: None,
            task: None,
            login: None,
        };
        app.refresh_session();
        Ok(app)
    }

    fn row(&self) -> usize {
        self.rows[self.page.index()]
    }

    fn row_count(&self) -> usize {
        match self.page {
            Page::Start => HOME_ACTIONS.len(),
            Page::Accounts if self.settings.remember_accounts => self.settings.accounts.len(),
            Page::Accounts => 0,
            Page::Config => CONFIG_FIELDS.len(),
            Page::Spoof => SPOOF_ACTIONS.len(),
        }
    }

    fn refresh_session(&mut self) {
        self.status = session::status(self.store);
        self.running = self.login.is_some() || session::is_running(self.store).unwrap_or(false);
        self.auto_spoof_seconds = session::auto_spoof_seconds(self.store);
    }

    fn refresh_settings(&mut self) -> Result<()> {
        self.settings = self.store.load()?;
        self.autostart = autostart_enabled();
        self.rows[Page::Accounts.index()] = self.rows[Page::Accounts.index()]
            .min(self.settings.accounts.len().saturating_sub(1));
        Ok(())
    }

    fn notify(&mut self, message: impl Into<String>, error: bool) {
        self.notice = Some(Notice { message: message.into(), error });
    }

    fn task(
        &mut self,
        label: &'static str,
        operation: impl FnOnce(&Store) -> Result<TaskResult> + Send + 'static,
    ) {
        self.notice = None;
        let store = Store { dir: self.store.dir.clone() };
        self.task = Some(Task { label, worker: thread::spawn(move || operation(&store)) });
    }

    fn finish_tasks(&mut self) {
        if self.task.as_ref().is_some_and(|task| task.worker.is_finished()) {
            let task = self.task.take().expect("finished task exists");
            let result = task.worker.join()
                .map_err(|_| anyhow::anyhow!("The operation stopped unexpectedly"))
                .and_then(|result| result);
            match result {
                Ok(TaskResult::Notice(message)) => self.notify(message, false),
                Ok(TaskResult::Picker(purpose, adapters)) => self.show_picker(purpose, adapters),
                Err(error) => self.notify(format!("{error:#}"), true),
            }
            if let Err(error) = self.refresh_settings() {
                self.notify(format!("{error:#}"), true);
            }
            self.refresh_session();
        }
        if self.login.as_ref().is_some_and(|task| task.worker.is_finished()) {
            let login = self.login.take().expect("finished login exists");
            match login.worker.join() {
                Ok(Ok(())) => (),
                Ok(Err(error)) => self.notify(format!("{error:#}"), true),
                Err(_) => self.notify("The login session stopped unexpectedly", true),
            }
            self.refresh_session();
        }
    }

    fn key(&mut self, key: KeyEvent) -> Result<bool> {
        let quit = key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
        if self.task.is_some() {
            return Ok(false);
        }
        if quit {
            return Ok(true);
        }
        if self.dialog.is_some() {
            self.dialog_key(key)?;
            return Ok(false);
        }

        let repeat = key.kind == KeyEventKind::Repeat;
        match key.code {
            KeyCode::Char('q') => return Ok(true),
            KeyCode::Tab | KeyCode::Right => {
                self.page = Page::ALL[(self.page.index() + 1) % Page::ALL.len()];
            }
            KeyCode::BackTab | KeyCode::Left => {
                self.page = Page::ALL[(self.page.index() + Page::ALL.len() - 1) % Page::ALL.len()];
            }
            KeyCode::Char('1') => self.page = Page::Start,
            KeyCode::Char('2') => self.page = Page::Accounts,
            KeyCode::Char('3') => self.page = Page::Config,
            KeyCode::Char('4') => self.page = Page::Spoof,
            KeyCode::Up | KeyCode::Down => {
                let row = self.row();
                self.rows[self.page.index()] = move_row(row, self.row_count(), key.code);
            }
            KeyCode::Enter if !repeat => self.activate()?,
            KeyCode::Char('a') if self.page == Page::Accounts && self.settings.remember_accounts => {
                self.credentials_dialog(true, String::new());
            }
            KeyCode::Char('e') if self.page == Page::Accounts && self.settings.remember_accounts => {
                if let Some(name) = self.settings.accounts.get(self.row()).cloned() {
                    self.credentials_dialog(true, name);
                }
            }
            KeyCode::Delete if self.page == Page::Accounts && self.settings.remember_accounts => {
                if let Some(name) = self.settings.accounts.get(self.row()).cloned() {
                    self.confirm("Remove account", format!("Remove {} and its saved password?", safe_text(&name)),
                        ConfirmAction::RemoveAccount(name));
                }
            }
            _ => (),
        }
        Ok(false)
    }

    fn activate(&mut self) -> Result<()> {
        match self.page {
            Page::Start => match self.row() {
                0 if self.running => self.notify("A sign-in session is already running", true),
                0 if self.settings.accounts.is_empty() => self.credentials_dialog(false, String::new()),
                0 => {
                    let _lock = self.store.lock()?;
                    let credentials = self.store.load()?.saved_credentials()?;
                    self.start_login(credentials)?;
                }
                1 if self.running => self.notify("Stop the current session first", true),
                1 => self.credentials_dialog(false, String::new()),
                2 => {
                    if session::stop(self.store)? {
                        self.notify("Stop requested", false);
                    } else {
                        self.notify("No sign-in session is running", false);
                    }
                }
                _ => (),
            },
            Page::Accounts => {
                if let Some(name) = self.settings.accounts.get(self.row()).cloned() {
                    self.task("Selecting account", move |store| {
                        store.select_account(&name)?;
                        notice("Account selected")
                    });
                }
            }
            Page::Config => self.activate_config()?,
            Page::Spoof => match self.row() {
                0 => self.pick(PickerAction::Rotate),
                1 => self.pick(PickerAction::Restore),
                _ => (),
            },
        }
        Ok(())
    }

    fn activate_config(&mut self) -> Result<()> {
        match self.row() {
            0 => self.task("Updating tray preference", |store| {
                let _lock = store.lock()?;
                let mut settings = store.load()?;
                settings.tray = !settings.tray;
                store.save(&settings)?;
                notice("Tray preference saved for the next sign-in")
            }),
            1 => self.task("Updating autostart", |store| {
                let _lock = store.lock()?;
                let entry = settings::autostart()?;
                if entry.is_enabled()? {
                    entry.disable()?;
                    notice("Autostart disabled")
                } else {
                    store.load()?.saved_credentials()?;
                    entry.enable()?;
                    notice("Autostart enabled for the next desktop login")
                }
            }),
            2 => {
                let settings = self.store.load()?;
                if settings.remember_accounts && !settings.accounts.is_empty() {
                    self.confirm("Turn off account storage", "Remove all saved accounts and passwords?".into(),
                        ConfirmAction::DisableStorage(settings));
                } else {
                    self.task("Updating account storage", move |store| {
                        store.set_remember_accounts(!settings.remember_accounts, &settings)?;
                        notice("Account storage preference saved")
                    });
                }
            }
            3 if self.settings.auto_spoof => self.run_confirmed(ConfirmAction::SetAuto(None)),
            3 => self.pick(PickerAction::EnableAuto),
            4 => self.dialog = Some(Dialog::Delay(String::new())),
            5 => self.pick(PickerAction::Select),
            _ => (),
        }
        Ok(())
    }

    fn start_login(&mut self, credentials: Credentials) -> Result<()> {
        if self.login.is_some() || session::is_running(self.store)? {
            bail!("A sign-in session is already running");
        }
        if self.store.load()?.tray {
            self.task("Starting tray sign-in", move |_| {
                session::start_in_tray(credentials)?;
                notice("Sign-in started in the system tray")
            });
        } else {
            let stop = Arc::new(AtomicBool::new(false));
            let worker_stop = Arc::clone(&stop);
            let store = Store { dir: self.store.dir.clone() };
            let worker = thread::spawn(move || {
                Session::begin(&store)?.run_until(credentials, false, false, || {}, &worker_stop)
            });
            self.login = Some(Login { stop, worker });
            self.running = true;
            self.notify("Sign-in started", false);
        }
        Ok(())
    }

    fn credentials_dialog(&mut self, save: bool, username: String) {
        self.dialog = Some(Dialog::Credentials {
            password_focused: !username.is_empty(),
            username,
            password: String::new(),
            save,
        });
    }

    fn pick(&mut self, purpose: PickerAction) {
        self.task("Reading adapters", move |store| {
            let adapters = match purpose {
                PickerAction::Restore => spoof::saved_networks(store)?,
                _ => spoof::connected_networks()?,
            };
            Ok(TaskResult::Picker(purpose, adapters))
        });
    }

    fn show_picker(&mut self, purpose: PickerAction, adapters: Vec<Network>) {
        if adapters.is_empty() {
            if matches!(purpose, PickerAction::Restore) && self.settings.auto_spoof {
                self.confirm(
                    "Turn off Auto-spoof",
                    "There are no saved MAC settings to restore.".into(),
                    ConfirmAction::SetAuto(None),
                );
            } else if matches!(purpose, PickerAction::Restore) {
                self.notify("There are no saved MAC settings to restore", false);
            } else {
                self.notify("Connect a Wi-Fi or Ethernet adapter first", true);
            }
            return;
        }

        let row = self.settings.spoof_adapter.as_ref().and_then(|target| {
            adapters.iter().position(|network| {
                if matches!(purpose, PickerAction::Restore) {
                    network.same_setting(target)
                } else {
                    network.same_connection(target)
                }
            })
        }).unwrap_or(0);
        self.dialog = Some(Dialog::Picker { purpose, adapters, row, number: String::new() });
    }

    fn apply_picker(&mut self, purpose: PickerAction, network: Network) {
        match purpose {
            PickerAction::Select => self.task("Saving adapter selection", move |store| {
                let label = network.label();
                spoof::select(store, network)?;
                notice(format!("Selected {label}"))
            }),
            PickerAction::EnableAuto => self.confirm(
                "Enable Auto-spoof",
                format!("Use {} for automatic MAC changes?", network.label()),
                ConfirmAction::SetAuto(Some(network)),
            ),
            PickerAction::Rotate => self.confirm(
                "Apply a random MAC address",
                format!("Changing {} will briefly disconnect it.", network.label()),
                ConfirmAction::Rotate(network),
            ),
            PickerAction::Restore => self.confirm(
                "Restore MAC address",
                format!("Restore the saved MAC setting for {} and turn off Auto-spoof?", network.label()),
                ConfirmAction::Restore(network),
            ),
        }
    }

    fn confirm(&mut self, title: &'static str, message: String, action: ConfirmAction) {
        self.dialog = Some(Dialog::Confirm { title, message, action });
    }

    fn run_confirmed(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::DisableStorage(settings) => self.task("Removing saved accounts", move |store| {
                store.set_remember_accounts(false, &settings)?;
                notice("Account storage disabled")
            }),
            ConfirmAction::RemoveAccount(name) => self.task("Removing account", move |store| {
                store.remove_account(&name)?;
                notice("Account removed")
            }),
            ConfirmAction::SetAuto(network) => self.task("Updating Auto-spoof", move |store| {
                if let Some(network) = network {
                    mac_permissions::mac_action(store, MacAction::EnableAuto(network))?;
                    notice("Auto-spoof enabled")
                } else {
                    spoof::set_auto(store, None)?;
                    notice("Auto-spoof disabled")
                }
            }),
            ConfirmAction::Rotate(network) => self.task("Changing the MAC address", move |store| {
                mac_permissions::mac_action(store, MacAction::Random(network))?;
                notice("Random MAC address applied")
            }),
            ConfirmAction::Restore(network) => self.task("Restoring the MAC address", move |store| {
                mac_permissions::mac_action(store, MacAction::Reset(network))?;
                notice("Saved MAC setting restored and Auto-spoof disabled")
            }),
        }
    }

    fn dialog_key(&mut self, key: KeyEvent) -> Result<()> {
        let Some(mut dialog) = self.dialog.take() else { return Ok(()) };
        if key.code == KeyCode::Esc {
            return Ok(());
        }
        if key.kind == KeyEventKind::Repeat && key.code == KeyCode::Enter {
            self.dialog = Some(dialog);
            return Ok(());
        }
        match &mut dialog {
            Dialog::Credentials { save, username, password, password_focused } => {
                match key.code {
                    KeyCode::Tab | KeyCode::BackTab => *password_focused = !*password_focused,
                    KeyCode::Enter if !*password_focused => *password_focused = true,
                    KeyCode::Enter if username.trim().is_empty() || password.is_empty() => {
                        self.notify("Enter both a username and a password", true);
                    }
                    KeyCode::Enter => {
                        let credentials = Credentials {
                            username: username.trim().to_owned(),
                            password: std::mem::take(password),
                        };
                        if *save {
                            self.task("Saving account", move |store| {
                                store.save_account(credentials)?;
                                notice("Account saved")
                            });
                        } else {
                            self.start_login(credentials)?;
                        }
                        return Ok(());
                    }
                    _ => edit_text(if *password_focused { password } else { username }, key),
                }
            }
            Dialog::Delay(value) if key.code == KeyCode::Enter => {
                if let Ok(seconds) = value.parse::<u32>() {
                    self.task("Saving the delay", move |store| {
                        let _lock = store.lock()?;
                        let mut settings = store.load()?;
                        settings.spoof_delay_seconds = seconds;
                        store.save(&settings)?;
                        notice(format!("Auto-spoof delay is {} seconds", settings.spoof_delay_seconds()))
                    });
                    return Ok(());
                }
                self.notify("Enter a whole number of seconds or 0 for the default", true);
            }
            Dialog::Delay(value) => {
                if key.code == KeyCode::Backspace
                    || matches!(key.code, KeyCode::Char(ch) if ch.is_ascii_digit())
                {
                    edit_text(value, key);
                }
            }
            Dialog::Picker { purpose, adapters, row, number } => match key.code {
                KeyCode::Enter => {
                    let selected = if number.is_empty() {
                        Some(*row)
                    } else {
                        number.parse::<usize>().ok().and_then(|n| n.checked_sub(1))
                    };
                    if let Some(network) = selected.and_then(|index| adapters.get(index)).cloned() {
                        self.apply_picker(*purpose, network);
                        return Ok(());
                    }
                    self.notify(format!("Choose an adapter from 1 to {}", adapters.len()), true);
                    number.clear();
                }
                KeyCode::Up | KeyCode::Down => {
                    number.clear();
                    *row = move_row(*row, adapters.len(), key.code);
                }
                KeyCode::Backspace => {
                    number.pop();
                    if let Some(index) = adapter_index(number, adapters.len()) {
                        *row = index;
                    }
                }
                KeyCode::Char('0') if number.is_empty() => return Ok(()),
                KeyCode::Char(ch) if ch.is_ascii_digit() && number.len() < 10 => {
                    number.push(ch);
                    if let Some(index) = adapter_index(number, adapters.len()) {
                        *row = index;
                    }
                }
                _ => (),
            },
            Dialog::Confirm { .. } if key.code == KeyCode::Enter || key.code == KeyCode::Char('y') => {
                if let Dialog::Confirm { action, .. } = dialog {
                    self.run_confirmed(action);
                }
                return Ok(());
            }
            Dialog::Confirm { .. } if key.code == KeyCode::Char('n') => return Ok(()),
            Dialog::Confirm { .. } => (),
        }
        self.dialog = Some(dialog);
        Ok(())
    }

    fn paste(&mut self, value: &str) {
        let Some(dialog) = &mut self.dialog else { return };
        match dialog {
            Dialog::Credentials { username, password, password_focused, .. } => {
                let field = if *password_focused { password } else { username };
                field.extend(value.chars().filter(|ch| !ch.is_control()));
            }
            Dialog::Delay(field) => field.extend(value.chars().filter(char::is_ascii_digit)),
            _ => (),
        }
    }
}

fn edit_text(value: &mut String, key: KeyEvent) {
    match key.code {
        KeyCode::Backspace => { value.pop(); }
        KeyCode::Char(ch) if !ch.is_control()
            && (!key.modifiers.contains(KeyModifiers::CONTROL)
                || key.modifiers.contains(KeyModifiers::ALT)) =>
        {
            value.push(ch);
        }
        _ => (),
    }
}

fn move_row(row: usize, count: usize, key: KeyCode) -> usize {
    if count == 0 {
        return 0;
    }
    if key == KeyCode::Up {
        (row + count - 1) % count
    } else {
        (row + 1) % count
    }
}

fn adapter_index(number: &str, count: usize) -> Option<usize> {
    number.parse::<usize>().ok()?.checked_sub(1).filter(|index| *index < count)
}

fn autostart_enabled() -> Option<bool> {
    settings::autostart().ok()?.is_enabled().ok()
}

fn notice(message: impl Into<String>) -> Result<TaskResult> {
    Ok(TaskResult::Notice(message.into()))
}

fn safe_text(value: &str) -> String {
    value.chars().flat_map(char::escape_debug).collect()
}
