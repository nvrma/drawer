<div align="center">

# drawer

**Your SSH machines, a live shell and their files on one terminal screen.**

[![CI](https://github.com/nvrma/drawer/actions/workflows/ci.yml/badge.svg)](https://github.com/nvrma/drawer/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/nvrma/drawer?sort=semver)](https://github.com/nvrma/drawer/releases)
[![Platforms](https://img.shields.io/badge/runs_on-Linux%20·%20macOS%20·%20Windows-555)](#install)
[![Downloads](https://img.shields.io/github/downloads/nvrma/drawer/total?color=555)](https://github.com/nvrma/drawer/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**[Website & docs](https://nakulv.com/drawer/)** · [Install](#install) · [Keys](#keys) · [Releases](https://github.com/nvrma/drawer/releases) · [Release notes](https://nakulv.com/drawer/releases/)

<img src="docs/screenshot.png" alt="drawer: machines from the ssh config and Tailscale on the left, a live shell in the middle, the machine's files on the right" width="900">

</div>

<br>

```sh
curl -fsSL https://nakulv.com/drawer/install.sh | sh      # macOS and Linux
irm https://nakulv.com/drawer/install.ps1 | iex           # Windows, in PowerShell
```

drawer is a fast terminal app for the machines you SSH into every day: homelab boxes, Raspberry Pis, a NAS, a VPS. It's built for the keyboard and works with the mouse too. Pick a machine on the left and you get a real shell in the middle and that machine's files on the right. Press `d` to download a file or folder, `u` to upload one, `p` to preview one, and `f` to forward a port. There's nothing to sign up for and no separate vault: your machines come straight from `~/.ssh/config`, and from [Tailscale](https://tailscale.com) if you use it.

<table>
<tr>
<td width="50%"><b>Three panes, one screen</b><br>Your machines, a full interactive shell (<code>vim</code>, <code>htop</code>, colours, everything) and that machine's files, side by side.</td>
<td width="50%"><b>Files without scp</b><br>Download and upload files or whole folders, preview text in place, rename, delete and make folders. Nothing is ever overwritten.</td>
</tr>
<tr>
<td><b>Ports in one key</b><br>Reach a machine's web UI or database at <code>localhost</code>, or start a SOCKS proxy, with <kbd>f</kbd>. Forwards listen on 127.0.0.1 only.</td>
<td><b>Nothing new to trust</b><br>No account, no vault, no agent. It uses your own <code>ssh</code> and <code>~/.ssh/config</code>, so keys, <code>ProxyJump</code> and host checks work as always.</td>
</tr>
</table>

## Install

**macOS and Linux:**

```sh
curl -fsSL https://nakulv.com/drawer/install.sh | sh
```

**Windows 10 and 11** (in PowerShell):

```powershell
irm https://nakulv.com/drawer/install.ps1 | iex
```

The scripts:
- download the prebuilt binary for your system (Linux, macOS or Windows, x86_64 or ARM64);
- check its SHA-256 checksum;
- install it for you only, with no `sudo` or administrator: to `~/.local/bin`, or on Windows to `%LOCALAPPDATA%\Programs\drawer`, which is added to your PATH.

To install somewhere else, set `DRAWER_INSTALL_DIR`. You can read [install.sh](install.sh) or [install.ps1](install.ps1) first if you'd like.

<details>
<summary>Other ways to install</summary>

**With Cargo** (Rust 1.88+):

```sh
cargo install --locked --git https://github.com/nvrma/drawer
```

**From source:**

```sh
git clone https://github.com/nvrma/drawer && cd drawer
cargo build --release
./target/release/drawer
```

</details>

drawer needs the OpenSSH client (`ssh`), which almost every Linux and macOS system already has. Windows 10 and 11 include it too; if `ssh` isn't found, add **OpenSSH Client** in Settings › System › Optional features. For icons, use a [Nerd Font](https://www.nerdfonts.com); without one, set `DRAWER_NO_ICONS=1`.

## Features

- **Three panes, one screen:** machines, a full interactive shell (colours, `vim`, `htop`, everything), and a file browser for the same machine.
- **Tailscale built in:** if this computer is on a tailnet, its machines show up by themselves, with who's online. There's nothing to set up, and nothing is added to your ssh config unless you save it.
- **One login per machine:** the file browser and port forwards reuse the shell's connection, so you type your password (or use your key) once. (On Windows, see the FAQ.)
- **Mouse and keyboard:** click to focus and pick, double-click to connect or open, scroll anything with the wheel, and drag in the shell to copy text. Every key hint can be clicked. Everything still works from the keyboard alone.
- **Scrollback that works:** scroll the shell with the wheel or `Alt+PgUp`, even in terminals that keep `Shift+PgUp` for themselves. `Alt+z` zooms the shell to the full window.
- **Download and upload:** files or whole folders. A confirmation shows exactly what goes where, nothing is ever overwritten, and progress shows speed and time left.
- **Preview and manage files:** read text files in place, and filter, sort, rename, delete or make folders without leaving the file pane.
- **Port forwarding:** reach a machine's web UI or database at `localhost`, or start a SOCKS proxy, with one key. Forwards listen on `127.0.0.1` only.
- **Manage machines in the app:** add, edit, delete and search. Changes are written to your real ssh config, so `ssh`, `scp` and every other tool see them too.
- **Stop typing passwords:** press `K` on a connected machine to install your SSH key there.
- **Many sessions at once:** switching machines keeps the others connected.
- **Matches your terminal:** drawer uses only your terminal's own colour palette, so it fits any theme and changes along with it.
- **A guided first run:** a short welcome tour checks your setup and shows the keys.

<table>
<tr>
<td><img src="docs/forward.png" alt="Forwarding ports through a machine: localhost:8096 to jellyfin, a SOCKS proxy, and a new forward explained in words"></td>
<td><img src="docs/preview.png" alt="Previewing a docker-compose.yml on the machine without downloading it"></td>
</tr>
<tr>
<td align="center"><sub>Forward a port with <code>f</code></sub></td>
<td align="center"><sub>Preview a file with <code>p</code></sub></td>
</tr>
</table>

<img src="docs/welcome.png" alt="The drawer welcome tour" width="640">

## Getting started

1. Run `drawer`. The first launch shows a short welcome tour.
2. Your machines from `~/.ssh/config` are listed on the left. Machines on your tailnet follow under `tailscale`. If you have none yet, press `a` to add one.
3. Select a machine and press `Enter`. If ssh asks to confirm a new host's fingerprint or for a password, answer in the middle pane, just like plain `ssh`.
4. Press `Alt+3` (or click the files pane) to browse with `Enter` and `h`. Press `p` to preview a file and `d` to download it into `~/Downloads`.
5. Need a machine's web UI? Select the machine, press `f`, type its port (say `8006`) and open `localhost:8006` in your browser.

## Keys

| Where | Key | What it does |
|---|---|---|
| anywhere | `Alt+1` `Alt+2` `Alt+3` | focus machines, shell, files |
| anywhere | `Alt+z` | zoom the shell to the whole window (again to go back) |
| anywhere | `` Alt+` `` | next machine with an open session |
| anywhere | `Alt+q` | quit |
| outside the shell | `Tab`, `?` | next pane, all keys |
| outside the shell | `t` | show a running transfer again |
| machines | `Enter`, `j` `k` | connect or switch, move |
| machines | `a` `e` `D` | add, edit, delete a machine |
| machines | `e` on a Tailscale machine | save it to your ssh config |
| machines | `.` | show or hide offline Tailscale machines and other people's |
| machines | `/` | search (hidden machines too) |
| machines | `y` | copy the machine's ssh command |
| machines | `f` | forward a port through the machine |
| machines | `K` | copy your SSH key to the machine |
| machines | `x`, `r` | close the session, reload config |
| shell | `Alt+PgUp` `Alt+PgDn` | scroll back (`Shift+PgUp` works too where your terminal allows) |
| shell, scrolled back | `↑` `↓` `PgUp` `PgDn`, `Esc` | move through history, back to live |
| files | `Enter` `h` `~` | open folder or preview file, go up, go home |
| files | `:` | go to a path |
| files | `p` | preview a text file (`←` `→` for long lines) |
| files | `d` then `y` | download file or folder |
| files | `u` | upload a file or folder |
| files | `/`, `s` | filter, sort (name, newest, largest) |
| files | `n` `R` `D` | new folder, rename, delete |
| files | `y`, `c` | copy the path, type `cd` to this folder into the shell |
| files | `.`, `r` | show hidden files, refresh |

In the shell every key goes to the remote machine except the `Alt` shortcuts.

Text fields have a cursor: `←` `→`, `Home` `End`, `Ctrl+a` `Ctrl+e`, `Ctrl+w` and `Ctrl+u` work as in your shell.

### Mouse

| Where | Mouse | What it does |
|---|---|---|
| anywhere | click | focus a pane, pick a machine or file, press a key hint |
| machines, files | double-click | connect; open a folder or preview a file |
| anywhere | wheel | scroll the list, preview or shell |
| shell | drag | select text and copy it to the clipboard |
| shell | double-click, triple-click | copy a word, copy a line |
| shell | `Shift`+drag | your terminal's own selection |

When a program in the shell uses the mouse (`htop`, `vim` with `mouse=a`, `tmux`), it gets your clicks and wheel instead; hold `Shift` to select text anyway. In full-screen programs that don't use the mouse, such as `less` and `man`, the wheel scrolls the program, as it would in your terminal. Copying uses your terminal's clipboard support (OSC 52, which Windows Terminal has) and, on your own computer, `wl-copy`, `xclip`, `xsel` or `pbcopy` if one is installed. To turn the mouse off and leave it to your terminal, set `DRAWER_NO_MOUSE=1`.

## Tailscale

If the Tailscale client is installed and connected, drawer lists your tailnet's machines below the ones from your ssh config and checks again every 10 seconds. Pick one and press `Enter`, as with any other machine.

- **What's listed:** your own machines, tagged servers and machines shared with you. Offline ones and other people's are tucked away; `.` shows them, and search finds them. Phones, tablets and Apple TVs, which have no ssh server, are left out.
- **No duplicates:** a machine that's already in your ssh config keeps its own entry, and shows when Tailscale says it's offline. If the name is taken by an entry that points somewhere else, such as the same box on your home network, the Tailscale one is listed as `name-ts`.
- **Logging in:** drawer connects with your own `ssh`, so your config applies. If it doesn't name an account for the machine, drawer asks for your user name on it the first time you connect, and keeps it until you quit. Press `e` to save it for good, or set the user for every Tailscale machine in `~/.ssh/config`:

  ```
  Host *.ts.net
      User admin
  ```

- **Saving one:** press `e` to add a machine to your ssh config with its own user, port or key. Until you do, drawer writes nothing.
- **Turning it off:** set `DRAWER_NO_TAILSCALE=1`.

A machine has to accept ssh, either from its own ssh server or from [Tailscale SSH](https://tailscale.com/kb/1193/tailscale-ssh). Without MagicDNS on this computer, drawer uses Tailscale addresses instead of names, so use `Host 100.*` in the example above.

## Security

drawer is built so it never has to be trusted with your secrets.

- **Your OpenSSH does the connecting.** drawer runs your system `ssh` client, so host keys are checked against `~/.ssh/known_hosts`. New fingerprints are shown for you to confirm, a changed host key makes ssh refuse to connect, and keys, `ssh-agent`, `ProxyJump` and `Match` blocks all behave exactly as they do in plain `ssh`. drawer has no option to skip these checks.
- **Passwords never touch drawer.** You type them into ssh's own prompt. drawer never reads, stores or logs them.
- **Private connection sharing.** The file browser shares the shell's connection through an OpenSSH control socket in a private folder (`$XDG_RUNTIME_DIR/drawer`, mode `0700`, ownership checked). It runs in `BatchMode`, so it can never prompt you. On Windows, where OpenSSH has no control sockets, it opens its own connection, still in `BatchMode`.
- **Safe transfers:**
  - Remote file names are cleaned up before they touch your disk (no `..`, `/` or control characters).
  - Nothing is ever overwritten; you get `name (1).ext` instead.
  - Unfinished downloads stay hidden until they're complete.
  - Symlinks inside folders are skipped, never followed.
- **Safe config edits:**
  - Machine fields are strictly validated, so a value can't inject extra ssh options such as `ProxyCommand`.
  - Symlinked dotfiles stay symlinks.
  - Files are replaced atomically with their permissions kept, and the old version is saved as `<file>.drawer.bak`.
  - Nothing is written if the file changed on disk in the meantime.
- **Safe key install:** `K` sends only your *public* key, over stdin to a fixed remote script, and skips it if it's already there.
- **Private port forwards:** forwards are added to the existing connection with `ssh -O forward` and always listen on `127.0.0.1`, so other computers on your network can't use them. The target host and ports are strictly validated.
- **Tailscale is only read.** drawer runs `tailscale status --json` and nothing else, so it can't change your tailnet. Host keys are still checked, and names from the tailnet must pass a strict check before they reach `ssh`.
- **Careful file actions:** delete asks first and only a literal `y` confirms (never `Enter`). Folders are deleted without following links inside them. Rename and new folder never replace something that already exists. `c` types the `cd` command into the shell but never presses Enter for you.
- **The remote can't take over your terminal.** Shell output goes through a terminal emulator inside drawer, and file names are shown with control characters replaced.

Found a security problem? Please see [SECURITY.md](SECURITY.md).

## Configuration

drawer has no config file of its own. It reads `~/.ssh/config`, including every file pulled in with `Include`, and asks Tailscale for the rest.

| Variable | Effect |
|---|---|
| `DRAWER_CONFIG=/path/to/config` | use another ssh config file (like `ssh -F`) |
| `DRAWER_NO_ICONS=1` | plain symbols instead of Nerd Font icons |
| `DRAWER_NO_MOUSE=1` | don't use the mouse; leave it to your terminal |
| `DRAWER_NO_TAILSCALE=1` | don't list machines from Tailscale |

Run `drawer --welcome` to see the welcome tour again, or `drawer --help` for all options.

## Updating

Run the install command again. It replaces the binary with the latest release. drawer keeps no state of its own, so there's nothing to migrate:

```sh
curl -fsSL https://nakulv.com/drawer/install.sh | sh
drawer --version
```

On Windows, run the PowerShell command again. To pin a version, set `DRAWER_VERSION`, for example `DRAWER_VERSION=v0.4.0`. If you installed with Cargo, run `cargo install --locked --force --git https://github.com/nvrma/drawer`. Quit drawer before updating; open sessions close when it quits. See the [release notes](https://nakulv.com/drawer/releases/) for what's new.

## FAQ

**The mouse wheel or `Shift+PgUp` doesn't scroll the shell.** Update to 0.2.0 or newer, which captures the mouse and adds `Alt+PgUp`. Many terminals (Ghostty, kitty and others) use `Shift+PgUp` for their own scrollback, so it never reaches drawer.

**How do I select text the way my terminal normally does?** Hold `Shift` while you drag, or set `DRAWER_NO_MOUSE=1`. Dragging inside the shell pane without `Shift` already copies the text for you.

**Where do new machines get saved?** In the config file that already holds most of your machines; the form shows the exact path before you save. With an empty config, they go to `~/.ssh/config.d/drawer.conf` if your config includes that folder, otherwise `~/.ssh/config`. A `Host *` block at the end stays at the end.

**A Tailscale machine turns down my password.** Check the name in the password prompt, `you@machine's password:`. That's the account drawer logs in to. Press `Enter` to type another one, and `e` to save it. Before 0.3.1, drawer used your user name on this computer without asking.

**A Tailscale machine is missing.** Press `.` to show offline machines and other people's. If it's still missing, check that it's in the output of `tailscale status` on this computer.

**Does it work on Windows?** Yes, since 0.4.0, on Windows 10 and 11 with the OpenSSH client that comes with Windows. Use Windows Terminal. Windows' OpenSSH can't share one connection between programs, so the file browser and port forwards each log in again on their own, without prompting. That works with an SSH key or ssh-agent; with only a password, the shell works and the files pane asks for a key. Press `K` on a connected machine to copy a command that adds your key, and paste it into the shell. drawer also works inside WSL like on Linux.

**Can I use it with a jump host or ssh-agent?** Yes. drawer runs your real `ssh`, so anything in your config works.

## Contributing

Bug reports and pull requests are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md). The design rules for the interface are in [DESIGN.md](DESIGN.md).

## More terminal tools

drawer is one of three small, fast terminal apps that work the same way: one screen, mouse and keyboard, your terminal's own colours, on Linux, macOS and Windows.

| | |
|---|---|
| **drawer** | Your SSH machines, a live shell and their files on one screen. |
| **[rounds](https://github.com/nvrma/rounds)** | What needs you across all your machines, with the fix one key away. |
| **[remold](https://github.com/nvrma/remold)** | Convert and shrink any file, without touching the original. |

## License

[MIT](LICENSE) © Nakul Verma
