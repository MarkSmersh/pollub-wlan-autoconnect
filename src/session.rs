use std::{
    env,
    fs::{self, File, TryLockError},
    io::{self, BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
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
                let tray_result = tray::run(ready, || worker.is_finished()).context("Could not run the system tray");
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
