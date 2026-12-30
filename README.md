# POLLUB WLAN Autoconnect

Sign in to the POLLUB PacketFence portal from your terminal or run the login session in the system tray.

## Install

Build with stable Rust using `cargo install --path .`. Keep the installed executable at a stable path when using autostart. Run `pollub-wlan-autoconnect` in a terminal to open the Ratatui interface. Use **Tab** or **1–4** to switch pages, **↑/↓** to move, **Enter** to act, **Esc** to close a dialog, and **q** to quit. The text menu is also available when stdin or stdout is redirected.

| Menu | Use |
| --- | --- |
| **Start** | Sign in with the selected account or enter one-time credentials. |
| **Accounts** | Add or update an account, select the account for future sessions, or remove an account. |
| **Config** | Manage the tray, autostart, account storage, and MAC rotation preferences. |
| **Stop** | Stop the active login session. |
| **Spoof random** | Choose a connected Ethernet or Wi-Fi adapter and apply a new private MAC address. |
| **Spoof reset** | Choose a previously changed adapter or profile, restore its saved MAC setting, and disable auto-spoof. |

With **Tray** on, Start opens a background session. Close the terminal and choose **Open POLLUB WLAN** from the tray to return to the interface. One interface and one login session can run at a time. Use **Quit POLLUB WLAN** from the tray, **Stop** from the terminal menu, or `pollub-wlan-autoconnect --stop` to end the session. Use `--status` to see the last login result, including errors from autostart. A tray setting change takes effect the next time a session starts.

**Autostart** registers the app for your next desktop login using the Windows Run registry key, a macOS LaunchAgent, or an XDG autostart entry on Linux. It uses the account selected in **Accounts** and requires its password to be accessible to your desktop session. If the account is removed or storage is disabled, autostart can resume after you save and select an account again. The tray and autostart are both off by default.

## Credentials

**Save accounts** is on by default. Usernames and preferences live in your user configuration directory. Passwords are protected by the system credential store (Windows Credential Manager, macOS Keychain, or Secret Service on Linux). The app retrieves the original password to submit the login form. Turning storage off removes every saved username and its password. One-time credentials are never saved.

On Linux, account storage requires a running Secret Service provider, such as GNOME Keyring or KWallet with its Secret Service interface enabled. The tray requires a desktop that supports StatusNotifierItem, possibly through a shell extension.

The existing POLLUB portal URL uses HTTP. Credential storage protects saved passwords on disk. The portal request still travels over HTTP.

The original `pollub-wlan-autoconnect USERNAME PASSWORD` invocation still works in the foreground. Use the menu for hidden password entry.

## Network adapter address rotation

Connect to the campus network first. Choose a connected Ethernet or Wi-Fi device under **Config → Spoof adapter** or from **Spoof random**. The app shows the adapter and its connected network so you can distinguish interfaces such as `eth0` and `wlan0`. It saves each original setting locally so **Spoof reset** can restore it after a restart. Changing the address briefly interrupts the selected connection.

**Config → Auto-spoof** is off by default. A successful portal login starts the delay only when the app can verify that the login used the selected adapter. At the end of the delay, the app checks the route and selected network again, applies a new private MAC address, and signs in after the adapter reconnects. Turning Auto-spoof off or selecting a different adapter cancels the pending timer. **Config → Delay** accepts whole seconds and defaults to 10,800 (three hours). Enter **0** to restore the default. Delay changes apply when the next timer starts.

| Platform | Requirements |
| --- | --- |
| Windows | Use a driver that exposes a Network Address setting. The app requests administrator access at interactive startup and asks again for MAC actions if it is still running without it. Autostart requests access if Auto-spoof is enabled. The override applies at adapter level until reset. |
| Linux | NetworkManager, `nmcli`, and permission to edit and reactivate the selected Ethernet or Wi-Fi profile. Auto-spoof also needs `ip` from iproute2 to verify the route. |
| macOS | Use **Private Wi-Fi Address** in Wi-Fi settings. macOS manages its own rotation schedule. |

During the Auto-spoof delay, the interface and `--status` show the seconds remaining until the next MAC change.
