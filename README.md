# POLLUB WLAN Autoconnect

Sign in to the POLLUB PacketFence portal from your terminal or run the login session in the system tray.

## Install

Build with stable Rust using `cargo install --path .`. Keep the installed executable at a stable path when using autostart. Run `pollub-wlan-autoconnect` to open the menu.

| Menu | Use |
| --- | --- |
| **Start** | Sign in with the selected account or enter one-time credentials. |
| **Accounts** | Add or update an account, select the account for future sessions, or remove an account. |
| **Config** | Toggle the tray, autostart, and account storage. |
| **Stop** | Stop the active login session. |
| **Spoof random** | Apply a new private MAC address on the active Wi-Fi connection. |
| **Spoof reset** | Restore the saved Wi-Fi address setting and disable auto-spoof. |

With **Tray** on, Start opens a background session. Use **Quit POLLUB WLAN** from the tray, **Stop** from the terminal menu, or `pollub-wlan-autoconnect --stop` to end it. Use `--status` to see the last login result, including errors from autostart. A tray setting change takes effect the next time a session starts.

**Autostart** registers the app for your next desktop login using the Windows Run registry key, a macOS LaunchAgent, or an XDG autostart entry on Linux. It uses the account selected in **Accounts** and requires its password to be accessible to your desktop session. If the account is removed or storage is disabled, autostart can resume after you save and select an account again. The tray and autostart are both off by default.

## Credentials

**Save accounts** is on by default. Usernames and preferences live in your user configuration directory. Passwords are protected by the system credential store (Windows Credential Manager, macOS Keychain, or Secret Service on Linux). The app retrieves the original password to submit the login form. Turning storage off removes every saved username and its password. One-time credentials are never saved.

On Linux, account storage requires a running Secret Service provider, such as GNOME Keyring or KWallet with its Secret Service interface enabled. The tray requires a desktop that supports StatusNotifierItem, possibly through a shell extension.

The existing POLLUB portal URL uses HTTP. Credential storage protects saved passwords on disk. The portal request still travels over HTTP.

The original `pollub-wlan-autoconnect USERNAME PASSWORD` invocation still works in the foreground. Use the menu for hidden password entry.

## Wi-Fi address rotation

Join the campus Wi-Fi first. **Spoof random** prompts before changing the address. The app saves the original setting locally so **Spoof reset** can restore it even after a restart. Changing the address briefly interrupts Wi-Fi.

**Config → Auto-spoof** is off by default. Enabling it selects the currently connected Wi-Fi. Each successful portal login starts the delay. When the delay ends, the app verifies the selected connection is still active, applies a new private MAC address, and signs in again after Wi-Fi reconnects. **Config → Delay** accepts whole seconds and defaults to 10,800 (three hours). Enter **0** to restore the default. Delay changes apply when the next timer starts.

| Platform | Requirements |
| --- | --- |
| Windows | Run as administrator with a Wi-Fi driver that exposes a Network Address setting. The override applies at adapter level until reset. A Windows autostart session needs the same permissions to change it. |
| Linux | NetworkManager, `nmcli`, and permission to edit and reactivate the selected Wi-Fi profile. |
| macOS | Use **Private Wi-Fi Address** in Wi-Fi settings. macOS manages its own rotation schedule. |
