# Changelog

All notable changes to drawer are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## [0.4.1] - 2026-12-23

### Fixed
- **The shell pane could die** when you made the window narrower while an emoji or other wide character was on screen. The terminal inside drawer is a newer one now, and it's drawn directly.
- **Large files failed on slow connections** with "read failed: Timeout". Downloads and uploads now take the time they need, and fail only when the machine stops answering.
- **Programs that ask the terminal a question get an answer**, such as where the cursor is or what kind of terminal this is. Some shells and editors waited, or fell back to fewer features, because drawer never replied.
- **Quitting during a transfer left half of it behind.** A half-copied folder looked just like a whole one. drawer now clears it away when you quit, when you close the window, and when the connection drops.
- Cancel works right away when a connection has stalled.
- Two drawer windows can download the same file at once. Before, the second one failed and took the first one's file with it.
- Copies keep their permissions, as `scp` does: scripts stay executable, and a private file stays private.
- Machines with a `RemoteCommand` in your ssh config get their file browser, port forwards and `K`.
- `K` works on accounts whose shell is fish or csh.
- `Host web # the big one` lists one machine, not five: comments in your ssh config are read as `ssh` reads them, and editing a machine keeps them.
- `r` in the files pane reconnects when its connection was lost, and goes back to the folder you were in.

## [0.4.0] - 2026-12-19

### Added
- **Windows.** drawer runs on Windows 10 and 11, on x86_64 and ARM64, best in Windows Terminal. It uses the OpenSSH client that comes with Windows and reads `%USERPROFILE%\.ssh\config`. Install it from PowerShell:
  ```powershell
  irm https://nakulv.com/drawer/install.ps1 | iex
  ```
  Windows' OpenSSH can't share one connection between programs, so on Windows the file browser and port forwards open connections of their own. They work with an SSH key or ssh-agent; with a password alone, the shell works and the files pane says it needs a key. `K` copies a command that adds your key, to paste into the machine's shell.
- Releases now include Windows downloads (`.zip`, with checksums), and are published only once every download is attached.

## [0.3.1] - 2026-12-15

### Fixed
- **Tailscale machines turned down the right password.** When your ssh config named no account for a machine, drawer logged in as your user name on this computer, which a server rarely has. Now it asks for your user name on the machine the first time you connect, and uses it until you quit. `e` saves it to your ssh config with that user filled in.
- A login that's turned down says so, with the account it tried: "Login refused for pi." `Enter` asks for the user name again.
- The footer says "try again" after a failed connection, like the shell pane.

## [0.3.0] - 2026-12-14

### Added
- **Tailscale.** If this computer is on a tailnet, its machines are listed by themselves under your ssh config's, and the list follows along as they come and go.
  - Machines already in your ssh config aren't listed twice; they show when they're offline.
  - Offline machines and other people's are tucked away. `.` shows them, and search finds them.
  - `e` saves a Tailscale machine to your ssh config. Nothing is written until you do.
  - Set `DRAWER_NO_TAILSCALE=1` to turn it off.
