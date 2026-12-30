use std::{
    env,
    fs::{self, File, TryLockError},
    io::{self, BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{bail, Context, Result};

use crate::{
    portal,
    settings::{remove_if_exists, Credentials, Store},
    tray,
};

pub struct Session<'a> {
    store: &'a Store,
    _lease: File,
}

const AUTO_SPOOF_DEADLINE: &str = "auto-spoof-deadline";

pub struct AutoSpoofCountdown<'a>(&'a Store);

impl<'a> AutoSpoofCountdown<'a> {
    pub fn start(store: &'a Store, duration: Duration) -> Result<Self> {
        let deadline = (SystemTime::now() + duration).duration_since(UNIX_EPOCH)?;
        store.write(AUTO_SPOOF_DEADLINE, deadline.as_millis().to_string().as_bytes())?;
        Ok(Self(store))
    }
}

impl Drop for AutoSpoofCountdown<'_> {
    fn drop(&mut self) {
        let _ = remove_if_exists(&self.0.dir.join(AUTO_SPOOF_DEADLINE));
    }
}

pub fn auto_spoof_seconds(store: &Store) -> Option<u64> {
    if !is_running(store).ok()? {
        return None;
    }
    let deadline: u128 = fs::read_to_string(store.dir.join(AUTO_SPOOF_DEADLINE)).ok()?.parse().ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis();
    u64::try_from(deadline.saturating_sub(now).div_ceil(1000)).ok()
}

