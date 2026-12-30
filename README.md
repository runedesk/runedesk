# RuneDesk

SSH, files over SFTP, and remote desktops (RDP) in one app, for Windows, Linux, macOS, Android and iOS. Sessions stay on this device. There is no account and no server behind it.

RuneDesk is written in Rust and is open source, under the [Apache License 2.0](LICENSE).

![RuneDesk with two open sessions. The terminal shows the containers and the log of a server, the files of the same folder are beside it, and a bar below shows how busy the server is.](docs/images/terminal-and-files.webp)

## What it does

- **Terminals** with search and a zoom for each pane. One tab can show up to 16 sessions in a grid, including files and remote desktops. They sign in with a password, a key file, a login that several sessions share, or a key on a security key. A terminal on this computer opens with the + in the tabs. For a saved SSH or Local session you can choose the folder it starts in.
- **Pictures** that Claude Code, Codex and other programs draw, right in the terminal. When a program only writes where a picture is, a click on its path opens it, also from a server. [What that needs](docs/design.md#pictures-in-the-terminal)
- **Files** beside the terminal or in a tab of their own, with downloads and uploads. Text files open right there, to change and save them, and Markdown files with a preview. The files and the terminal go to the same folder, unless you turn that off.
- **Port forwards** in both directions, and a bar below the terminal that shows how busy this computer or a Linux server is. It can also show your Claude Code and Codex limits. Point at a gauge or tap it to see the account.
- **Remote desktops** with text and pictures on the clipboard, sound, and one shared folder, each only if the session says so.
- **Separate windows** on Windows, Linux and macOS. Drag a tab out to see sessions side by side. Close its window to put the tab back.
- **Jump hosts** for all three: a session can connect through another saved SSH session.
- **Folders** for sessions, in any order, or one list of all of them. A sidebar can keep them beside an open session: turn it on in the settings, under Appearance.
- **Saved passwords and keys**, protected by Windows, by the Secret Service on Linux, or by the keychain of a Mac.
- **A lock** for the whole app, for people who want one. Windows Hello, polkit, Touch ID, a passkey or a security key opens it.
- **Import** from RuneDesk 0.1, from an SSH config and from `known_hosts`, always with a look at the result first.

Every server has to be trusted once, by its fingerprint. A key that changes blocks the connection until someone has looked at it.

![The list of sessions in RuneDesk: SSH, SFTP and remote desktops, sorted into the folders Production, Staging and Homelab.](docs/images/sessions.webp)

## Which systems

| System | State |
| --- | --- |
| Windows 10 and 11, x64 | All tests pass on Windows 11. Nobody has tried Windows 10 |
| Ubuntu 22.04, Debian 12, Fedora 36, Arch or newer, x86_64 | All tests pass on Ubuntu 22.04, and each package installs and opens its window. Nobody has used it on a real desktop yet |
| macOS 11 or newer, Apple and Intel processors | An experiment: it opens on Macs with both processors, but nobody has used it on one yet. Without passkeys and security keys |
| Android 11 or newer, 64 bit | An experiment: it opens on Android 11 and 16 in an emulator and on a first real phone, but has hardly been used there yet. [What is different there](docs/design.md#runedesk-on-a-phone-or-tablet) |
| iPhone and iPad with iOS 15 or newer | An experiment too: it opens in the simulator. It is not in the App Store, so you have to sign it yourself |

[What nobody has proven yet](docs/design.md#what-nobody-has-proven-yet) lists the gaps. The largest ones: Windows Hello and real security keys, Wayland, and most things on a Mac or a phone.

## Install

RuneDesk is on [runedesk.app](https://runedesk.app/#download) and on the [release page](https://github.com/runedesk/runedesk/releases/latest).

| File ends in | Install it with |
| --- | --- |
| `-setup.exe` | A double click. It is for one account and needs no administrator. Windows warns first, because the file has no certificate |
| `-windows-msvc.zip` | Nothing to install: unpack the folder in it and start the program there. It keeps its sessions in the same folder as an installed one, not beside itself |
| `.deb` | `sudo apt install ./<file>` |
| `.rpm` | `sudo dnf install ./<file>` |
| `.pkg.tar.zst` | `sudo pacman -U <file>` |
| `.AppImage` | `chmod +x <file>`, then start it. It cannot ask polkit who is there, so it only locks once it has a security key |
| `-macos-universal.zip` | Open the archive and move the app to Applications. The Mac refuses to open it the first time, because Apple has not checked it. Then press Open Anyway in System Settings, Privacy & Security |
| `-android.apk` | Open it on the device. Android asks once whether the browser or the Files app may install apps. A newer version goes over the old one, and your sessions stay |
| `-ios.ipa` | AltStore, Sideloadly or something like it, which signs the app with your own Apple account. With a free account it has to be renewed every seven days |

RuneDesk sits beside RuneDesk 0.1, the old app that was made with Electron. Installing or removing one leaves the other alone. On Windows, the new one is called **RuneDesk (new)** in the Start menu while both are there.

If you have a preview, the installer and the packages take its place. Everything in it stays.

On Windows, and as an AppImage, it keeps itself up to date: it downloads a new version, checks that the maintainer signed it, and asks for a restart. The other copies say when there is a new version, and how to install it. Settings, About can turn this off.

## Coming from RuneDesk 0.1

The first start finds the old sessions and offers to import them. It only reads the old file.

- **Saved passwords and keys do not come along.** RuneDesk asks for each one when it first needs it.
- **Every server has to be trusted again.** RuneDesk 0.1 did not check keys well enough to rely on them.
- **Going back works at any time.** RuneDesk 0.1 still has everything from the day of the import. What was changed in the new app since then stays there.

[Moving from RuneDesk 0.1](docs/design.md#moving-from-runedesk-01) has the details. The old app gets no new versions.

## If something goes wrong

Everything is in one folder. Settings, About shows it too.

| System | Folder |
| --- | --- |
| Windows | `%LOCALAPPDATA%\RuneDesk\native` |
| Linux | `~/.local/share/runedesk/native` |
| macOS | `~/Library/Application Support/runedesk/native` |

On a phone, only RuneDesk can get at that folder. Removing the app removes it too.

- **The library is damaged:** RuneDesk says so at the start and offers its backups. It keeps the last five and never starts over by itself.
- **A new version does not start:** the version from before comes back by itself, and says why.
- **An older version cannot read the library:** it offers a backup from before the update. The newer library stays, under another name.
- **RuneDesk closed by itself:** `crashes.txt` in that folder has the place in the program. It holds no host names and no secrets. Nothing is sent anywhere.

Backups hold no secrets. Those are in `vault` on Windows, in the keyring of the system on Linux, macOS and iOS, and encrypted by the Keystore on Android.

## Build and test

You need Rust from [rustup](https://rustup.rs), which picks the right version by itself. Node is not needed.

| System | Also needed |
| --- | --- |
| Windows | The C++ tools of Visual Studio 2022 with a Windows SDK |
| Ubuntu, Debian | `sudo apt install build-essential pkg-config libasound2-dev libdbus-1-dev` |

```sh
cd desktop
cargo run                                 # opens RuneDesk with your own data
cargo test --locked --all-targets         # opens no window and touches no data of yours
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --all -- --check
```

`cargo run` uses the same folder as an installed RuneDesk. For a separate one, set `LOCALAPPDATA` on Windows or `XDG_DATA_HOME` on Linux first.

Some tests need a machine that nobody uses, because they press keys, start servers or install packages. `cargo test` leaves those out, and [`ci.yml`](.github/workflows/ci.yml) and [`packages.yml`](.github/workflows/packages.yml) run them. A pull request that only changes texts or pictures runs no tests.

[Building and releasing](docs/building.md) says how the packages and a version are made, and [How RuneDesk behaves, and why](docs/design.md) has the decisions behind it.

### Where things are

| Folder in `desktop/` | What is in it |
| --- | --- |
| `src/ui/` | The window. It only shows things and asks for actions |
| `src/librarian.rs`, `src/store/`, `src/vault/` | The one thread that has the database and the secrets |
| `src/ssh/`, `src/rdp/` | Connections, each a task of its own |
| `src/terminal/`, `src/screen.rs` | What a terminal and a remote desktop look like right now |
| `src/platform/` | What differs between the systems |
| `assets/` | Icons and fonts |
| `tests/` | Tests from the outside, with test servers for SSH and RDP |
| `packaging/` | The packages |

## Help and contribute

- **Something is broken or missing:** open an [issue](https://github.com/runedesk/runedesk/issues). Say which system you use, which version (Settings, About) and what you did. Leave out host names, addresses and keys.
- **A security problem:** please do not open an issue. [SECURITY.md](SECURITY.md) says how to report it in private.
- **A change:** open a pull request. For anything larger than a fix, ask in an issue first, so that nobody works for nothing. The tests have to pass, and what you send is under the same licence as the rest.

## Licence

Copyright 2026 RuneDesk. You can use, change and share RuneDesk under the terms of the [Apache License 2.0](LICENSE), also in products of your own. It comes without any warranty. The licence gives no rights to the name RuneDesk or its logo, so please give a version of your own another name.

The parts that others made have their own licences, which are in `THIRD-PARTY.txt` in every package. The Geist fonts are under the [SIL Open Font License](desktop/assets/fonts/Geist-LICENSE.txt).