- **Before you connect,** the shell pane shows where the machine is and what you can do. While connecting, it shows how long it has taken, and `Ctrl+c` gives up.
- `` Alt+` `` goes to the next machine with an open session.
- `:` in the files pane goes straight to a path.
- `t` brings back a transfer you hid. Clicking it in the footer works too.
- `y` on a machine copies its ssh command.
- `←` and `→` scroll long lines in a preview.
- Text fields have a cursor you can move, with the usual shell shortcuts. Rename starts before the file extension.
- Long lists show where you are with a mark on the pane's edge.
- The welcome tour can be clicked through.

### Fixed
- **A crash that closed every session:** pressing `a` or `e` in a 60×14 window. The form now has a compact layout for short windows.
- **Double-clicking in a scrolled list opened the wrong file,** because the list moved after the first click. Lists now move only when the selection would leave the screen.
- **Upload started in `/` instead of your home folder,** so paths typed after `~/` weren't found.
- New machines are added above a `Host *` block, not below it, where its settings would have won over the new machine's.
- Addresses, dates and other quiet text are readable in themes with a very dark bright black, such as Solarized Dark.
- Uploads in the footer show `↑`, not `↓`.
- The keys card no longer scrolls past its end.

### Changed
- Searching machines selects the best match, so `Enter` connects right away.
- The footer shows only keys that do something right now, and always keeps `? help`.
- Quitting or closing a session says so if a transfer would be stopped.

## [0.2.0] - 2026-11-20

### Fixed
- **Scrolling the shell.** The mouse wheel now scrolls the shell's history. Before, many terminals (Ghostty, kitty and others) turned the wheel into arrow keys and kept `Shift+PgUp` for themselves, so the shell pane couldn't be scrolled at all.

### Added
- **Mouse support.**
  - Click a pane to focus it, and click a machine or file to select it. Double-click connects, opens a folder or previews a file.
  - The wheel scrolls lists, previews and the shell. In full-screen programs such as `less` it moves through the program, as in any terminal.
  - Drag in the shell to select text; it's copied to your clipboard. Double-click copies a word, triple-click a line. `Shift`+drag still uses your terminal's own selection.
  - Programs that use the mouse (`htop`, `vim` with `mouse=a`, `tmux`) get your clicks and scrolls.
  - Every key hint in the footer and in popups can be clicked.
  - Set `DRAWER_NO_MOUSE=1` to leave the mouse to your terminal.
- **More ways to scroll back:** `Alt+PgUp`/`Alt+PgDn` work in terminals that keep `Shift+PgUp`. While scrolled back, `↑`/`↓`/`PgUp`/`PgDn` move through the history and `Esc` returns to the live screen.
- **Zoom** (`Alt+z`): the shell fills the whole window. Press it again to go back.
- **Port forwarding** (`f` on a connected machine): forward a local port to the machine (`3000`, `8080:3000`, `8080:10.0.0.5:80`), or start a SOCKS proxy (`socks 1080`). It uses the connection you already have, so there's no second login. Forwards listen on `127.0.0.1` only. `o` opens one in your browser and `x` stops it. Active forwards show in the shell's title.
- **File preview** (`p`, `Enter` or a double-click on a file): read a text file without downloading it, with line numbers and scrolling. Binary files are detected. `d` downloads from the preview.
- **File management:** `n` new folder, `R` rename, `D` delete (asks first, and only a literal `y` confirms). Nothing is ever overwritten. A deleted folder takes everything in it, but links inside are removed as links and never followed.
- **Filter and sort files:** `/` filters the current folder as you type, and `s` sorts by name, newest or largest.
- `y` copies the selected file's remote path. `c` types `cd '<folder>'` into the shell for the folder you're browsing (you press Enter).

### Changed
- `Enter` on a file now previews it.
- The footer shows the keys for what you're doing (scrolled back, filtering, connected machine).

## [0.1.0] - 2026-11-10

First release.

### Added
- Three-pane layout: machines from `~/.ssh/config` (with `Include`), a live shell, and the selected machine's files.
- Sessions run through the system OpenSSH client as a control master. The file browser shares that connection over SFTP, so there's one login per machine.
- File or folder download to `~/Downloads`, and file or folder upload, with confirmation, progress and cancel. Nothing is ever overwritten.
- Add, edit, delete and search machines inside the app, with validated fields, atomic writes and backups.
- `K`: install your public key on a connected machine.
- First-run welcome tour (`drawer --welcome` shows it again).
- Uses the terminal's own colour palette, so it follows your theme.
- One-line installer with checksum verification and prebuilt binaries for Linux and macOS (x86_64 and ARM64).

[0.4.1]: https://github.com/nvrma/drawer/releases/tag/v0.4.1
[0.4.0]: https://github.com/nvrma/drawer/releases/tag/v0.4.0
[0.3.1]: https://github.com/nvrma/drawer/releases/tag/v0.3.1
[0.3.0]: https://github.com/nvrma/drawer/releases/tag/v0.3.0
[0.2.0]: https://github.com/nvrma/drawer/releases/tag/v0.2.0
[0.1.0]: https://github.com/nvrma/drawer/releases/tag/v0.1.0
