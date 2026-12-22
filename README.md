# MCSM — Minecraft, Hytale & Horizon Server Manager

🇬🇧 **English** · 🇫🇷 [Français](README.fr.md)

MCSM is a Linux desktop app (Rust, egui) that installs and runs game servers on your PC. An Android app and other PCs can drive it remotely, and Claude can drive it through MCP. It also has a command line: see the [command-line guide](docs/cli.md).

[![Server list and live console](docs/screenshots/en/console.png)](docs/screenshots/en/console.png)

## Contents

- [Features](#features)
- [Supported servers](#supported-servers)
- [Screenshots](#screenshots)
- [Installation](#installation)
- [Quick start](#quick-start)
- [Java](#java)
- [Hytale servers](#hytale-servers)
- [Horizon servers](#horizon-servers)
- [Mods and plugins](#mods-and-plugins)
- [Worlds](#worlds)
- [Backups](#backups)
- [Scheduled tasks](#scheduled-tasks)
- [Players](#players)
- [Server files](#server-files)
- [Crash explanation](#crash-explanation)
- [Resources and lag diagnosis](#resources-and-lag-diagnosis)
- [Remote access](#remote-access)
- [Action log](#action-log)
- [Duplicate a server](#duplicate-a-server)
- [Copy a server to another PC](#copy-a-server-to-another-pc)
- [Android app](#android-app)
- [Claude integration](#claude-integration)
- [Command line](#command-line)
- [Background and tray icon](#background-and-tray-icon)
- [Locations](#locations)
- [Known limitations](#known-limitations)
- [Development](#development)
- [License](#license)

## Features

- Create, import, duplicate, start, stop, restart and kill servers.
- Live console: colored log levels, command input, players online, RAM, uptime.
- Configuration: `server.properties` (booleans as checkboxes), memory, Java, JVM arguments, restart after a crash.
- One port per server: a new server gets the first free port; a port used by another server is refused.
- Java downloaded on demand (Eclipse Temurin), no root needed.
- Mods and plugins from Modrinth, with dependencies, hash checks, updates and roll back.
- Worlds: import a singleplayer world or a zip, create one (seed, type), switch worlds, export in singleplayer format.
- Zip backups with rotation, pinning and restore (whole server or world only).
- Scheduled restarts, backups and console commands.
- Players: who is online, history, whitelist, operators, bans.
- File browser and text editor confined to the server folder.
- Crash explanation: the cause in plain words (Java, memory, missing dependency, faulty mod…) and a button to fix it.
- Resources measured against what the server is allowed to use, with a lag diagnosis.
- Remote access over TLS with per-device codes and three roles.
- Action log: who started, stopped, changed or deleted what, from where and when.
- Android app (remote client), copy of a server between PCs, Claude tab and MCP server.
- Command line, and a mode without a window for a PC without a screen.
- English and French interface.

## Supported servers

| Game | Types | Source |
|---|---|---|
| Minecraft Java | Vanilla | Mojang manifest |
| | Paper (plugins) | PaperMC API |
| | Fabric | meta.fabricmc.net |
| | Forge, NeoForge | official installers |
| | Modrinth modpacks | search in MCSM or a `.mrpack` file (not Quilt) |
| | existing server | any folder already on disk |
| Hytale | dedicated server, `release` or `pre-release` | official `hytale-downloader` |
| Horizon | Minecraft Java 26.3 rewritten in Rust | official launcher, Nightly channel |

Default ports: 25565 (Minecraft, TCP), 5520 (Hytale, UDP).

## Screenshots

| Creating a server | Resources and lag diagnosis |
|---|---|
| [![New server: Minecraft, Hytale or Horizon](docs/screenshots/en/create.png)](docs/screenshots/en/create.png) | [![Resources and lag diagnosis](docs/screenshots/en/resources.png)](docs/screenshots/en/resources.png) |
| **Mods and Modrinth search** | **Backups** |
| [![Mods and Modrinth search](docs/screenshots/en/mods.png)](docs/screenshots/en/mods.png) | [![Backups](docs/screenshots/en/backups.png)](docs/screenshots/en/backups.png) |
| **Scheduled tasks** | **Configuration** |
| [![Scheduled tasks](docs/screenshots/en/schedule.png)](docs/screenshots/en/schedule.png) | [![Configuration](docs/screenshots/en/config.png)](docs/screenshots/en/config.png) |

**Remote access (host side)**

[![Remote access: codes and roles](docs/screenshots/en/remote.png)](docs/screenshots/en/remote.png)

**Android app: servers, console, resources, pairing**

[![Android app](docs/screenshots/en/android.png)](docs/screenshots/en/android.png)

<sub>Test servers on MCSM 1.5.1. Click an image to enlarge it.</sub>

## Installation

Packages are attached to each [GitHub release](https://github.com/BaRian29/MCSM/releases/latest).

| System | File | Command |
|---|---|---|
| Debian 12+, Ubuntu 22.04+, Mint, Pop!_OS | `mcsm_<version>_amd64.deb` | `sudo apt install ./mcsm_<version>_amd64.deb` |
| Arch Linux and derivatives | `mcsm-<version>-1-x86_64.pkg.tar.zst` | `sudo pacman -U mcsm-<version>-1-x86_64.pkg.tar.zst` |
| NixOS, or Nix elsewhere | flake of this repository | `nix profile install github:BaRian29/MCSM` |
| Other glibc distributions (Fedora, openSUSE…) | `mcsm-<version>-linux-x86_64.tar.gz` | extract, then `./install.sh` (into `~/.local`, no root) |
| Android 8+ (64-bit ARM) | `mcsm-<version>.apk` | open it on the phone |

- The Linux packages hold the same binary: x86-64, glibc 2.35 or newer, Wayland or X11.
- They install `mcsm`, a menu entry, the icon and the `mcsm-headless` systemd user service.
- To update, install the new package. If MCSM is in the tray, quit it from the tray menu and start it again. Update the host and its phones together.
- To remove the archive version: `./install.sh --uninstall`. Servers and settings are kept, as with the other packages.
- Releases after 1.6.0 come with a `SHA256SUMS` file: `sha256sum --ignore-missing -c SHA256SUMS`.

### NixOS

```bash
nix run github:BaRian29/MCSM                 # try without installing
nix profile install github:BaRian29/MCSM     # install for your user
```

In a flake configuration, add the input `mcsm.url = "github:BaRian29/MCSM";` and `mcsm.packages.${pkgs.system}.default` (or `mcsm.overlays.default`). Install Java with Nix (`programs.java.enable = true;`, `pkgs.jdk21`…): the Adoptium JDK and `hytale-downloader` are generic Linux binaries that NixOS does not run without `programs.nix-ld.enable = true;`.

### From source

Rust 1.95 or newer.

```bash
cargo build --release --locked -p mcsm && ./target/release/mcsm
cd packaging && makepkg -si       # Arch package, for this PC only
```

### System requirements

| Need | Provided by | Without it |
|---|---|---|
| Java | distribution packages, SDKMAN, Nix… | MCSM downloads it (not on NixOS) |
| `tar`, `taskset`, `xdg-open` | `tar`, `util-linux`, `xdg-utils` | no Java download / no core pinning / folders and links don't open |
| “Browse…” dialogs | `xdg-desktop-portal` | type paths by hand |
| Tray icon | StatusNotifierItem (KDE, Xfce, Cinnamon; GNOME with AppIndicator) | closing the window quits MCSM |
| `mcsm-headless` service | systemd | run `mcsm headless` yourself |

For a PC without a screen, see [Server without a screen](docs/cli.md#server-without-a-screen).

## Quick start

1. Start MCSM and pick a language.
2. Click **New server**, choose Minecraft, Hytale or Horizon, then the type and version.
3. Accept the Minecraft EULA when asked. MCSM downloads the server and, if needed, Java.
4. Select the server and click **Start**. Players connect to `<your IP>:<port>`.

## Java

Each Minecraft version needs the Java given by Mojang's manifest (for example 8 up to 1.16, 17 for 1.18–1.20.4, 21 from 1.20.5). Hytale needs Java 25. Horizon needs no Java.

- MCSM finds JVMs in `/usr/lib/jvm`, `/usr/lib64/jvm`, `/opt`, `~/.sdkman`, `~/.jdks`, `$JAVA_HOME` and `PATH`.
- “Download Java automatically if missing” (on by default at creation) installs the exact version.
- **Settings → Java on this PC** lists JVMs, downloads 8, 17, 21 or 25, and updates the ones MCSM installed.
- Downloads come from Adoptium over HTTPS, are checked against the published SHA-256 and go to `~/.local/share/mcsm/java/<version>/`.

## Hytale servers

1. **New server → Hytale**, then the channel. MCSM downloads `hytale-downloader` from `downloader.hytale.com`.
2. The first download shows an authorization link in the job bar: sign in with your Hytale account.
3. Start the server, then click **Authenticate the server** in the console and approve the link. MCSM then saves the credentials encrypted (`auth.enc`).
4. Open UDP port 5520 on your firewall and router.

- Configuration tab: `config.json` fields, UDP port, `authenticated` or `offline` mode, built-in backups.
- Mods: `.zip` and `.jar` files added with **Add a file…** (Modrinth has no Hytale mods).
- **Update Hytale** (server stopped) downloads the latest build of the channel and keeps existing `.json` files.
- Resources show the load of each world (30 TPS target) and disk use per world.

## Horizon servers

[Horizon](https://playhorizon.dev) is Minecraft Java 26.3 rewritten in Rust. It needs no Java and accepts Java 26.3 and Horizon clients.

1. **New server → Horizon** (PC, or Android with an Admin code).
2. MCSM installs Horizon's launcher from its signed release list (pinned Ed25519 key, SHA-256 checked), then the latest Nightly, in `~/.local/share/mcsm/horizon/`.
3. The first time, the job shows a Microsoft link and code. Sign in with the account that owns Minecraft: Java Edition. The 26.3 game files (about 2 GB) are then downloaded once per host. The code expires after about 15 minutes.
4. MCSM creates the server with `horizon-server init` and runs it with `horizon-server run`.

- MCSM turns off Horizon's own web panel, backups and restart: it does those itself.
- Configuration edits `server.toml` through `horizon-server config`. The `engine`, `api`, `panel`, `backups` and `updates` sections stay under MCSM's control.
- Mods come from Horizon's official registry: content and WebAssembly mods for servers. Each file is checked (SHA-256, author signature when published, revoked list, `horizon-mod.toml`).
- **Update Horizon** installs the latest signed Nightly; **Back to …** returns to the previous one.
- A server made with `horizon-server init` can be imported with **Existing server**.

## Mods and plugins

- Modrinth search filtered on the server's loader and version.
- Required dependencies are installed too. Each file is checked against its published SHA-512 (or SHA-1).
- Enable or disable a mod (`.jar.disabled`), remove it, or add a file by hand.
- **Updates**: checked when the tab opens, kept for one hour while the mods folder does not change. Needs a known version and Fabric, Forge, NeoForge or Paper.
- **Update** or **Update all** (Admin): a full backup first (on by default), one previous copy kept per file, **Roll back** restores it.
- Files unknown to Modrinth are listed under **Unknown source**.
- Restart the server to load changes.

## Worlds

**Worlds** tab (Minecraft Java servers), or [`mcsm world`](docs/cli.md#worlds).

| Action | Detail | Role |
|---|---|---|
| List | name, active world, size (Paper dimensions included), version, seed | Viewer |
| New world | name, seed, type (normal, flat, amplified, large biomes), structures; generated on the next start | Admin, server stopped |
| Use | changes `level-name`; the old world is kept | Admin, server stopped |
| Import | zip (world at the root or in a folder) or singleplayer folder (`~/.minecraft/saves`); the `_nether` and `_the_end` folders of a Paper server follow their world; a zip with several worlds is refused | Admin |
| Export | singleplayer-format zip: `<name>/level.dat`, Paper dimensions put back in `DIM-1` and `DIM1` | Admin |
| Delete | full backup first; never the active world | Admin |

- A world saved by a newer Minecraft version than the server is refused (opening it would damage it). Snapshots (`24w14a`) are not compared.
- Import to a remote host: 2 MiB chunks, resumed after a cut; a folder is zipped first. Export: chunked download, SHA-256 checked.
- Remote import and export need **Allow remote file editing** on the host. Importing a host path is for the host itself only.
- Trapped archives refused (`../`, links, zip bomb), `level.dat` read with limits. The `session.lock` lock is never copied.
- Android: list, create, switch and delete. Import and export are done from a PC.
- Hytale and Horizon: not yet.

## Backups

- Zip of the world, configuration and mods. Libraries, logs and re-downloadable files are left out.
- A running Minecraft server gets `save-off` and `save-all flush` before the copy. A restart requested meanwhile waits for the backup to finish.
- Compression uses half of the processor's cores, 8 at most.
- Folders stored elsewhere through a symbolic link are not in the backup: MCSM names them, back them up separately. A restore keeps the links.
- **Rotation**: keeps the 10 latest backups by default (0 = all). Zips you added by hand are never deleted.
- **Pin**: a pinned backup is never deleted by rotation.
- **Backup on stop** (off by default): after a requested stop, at most once every 10 minutes, never after a crash.
- **Restore** (server stopped): the whole server, or the world only.
- Before a restore, MCSM saves the current state as `…-pre-restore.zip` (3 kept). Restoring it undoes the restore.
- Archives with `../`, absolute paths or links are refused. 2 GiB of free space are always kept.
- MCSM settings (`mcsm.toml`) and Hytale credentials are never replaced.

On the command line: [`mcsm backup`](docs/cli.md#backups).

## Scheduled tasks

- **When**: every day or some days at `HH:MM`, or every N hours from midnight. Host time, daylight saving handled.
- **What**: restart, stop, start, backup, or a one-line console command.
- Minecraft players are warned 15, 5 and 1 minute before a scheduled restart or stop.
- A backup missed while the PC was off runs once when MCSM is back. Other missed tasks are only logged.
- **Run** starts a task now. The last 50 runs are kept per server.
- At most 20 tasks per server. They run in the open app or in `mcsm headless`.

On the command line: [`mcsm schedule`](docs/cli.md#scheduled-tasks).

## Players

- Players online, and the 200 latest joins and departures per server.
- Per player: first and last visit, play time, sessions (up to 5,000 players per server).
- Actions: kick, ban, unban, op, deop, whitelist add or remove, whitelist on or off.
- Minecraft lists (`whitelist.json`, `ops.json`, `banned-players.json`, `banned-ips.json`) are shown and, with the server stopped, edited directly.
- Hytale lists are managed with actions while the server runs.

## Server files

- **Files** tab (PC and Android): browse, read, edit, create and delete text files of the server folder.
- Text files up to 1 MiB. Overwritten or deleted versions are copied to the server's history folder, which keeps the latest 20 of each file.
- `mcsm.toml`, `libraries/`, launch files and Hytale credentials cannot be changed.
- A file changed since you opened it is not overwritten.
- Remotely: editing needs an Admin code and the host's **Allow remote file editing** box.

## Crash explanation

After a crash, the console shows the likely cause and a box offers the fix. Server stopped: **Analyse the last crash**. On the command line: [`mcsm crash`](docs/cli.md#crashes).

| Found | Fix offered |
|---|---|
| `UnsupportedClassVersionError` | install the right Java version |
| `OutOfMemoryError`, memory that cannot be reserved | adjust memory |
| `FAILED TO BIND TO PORT` | change port |
| EULA not accepted | accept the EULA |
| missing or wrong-version dependency (Fabric, Quilt, Forge, NeoForge) | search the dependency on Modrinth, or turn the mod off |
| mod made for another Minecraft version | turn the mod off |
| mod named in the report (mixin, `-- MOD x --`, `Mod File:`) | roll it back if it was just updated, or turn it off |
| same mod installed twice | turn one of the files off |
| mod for another loader (Fabric on Forge, mod on Paper…) | turn the file off |
| server froze (watchdog) | lag diagnosis |
| unreadable world | restore a backup |

- Sources: the `crash-reports/` report of the last launch, the end of the console (or of `logs/latest.log`), mod metadata (`fabric.mod.json`, `quilt.mod.json`, `mods.toml`, `neoforge.mods.toml`, `plugin.yml`).
- Nothing happens without a click: each fix asks for confirmation and keeps the role of its operation (turning a mod off: Admin).
- 3 identical crashes in a row: automatic restart is paused. A manual start resets the count, as does a run of over 30 minutes.
- Diagnosis visible to every role, without host paths. Raw report: Admin codes.
- Unrecognised cause: the most telling error line is quoted.

## Resources and lag diagnosis

Values are relative to what the server may use (its allowed cores and `-Xmx`), not to the whole machine.

| Metric | Detail |
|---|---|
| CPU | load on the allowed cores |
| Tick | game loop load, as % of one core (100 % = 20 TPS no longer held; Hytale: 30 TPS per world) |
| Breakdown | tick, chunks, GC, JIT, network, disk I/O, parallel pool, other |
| Cores | per core: server share and other programs |
| Threads | the 20 busiest |
| Memory | Java heap / `-Xmx`, process memory, time in GC |
| Disk | MB/s, usage per world, mods, logs, backups, free space |

- Graphs cover 6 minutes (one point every 2 s). Sources: `/proc` and the JVM's `hsperfdata`, with `jcmd` as fallback.
- The diagnosis names the cause: saturated tick, saturated cores, core shared with other programs, GC, chunk generation, network, disk, JIT.
- **Allocated cores** (Admin): pick the server's cores, grouped by L3 cache with P/E, 3D V-Cache and SMT marked. Applied live with `taskset`.

## Remote access

### Host (the PC running the servers)

1. **Settings → This PC as host**: tick **Enable remote access**.
2. Create one code per device: a name, a role, **Generate**. The code (`XXXX-XXXX-XXXX-XXXX`) is shown once.
3. Give the device the address (port 47820 by default) and the TLS fingerprint.

On the command line: [`mcsm host`](docs/cli.md#open-this-pc-to-remote-access).

### Client (another PC)

1. **Settings → Connect to another PC**: enter the address, **Check the host**.
2. Compare the fingerprint with the host's, enter a name and the code, **Pair**.
3. The selector at the top right switches between **This PC** and the host.

On the command line: [`mcsm remote`](docs/cli.md#drive-a-remote-host), then `mcsm --remote <host> …`.

### Roles

| Role | Can do |
|---|---|
| Viewer | see servers, console, resources, properties, mods, backups, schedule, players; read files |
| Operator | Viewer, plus start, stop, restart, kill, console commands, player actions, make backups, run a scheduled task |
| Admin | everything: create, configure, mods, files, Java, restore, delete or pin backups, edit the schedule, delete servers, read the action log |

The host checks the role on every request. A role change or a revocation applies to open sessions at once.

### Security

- TLS 1.3, self-signed certificate. The fingerprint is pinned at pairing.
- The code is never stored. The host keeps `SHA-256(Argon2id(code, salt))` (64 MiB, 3 passes); the client keeps the Argon2id token (file mode 600).
- Admin codes are accepted only from the local network or a VPN (private ranges, Tailscale `100.64.0.0/10`, IPv6 ULA), unless you tick **Accept Admin codes from the Internet**.
- An address is blocked for 15 minutes after 8 failures, longer on repeat (up to 24 h). Connections and requests are rate-limited.
- Viewer and Operator codes see secrets masked (passwords, tokens, webhook URLs) in files, properties and logs.
- Hytale `auth` commands and links are Admin-only.
- JVM arguments that run code or open ports, and Java paths that are not detected JVMs, are refused from remote clients and Claude.
- Connections are logged in `remote-access.log` (Settings, or `mcsm host status`).
- An Admin code can install mods, which run code on the host: give it only to trusted devices.

## Action log

**📜 Log** page on the PC, **Action log** on Android (Admin codes), [`mcsm log`](docs/cli.md#action-log) on the command line.

- One line per action that changes something: start, stop, console command, properties, mods, files, backups, schedule, access codes, settings…
- Origin: this PC, command line, Claude, schedule, or remote access with the code name, its role and the IP address.
- Also: remote connections, refused codes, actions refused for lack of role.
- Not logged: lookups (lists, console, reading files).
- Never written: file contents, values of sensitive settings (passwords, tokens, webhooks), console command arguments (only the first word is kept).
- Kept 90 days, 10 MB at most. Filters by server and by origin.
- Remote reading is for Admin codes only. Hosts older than 1.6: no log.

## Duplicate a server

**Configuration** tab → **Duplicate…** (PC and Android, Admin codes), or [`mcsm duplicate`](docs/cli.md#duplicate-a-server).

- Copy on the same PC, to test an update or a mod without touching the original.
- Works even while the server runs: `save-off` and `save-all flush` before the copy, `save-on` after (like a backup).
- **Copy the world** (default) or fresh world: the copy then generates a world on its first start, with the same seed if `server.properties` sets one.
- The copy arrives stopped, on the first free port, under the chosen name ("(2)" added if taken). Schedule and automatic restart are off. Java, memory and JVM arguments are kept.
- Copied: mods, configuration, libraries and binaries (nothing to download again). Not copied: Hytale credentials (sign in again), logs, crash reports, backups.
- Refused if a symbolic link is in the folder, or if less than 2 GiB would stay free.
- On Btrfs or XFS, files share their blocks: copying a big world is almost instant.

## Copy a server to another PC

1. On the source: enable remote access, **Allow remote file editing** and **Allow server transfers**. Stop the server.
2. On the destination: connect with an Admin code, select the server, **Copy to this PC**.
3. Choose a name. Optional **Move**: keep the original (default), remove it from MCSM, or delete it with its files.

- Both PCs need MCSM 1.4 or later.
- The copy is a snapshot sent in 2 MiB chunks over TLS and checked with SHA-256. **Pause** and **Resume** keep downloaded bytes.
- The copy starts stopped, with a free name and port. Schedules and auto restart are off.
- Not copied: pairing credentials, Hytale authorization, backups, logs. Linked worlds are refused.
- Command line, with MCSM closed: [`mcsm remote transfer`](docs/cli.md#copy-a-server-to-this-pc).

## Android app

The phone runs no server. It is a remote client: same protocol, TLS pinning, codes and roles as a PC.

- Pairing (address, fingerprint, code), several hosts.
- Server list, console with quick commands, start, stop, restart, kill.
- Resources and lag diagnosis, configuration, mods (Modrinth search, updates), backups, schedule, players, files.
- Hytale authentication and update; Horizon Microsoft sign-in link (Admin).
- **Create a server** (Admin): Minecraft, Hytale, Horizon or a Modrinth modpack.
- `.mrpack` modpacks: paste a download link, or open the file with MCSM (Share → MCSM).
- Buttons the role does not allow are greyed out.

Setup: on the host, generate a code (Operator is enough to start, stop and send commands); on the phone, **Pair a host**. Away from home, use a VPN address (Tailscale) or forward port 47820.

### Build the APK

```bash
crates/mcsm-android/build-apk.sh             # → target/release/apk/mcsm.apk
crates/mcsm-android/build-apk.sh --install   # and install it with adb
```

The first run downloads the Android SDK and NDK r26d (about 3 GB) and creates a signing key in `~/.config/mcsm/android/`. Keep this key: without it, a new APK does not install over the old one.

Preview on PC: `cargo run -p mcsm-android --example desktop` (`MCSM_PREVIEW_BARS=1` simulates the system bars).

## Claude integration

### Claude tab

The **Claude** tab runs `claude -p` with MCSM's MCP server only, in an empty private folder, without shell, web or PC file tools. Checkboxes in Settings, all off by default:

| Box | Allows |
|---|---|
| Files | write server files (otherwise read only) |
| Console | console commands, stop, restart, kill |
| Configuration | properties, settings, mods, EULA, cores, creation, Hytale |

Secrets are masked for Claude. Deleting a server and importing a folder are never offered to Claude.

### Claude Code in a terminal

```bash
mcsm register-claude --safe   # recommended: mcsm mcp --redact --lock-config --lock-console
mcsm register-claude          # full access
mcsm --remote livingroom register-claude   # adds "mcsm-livingroom"
```

Then ask `claude`, for example: “start my Fabric server and tell me when it's ready”.

- MCSM only protects its own tools. In a Claude Code session without permission prompts, Claude also has your shell and files: don't read server logs there.
- Actions on processes (start, stop, console) need the app or `mcsm headless` running.
- Options to allow more or less: [command-line guide](docs/cli.md#claude-code).

## Command line

```bash
mcsm list                     # servers and their state
mcsm start survival           # stop, restart
mcsm logs survival -f         # follow the console
mcsm cmd survival say Hello   # console command
mcsm backup create survival
mcsm --remote livingroom list # same thing on a remote host
mcsm headless                 # host the servers without a window
```

Starting, stopping and the console need the application (or `mcsm headless`) running on the PC that hosts the server.

**[Command-line guide](docs/cli.md)**: every command with examples, server without a screen, remote access, creating a server, scripts and troubleshooting. `mcsm --help` gives the built-in help.

## Background and tray icon

- Closing the window keeps MCSM running in the tray: servers, remote access and the Claude socket stay up.
- Left click on the icon shows the window; right click → **Quit** stops the servers cleanly (up to 60 s), lets running backups and jobs finish (up to 60 s), then exits.
- Starting MCSM again shows the running instance instead of a second one.
- On SIGTERM, SIGINT or SIGHUP, MCSM stops the servers first.

## Locations

| What | Where |
|---|---|
| Servers | `~/.local/share/mcsm/servers/<id>/` (with `mcsm.toml`) |
| Backups and file history | `~/.local/share/mcsm/backups/<id>/` |
| Configuration | `~/.config/mcsm/config.toml` (language, remote access) |
| Paired hosts | `~/.config/mcsm/remotes.toml` (mode 600) |
| Host TLS certificate | `~/.config/mcsm/remote/` |
| Remote connection log | `~/.local/share/mcsm/remote-access.log` |
| Action log | `~/.local/share/mcsm/actions.jsonl` (mode 600) |
| JDKs installed by MCSM | `~/.local/share/mcsm/java/<version>/` |
| Socket | `$XDG_RUNTIME_DIR/mcsm.sock` |

`MCSM_HOME=/path` puts everything in one folder (handy for tests).

## Known limitations

- Linux only (metrics read `/proc`). The exact TPS is not read: use `spark` for profiling.
- Run either the application or `mcsm headless` on one PC, not both.
- Quilt modpacks are not supported.
- Horizon native mods (unsandboxed Rust code) are not supported.
- The official Hytale downloader exists only for x86_64 and arm64.
- Forge before 1.17 needs exactly Java 8.
- On Wayland, the window may reopen at another place.
- The Claude tab is PC only. On Android, “Open with MCSM” only receives a file if MCSM was closed.
- The APK targets 64-bit ARM phones, Android 8 and later.

## Development

```bash
cargo fmt --all
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run -p mcsm                            # PC app
cargo run -p mcsm-android --example desktop  # Android preview
```

- Start with [docs/code-map.md](docs/code-map.md) (one line per file) and [AGENTS.md](AGENTS.md) (how to add an operation, conventions).
- Every UI text exists in both languages: `tr!("français", "English")`.
- Security classifications are exhaustive `match`es: a new protocol request does not compile until it is classified.
- Release: bump `version` in `Cargo.toml` and `pkgver` in `packaging/PKGBUILD`, then push a `v<version>` tag. The **Release** workflow builds and tests the `.deb`, Arch package, archive and Nix flake, and creates a draft release.

## License

© 2026 BaRian29. [MIT License](LICENSE).