impl<'a> Session<'a> {
    pub fn begin(store: &'a Store) -> Result<Self> {
        let _lock = store.lock()?;
        let lease = store.lock_file("session.lock")?;
        match lease.try_lock() {
            Ok(()) => (),
            Err(TryLockError::WouldBlock) => bail!("A login session is already running"),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        remove_if_exists(&store.dir.join("stop"))?;
        remove_if_exists(&store.dir.join(AUTO_SPOOF_DEADLINE))?;
        Ok(Self { store, _lease: lease })
    }

    pub fn status(&self, message: &str) {
        if let Err(error) = self.store.write("status.txt", message.as_bytes()) {
            eprintln!("Could not record login status: {error}");
        }
    }

    pub fn run(
        &self,
        credentials: Credentials,
        use_tray: bool,
        foreground: bool,
        ready: impl FnOnce(),
    ) -> Result<()> {
        self.run_until(credentials, use_tray, foreground, ready, &AtomicBool::new(false))
    }

    pub fn run_until(
        &self,
        credentials: Credentials,
        use_tray: bool,
        foreground: bool,
        ready: impl FnOnce(),
        quit: &AtomicBool,
    ) -> Result<()> {
        let poll_stop = async {
            while !quit.load(Ordering::Relaxed) && !self.store.dir.join("stop").exists() {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        };
        let mut previous = String::new();
        let connect = || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            runtime.block_on(portal::connect(self.store, credentials, |message| {
                if previous != message {
                    previous.clear();
                    previous.push_str(message);
                    self.status(message);
                    if foreground {
                        println!("{message}");
                    }
                }
            }, poll_stop))
        };

        let result = if use_tray {
            thread::scope(|scope| {
                let worker = scope.spawn(connect);
                let mut window = None;
                let tray_result = tray::run(ready, || worker.is_finished(), || {
                    if let Err(error) = open_interface(self.store, &mut window) {
                        self.status(&format!("Could not open the interface: {error:#}"));
                    }
                }).context("Could not run the system tray");
                quit.store(true, Ordering::Relaxed);
                let login_result = worker.join().map_err(|_| anyhow::anyhow!("The login worker stopped unexpectedly"))?;
                tray_result.and(login_result)
            })
        } else {
            ready();
            connect()
        };
        match &result {
            Ok(()) => self.status("Login session stopped"),
            Err(error) => self.status(&format!("{error:#}")),
        }
        result
    }
}

pub fn stop(store: &Store) -> Result<bool> {
    let _lock = store.lock()?;
    match store.lock_file("session.lock")?.try_lock() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => {
            File::create(store.dir.join("stop"))?;
            Ok(true)
        }
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

pub fn is_running(store: &Store) -> io::Result<bool> {
    match store.lock_file("session.lock")?.try_lock() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

pub fn lock_interface(store: &Store) -> Result<File> {
    let lock = store.lock_file("interface.lock")?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => bail!("POLLUB WLAN is already open"),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

fn open_interface(store: &Store, window: &mut Option<Child>) -> Result<()> {
    if let Some(child) = window {
        if child.try_wait()?.is_none() {
            return Ok(());
        }
    }
    let lock = store.lock_file("interface.lock")?;
    match lock.try_lock() {
        Ok(()) => (),
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(error)) => return Err(error.into()),
    }
    drop(lock);
    *window = Some(launch_interface()?);
    Ok(())
}

#[cfg(windows)]
fn launch_interface() -> Result<Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    Ok(Command::new(env::current_exe()?)
        .arg("--tray-open")
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()?)
}

#[cfg(windows)]
pub fn run_console_interface(store: &Store) -> Result<()> {
    let _console = bind_current_console()?;
    crate::mac_permissions::run_interface(store)
}

#[cfg(windows)]
pub fn bind_current_console() -> Result<(File, File)> {
    use std::{fs::OpenOptions, os::windows::io::AsRawHandle};
    use windows_sys::Win32::System::Console::{
        SetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    // The tray process may have pipes or NUL as stdio. Bind the new console's devices.
    let input = OpenOptions::new().read(true).write(true).open("CONIN$")?;
    let output = OpenOptions::new().read(true).write(true).open("CONOUT$")?;
    for (stream, device) in [
        (STD_INPUT_HANDLE, &input),
        (STD_OUTPUT_HANDLE, &output),
        (STD_ERROR_HANDLE, &output),
    ] {
        // Both handles remain open until the interface returns.
        if unsafe { SetStdHandle(stream, device.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok((input, output))
}

#[cfg(target_os = "linux")]
fn launch_interface() -> Result<Child> {
    let executable = env::current_exe()?;
    for (terminal, flag) in [
        ("x-terminal-emulator", "-e"),
        ("gnome-terminal", "--"),
        ("konsole", "-e"),
        ("xfce4-terminal", "-x"),
        ("xterm", "-e"),
    ] {
        match Command::new(terminal).arg(flag).arg(&executable).spawn() {
            Ok(child) => return Ok(child),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
    }
    bail!("No supported terminal emulator is installed")
}

#[cfg(target_os = "macos")]
fn launch_interface() -> Result<Child> {
    let script = "on run argv\n tell application \"Terminal\"\n do script (quoted form of item 1 of argv)\n activate\n end tell\n end run";
    Ok(Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg(env::current_exe()?)
        .spawn()?)
}

pub fn status(store: &Store) -> String {
    fs::read_to_string(store.dir.join("status.txt")).unwrap_or_default()
}

pub fn start_in_tray(credentials: Credentials) -> Result<()> {
    let mut command = Command::new(env::current_exe()?);
    command.arg("--tray-session")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    hide_console(&mut command);
    let mut child = command.spawn().context("Could not start the tray process")?;
    let input = child.stdin.take().context("Missing login input pipe")?;
    // Pass the password through an anonymous pipe, without saving it or adding it to argv.
    serde_json::to_writer(input, &credentials)?;
    let mut response = String::new();
    BufReader::new(child.stdout.take().context("Missing tray status pipe")?).read_line(&mut response)?;
    match response.trim_end() {
        "ready" => Ok(()),
        "" => bail!("The tray process exited before starting"),
        error => bail!("{error}"),
    }
}

pub fn tray_session(store: &Store) -> Result<()> {
    let mut started = false;
    let result = (|| {
        let credentials: Credentials = serde_json::from_reader(io::stdin().lock())
            .map_err(|_| anyhow::anyhow!("Could not read the tray session credentials"))?;
        Session::begin(store)?.run(credentials, true, false, || {
            let mut output = io::stdout().lock();
            let _ = writeln!(output, "ready").and_then(|_| output.flush());
            started = true;
        })
    })();
    if !started {
        if let Err(error) = &result {
            println!("{error:#}");
        }
    }
    result
}

#[cfg(windows)]
pub fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_is_visible_only_during_a_live_session_and_is_cleared_on_drop() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store { dir: directory.path().into() };
        store.write(AUTO_SPOOF_DEADLINE, b"9999999999999")?;
        assert_eq!(auto_spoof_seconds(&store), None);

        let _session = Session::begin(&store)?;
        assert!(!store.dir.join(AUTO_SPOOF_DEADLINE).exists());
        let countdown = AutoSpoofCountdown::start(&store, Duration::from_secs(30))?;
        assert!(auto_spoof_seconds(&store).is_some_and(|seconds| seconds > 0 && seconds <= 30));
        drop(countdown);
        assert_eq!(auto_spoof_seconds(&store), None);
        Ok(())
    }

    #[test]
    fn interface_lock_releases_when_window_closes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store { dir: directory.path().into() };
        let window = lock_interface(&store)?;
        assert!(lock_interface(&store).is_err());
        drop(window);
        assert!(lock_interface(&store).is_ok());
        Ok(())
    }

    #[test]
    fn session_is_exclusive_and_clears_previous_stop_request() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store { dir: directory.path().into() };
        assert!(!stop(&store)?);

        let first = Session::begin(&store)?;
        assert!(Session::begin(&store).is_err());
        assert!(stop(&store)?);
        assert!(store.dir.join("stop").exists());
        drop(first);

        let _next = Session::begin(&store)?;
        assert!(!store.dir.join("stop").exists());
        Ok(())
    }
}
