# Contributing to drawer

Thanks for helping out! Bug reports, ideas and pull requests are all welcome.

## Development

You need Rust 1.88 or newer and an OpenSSH client.

```sh
git clone https://github.com/nvrma/drawer && cd drawer
cargo run
```

Before you open a pull request, make sure these pass. CI runs the same checks:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

To try drawer against a test setup without touching your own `~/.ssh/config`, point it at another config file:

```sh
DRAWER_CONFIG=/tmp/test-ssh-config cargo run
```

Add `DRAWER_NO_TAILSCALE=1` to leave out your tailnet. To try other tailnets, put a script named `tailscale` first on your `PATH` that prints some `tailscale status --json` output.

## Where things live

| File | What it does |
|---|---|
| `src/app.rs` | app state, keys and mouse, background tasks |
| `src/ui.rs` | drawing, and the click targets drawn with it |
| `src/mouse.rs` | mouse reports for remote programs, clicks, text selection |
| `src/clipboard.rs` | copying to the clipboard (OSC 52 and native tools) |
| `src/onboarding.rs` | the welcome tour |
| `src/session.rs` | the `ssh` process in a pseudo-terminal, acting as control master |
| `src/answers.rs` | replies to programs that ask the terminal about itself |
| `src/remote.rs` | SFTP over the control socket, file actions, port forwards, key install |
| `src/transfer.rs` | downloads and uploads |
| `src/configedit.rs` | safe edits to ssh config files |
| `src/hosts.rs` | reading `~/.ssh/config` |
| `src/tailscale.rs` | listing tailnet machines and merging them with the config's |
| `src/input.rs` | the one-line text field |
| `src/download.rs` | local file naming and no-overwrite logic |

The interface follows [DESIGN.md](DESIGN.md). In short:
- use only terminal palette colours, never fixed RGB;
- yellow means "you can press this now";
- each machine keeps one colour everywhere;
- no animations;
- anything drawn as a key hint should be clickable (use `actions()` in `ui.rs`);
- draw text with `put()`, which can't write outside the window. A new card belongs in the `nothing_draws_outside_the_window` test.

## Pull requests

- Keep each change focused, and describe what it does and why.
- Add tests for new logic, especially anything that touches files, paths or ssh config.
- Security-sensitive changes (transfers, config edits, anything that runs remote commands) get extra review. Please explain how your change stays safe.

## Releasing (maintainers)

1. Bump `version` in `Cargo.toml` and add a `## [x.y.z] - date` section to `CHANGELOG.md`.
2. Merge it to `main`. Once CI passes, the auto-release workflow tags that commit, makes a draft release with the changelog section as its notes, builds Linux, macOS and Windows binaries, attaches them with their checksums, and only then publishes it. `install.sh` and `install.ps1` pick up the new version automatically.

Nothing releases until the version changes. Pushing a `v*` tag by hand still works too.
