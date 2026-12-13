# MCSM — Minecraft & Hytale Server Manager

🇬🇧 **English** · 🇫🇷 [Français](README.fr.md)

A Rust (egui) application to manage the Minecraft and Hytale servers installed on your PC, with a dark theme: deep slate background and teal/cyan accent.

> MCSM is available in English and French: the language is asked on first launch (PC and Android) and can be changed at any time in Settings (🌐 button on Android).

- **Vanilla and modded servers**: Vanilla, Paper, Fabric, Forge, NeoForge. You can also import a Modrinth modpack (built-in search or `.mrpack` file) or a server already on disk.
- **Hytale dedicated servers**: install and update through the official `hytale-downloader`, one-click server authentication, `config.json` editing, `.zip`/`.jar` mods (see below).
- **Live console**: colors per log level, command input, connected players, RAM used, uptime.
- **Configuration**: editable `server.properties` (booleans become checkboxes), JVM memory, Java selection (automatic detection in `/usr/lib/jvm` based on the Java version required by the Mojang manifest), JVM arguments, automatic restart after a crash.
- **One port per server**: two servers never share a port. A new server gets the first free port (from 25565 for Minecraft, 5520 for Hytale) unless you choose one; a port already used by another server is refused (creation, `server-port`, Hytale options), and a server will not start while a running server holds its port.
- **Automatic Java**: when creating a server, MCSM downloads the exact Java version it needs (Eclipse Temurin from Adoptium) if it is missing, without a password. See [Java](#java).
- **Mods / plugins**: Modrinth search filtered on the server's loader and version. Required dependencies are installed too, each file checked against its published hash (SHA-512, or SHA-1). A mod can be enabled or disabled (`.jar.disabled`) or removed.
- **Per-server resources**, measured against what is **allocated** to the server (see below): CPU, RAM, disk, lag diagnosis, and choice of the server's CPU cores.
- **Zip backups**: world, configuration and mods. If a Minecraft server is running, `save-off` then `save-all flush` are sent before copying. Re-downloadable files (libraries, `Assets.zip` and Hytale binaries) are excluded, and already-compressed archives are stored as is. See [Backups and restore](#backups-and-restore).
- **Claude**: a built-in chat tab, plus an MCP server so that `claude` in your terminal can drive the application.
- **Remote access**: from another PC running MCSM, manage the host's servers (console, configuration, mods, backups, creation). The connection is TLS-encrypted and protected by an access code that is never stored in clear.
- **Android app**: the same remote access from a smartphone (console, start/stop, resources and lag diagnosis, configuration, mods, backups, Hytale authentication and updates). See [Android app](#android-app).

## Screenshots

| Live console | Resources and lag diagnosis |
|---|---|
| [![Live console](docs/screenshots/en/console.png)](docs/screenshots/en/console.png) | [![Resources and lag diagnosis](docs/screenshots/en/resources.png)](docs/screenshots/en/resources.png) |
| **Mods and Modrinth search** | **Server configuration** |
| [![Mods and Modrinth search](docs/screenshots/en/mods.png)](docs/screenshots/en/mods.png) | [![Server configuration](docs/screenshots/en/config.png)](docs/screenshots/en/config.png) |

**Android app: servers, console, resources**

[![Android app: servers, console, resources](docs/screenshots/en/android.png)](docs/screenshots/en/android.png)

<sub>Demo servers and players. Click an image to enlarge it.</sub>

## Installation

Ready-made packages are attached to each [GitHub release](https://github.com/BaRian29/MCSM/releases/latest) (from version 1.0): pick the one for your system.

| System | File | Install |
|---|---|---|
| Debian 12+, Ubuntu 22.04+, Mint, Pop!_OS… | `mcsm_<version>_amd64.deb` | `sudo apt install ./mcsm_<version>_amd64.deb` |
| Arch Linux and derivatives | `mcsm-<version>-1-x86_64.pkg.tar.zst` | `sudo pacman -U mcsm-<version>-1-x86_64.pkg.tar.zst` |
| NixOS (or Nix anywhere) | the flake of this repository | see [NixOS](#nixos) |
| Other glibc distributions (Fedora, openSUSE…) | `mcsm-<version>-linux-x86_64.tar.gz` | extract it, then `./install.sh` (in `~/.local`, no root) |
| Android 8+ (64-bit ARM) | `mcsm-<version>.apk` | open it on the phone (allow installing from this source) |

The `.deb`, Arch package and archive contain the same binary, built on Ubuntu 22.04 for a generic x86-64 processor (glibc 2.35 or newer). They install the `mcsm` command, a menu entry, the icon and the `mcsm-headless` systemd user service. Java is optional: MCSM downloads the version a server needs (see [Java](#java)).

**Updating**: install the new package the same way. If MCSM is running in the system tray, the old version stays in memory: quit it (right-click on the icon → “Quit”) and launch it again.

### NixOS

```bash
nix run github:BaRian29/MCSM                 # try it without installing
nix profile install github:BaRian29/MCSM     # install it for your user
```

Or in a flake-based NixOS configuration: add the input `mcsm.url = "github:BaRian29/MCSM";`, then `mcsm.packages.${pkgs.system}.default` to `environment.systemPackages` (or use `mcsm.overlays.default`). The package wraps `mcsm` with the graphics libraries and the tools it calls.

On NixOS, **install Java with Nix** (`programs.java.enable = true;` or `pkgs.jdk21`, `pkgs.temurin-bin-25`…): MCSM finds it through `PATH` or `$JAVA_HOME`. The Temurin JDK downloaded from Adoptium and the official `hytale-downloader` are generic Linux binaries that NixOS cannot run as is (unless `programs.nix-ld.enable = true;`).

### From source

Builds require Rust 1.95 or newer. Use Cargo 1.100 or newer when updating dependencies so the four-day cooldown applies.

```bash
cargo build --release --locked -p mcsm && ./target/release/mcsm     # -p mcsm: the PC application only

cd packaging && makepkg -si                                 # Arch: build and install the package
cd packaging && makepkg -f                                  # … or only build it (the tests run during the build)
```

A package built with `makepkg` on your own PC is **not** portable: it needs a glibc as recent as yours, and if `makepkg.conf` sets `target-cpu=native` (as on some Arch-based distributions), a processor like yours. The release packages do not have this limit.

### What depends on the system

MCSM works on any **glibc** Linux distribution with a Wayland or X11 desktop.

| Need | Provided by | If missing |
|---|---|---|
| Java | the distribution's OpenJDK packages, SDKMAN, IntelliJ, Nix… (detected in `/usr/lib/jvm`, `/usr/lib64/jvm`, `/opt`, `~/.sdkman`, `~/.jdks`, `$JAVA_HOME`, `PATH`) | MCSM downloads it from Adoptium (not on NixOS) |
| `tar`, `taskset`, `xdg-open` | the `tar`, `util-linux` and `xdg-utils` packages, present almost everywhere (dependencies of the packages) | no Java download / no core pinning / folders and links don't open |
| “Browse…” dialogs | `xdg-desktop-portal` (all major desktops) | type the path by hand (bare i3, sway…) |
| Tray icon | StatusNotifierItem: KDE, Xfce, Cinnamon, Budgie; GNOME with *AppIndicator* | closing the window quits MCSM |
| `mcsm-headless` service | systemd | run `mcsm headless` yourself (OpenRC, runit…) |

## Java

Each Minecraft version requires a given Java (manifest from Mojang: 1.20.5+ → 21, 1.18–1.20.4 → 17, ≤ 1.16 → 8), and Hytale requires Java 25. MCSM uses the JVMs of the system (`/usr/lib/jvm`, `$JAVA_HOME`) and those it installed itself.

- **On creation** (new server, Modrinth modpack, `.mrpack`, Hytale), the box “Download Java automatically if missing” (ticked by default) installs the **exact** required version if it is not there yet. It goes through the job bar like any download.
- **Settings → ☕ Java on this PC** lists the JVMs, downloads a version (8, 17, 21, 25) and updates the ones installed by MCSM (“Update”).
- **Configuration tab of a server**: if its Java is missing, a “⬇ Download Java N” button appears (also on Android and from a remote PC with an Admin code).
- Command line: `mcsm call '{"op":"install_java","major":21}'`; for Claude, the `install_java` tool.

The JDK (Eclipse Temurin, ~200 MB) comes from the Adoptium API: the archive is downloaded over HTTPS from `github.com/adoptium`, checked against the SHA-256 published by Adoptium, extracted with `tar` into a temporary folder, checked again (`bin/java`, version), then put in place in `~/.local/share/mcsm/java/<version>/`. No administrator rights are needed, and these JDKs are not updated by your package manager: use the “Update” button.

## Language

MCSM speaks **English** and **French**. On first launch, before anything else, a screen asks which one to use (the system language is highlighted). You can switch later:

- PC: **Settings → 🌐 Language**; the tray menu follows immediately;
- Android: the **🌐** button at the top of the host list;
- command line: the same setting (`language = "en"` or `"fr"` in `~/.config/mcsm/config.toml`); without it, the system language (`LANG`) is used.

Messages produced by a remote host (errors, jobs, lag diagnosis) stay in that host's language. The MCP tool descriptions read by Claude stay in French; Claude still answers in the language of the interface.

## Background and system tray

MCSM puts an icon in the system tray, next to the clock (`StatusNotifierItem` protocol: KDE Plasma, Xfce, Cinnamon…; on GNOME you need the *AppIndicator* extension).

- **Closing the window** (close button, Alt+F4) removes it from the screen and the taskbar, but MCSM **keeps running**: servers, the Claude Code socket and remote access stay active.
- **Left-click on the icon**: the window comes back, as you left it.
- **Right-click on the icon**: “Show MCSM”, the number of online servers, and **“Quit”**, the only way to stop the application. Running servers are then stopped cleanly (`stop`, up to 60 s) before exiting.
- The tooltip shows how many servers are online.
- **Only one instance**: launching MCSM again (menu, search, `mcsm`) while it is running shows the existing window, even when it is hidden in the tray, instead of opening a second copy.
- If the desktop has no system tray, MCSM says so at startup and closing the window quits the application as before (after cleanly stopping the servers).

## Hytale servers

“New server” first asks for the game (Minecraft or Hytale); choose **Hytale**, then the channel (`release` or `pre-release`).

1. **Download**: MCSM fetches `hytale-downloader` (official archive from `downloader.hytale.com`) into `~/.cache/mcsm/hytale/`, then runs it. The first time, the job at the bottom of the window shows a clickable **authorization URL**: open it and sign in with your Hytale account. The downloader's tokens are kept in that folder for next time.
2. **Layout**: the archive is flattened into the server folder (`HytaleServer.jar`, `HytaleServer.aot`, `Assets.zip`, then `config.json`, `mods/`, `universe/` on first start).
3. **Launch**: `java [-XX:AOTCache=HytaleServer.aot] -jar HytaleServer.jar --assets Assets.zip --bind 0.0.0.0:<port> --auth-mode …`. Java 25 and at least 4 GiB; the default port is **5520 over UDP** (QUIC) — that is the one to open on your firewall and router.
4. **Server authentication**: on first start, click “🔑 Authenticate the server” in the console. MCSM sends `auth login device`; the URL and code appear in a banner: click the link (or “Open ↗”) to open it in your default browser, or “Copy”. Hytale console color codes are stripped before parsing, so the code passed on is exactly the one the site expects. **As soon as you have approved**, MCSM sends `auth persistence Encrypted`: Hytale then saves the encrypted credentials in `auth.enc` (sending it before signing in saves nothing). On later starts, if Hytale does not reload `auth.enc` by itself, MCSM asks it to. An indicator above the console shows the state: not authenticated, pending, “not saved yet”, “✔ credentials saved”, or save failure (Hytale encrypts `auth.enc` with a machine identifier: check `/etc/machine-id`).
5. **Configuration**: the “Configuration” tab edits `config.json` flattened (`MaxPlayers`, `Update.Enabled`…) while respecting JSON types, plus a Hytale card (UDP port, `authenticated`/`offline` mode, built-in `--backup` backups). Worlds are configured in `universe/worlds/<world>/config.json` through the files (or Claude).
6. **Mods**: Modrinth does not distribute Hytale mods. “Add a file…” uploads `.zip`/`.jar` files (CurseForge…) into `mods/`, including from a remote PC. Enable/disable works as for Minecraft.
7. **Update**: with the server stopped, “⬇ Update Hytale” downloads the latest version of the channel again without overwriting existing `.json` files.

Resources (CPU per core, heap, GC…) work as for Minecraft, plus a **per-world load**: Hytale runs one tick loop per world (`WorldThread - <world>`, 30 TPS target); MCSM shows for each its tick, lighting (`ChunkLighting`) and map (`WorldMap`). The diagnosis names the saturated world and gives Hytale advice (`MaxViewRadius`, spreading players across worlds) instead of Minecraft advice (Lithium, spark, Chunky…). Disk usage is broken down per world (`universe/worlds/*`).

## Horizon servers

[Horizon](https://playhorizon.dev) rewrites Minecraft Java 26.3 in Rust: a server without Java that starts in a second and accepts Java 26.3 and Horizon clients. In “New server”, pick the **Horizon** card (on PC, or in the Android wizard with an Admin code).

1. **Official tools**: MCSM downloads Horizon's launcher from its **signed releases list** (pinned Ed25519 key, like the official install script), checks its SHA-256 and size, then installs the latest Nightly. Everything stays in a private MCSM folder (`~/.local/share/mcsm/horizon/`, mode 700), apart from your own Horizon.
2. **Game files**: Horizon ships no Minecraft files. The first time, the job shows a **Microsoft link and a code**: sign in with the account that owns Minecraft: Java Edition (on the phone, Admin codes only). The 26.3 files (~2 GB) are then downloaded from Mojang, once per host. An unused code expires after about 15 minutes: start the operation again.
3. **Server**: `horizon-server init` creates the folder (EULA, port, account checks), then MCSM runs `horizon-server run`. MCSM turns off Horizon's web panel, backups and restart: it already does monitoring, backups and automatic restart.
4. **Configuration**: the Configuration tab reads and changes `server.toml` through `horizon-server config`, which checks every value. The `engine`, `api`, `panel`, `backups` and `updates` sections stay reserved to MCSM (`engine.path` names the program that runs), and the file tools can't change `server.toml`.
5. **Players**: console, lists and actions as for Minecraft; on a stopped server, MCSM goes through `horizon-server` (whitelist, op, bans, with Horizon's account lookup).
6. **Mods**: the Mods tab searches **Horizon's official registry** (content and WebAssembly mods for servers, reviewed by the Horizon team). Every file is checked as the launcher does: SHA-256, the author's minisign signature when they publish a key, mods the registry took down, and the right project's `horizon-mod.toml`. Mods go to `horizon-mods/` and are enabled in `horizon-mods.txt`; updates, roll back and backup first work as for Modrinth. Client-only mods don't install on a server.
7. **Update**: with the server stopped, “⬆ Update Horizon” installs the latest signed Nightly (and prepares its files), “↩ Back to …” returns to the previous one.

A Horizon server made elsewhere (`horizon-server init`) imports through “Existing server”: it runs with the Horizon release MCSM installed (create a Horizon server first to install it). Resources measure the game process (`horizon-client`), not the supervisor, and “Kill” stops the game too. **Native mods** (Rust code compiled on the host, unsandboxed) are not supported yet.

## Resources and lag diagnosis (“Resources” tab)

All values are measured against **what is allocated to the server**, not the whole machine.

| Metric | Detail |
|---|---|
| **CPU** | load relative to the allowed cores (`Cpus_allowed_list`); `1.3 cores used out of 2` = 65 % |
| **Tick** | load of the game loop, as a % of **one** core: 100 % means the server can no longer hold 20 TPS (Minecraft, "Server thread") or the busiest world can no longer hold 30 TPS (Hytale) |
| **Per-world load** | Hytale: tick, lighting and map of each world, and the core in use |
| **Breakdown by activity** | tick, chunks/workers (`Worker-Main`, C2ME, `WorldMap`…), GC, JIT, network (Netty, `ServerWorkerGroup`), I/O (`Document Writer`…), parallel pool (`ForkJoinPool`), other |
| **Cores** | for each core: total load, the server's share and other programs' share, threads present; non-allocated cores are greyed out |
| **Threads** | the 20 most active, with their activity, load and the core they run on |
| **Memory** | Java heap used / allocated Xmx, process memory, % of time spent in GC |
| **Disk** | reads and writes (MB/s), usage per world, mods/configs, logs, runtime, backups, free space |

6-minute graphs (one point every 2 s). Sources: `/proc` and the JVM's `hsperfdata` counters, read passively with no overhead. If Aikar's flags disable these counters (`-XX:+PerfDisableSharedMem`), MCSM falls back to `jcmd GC.heap_info` every 10 s.

**Thread names.** The kernel limits names to 15 characters: Java ≤ 25 cuts them at the end (`WorldThread - d`), recent Java abbreviates them in the middle (`WorldTh..efault`, `C2 Comp..hread0`). MCSM recognizes both forms to classify threads, and retrieves the real names (`WorldThread - default`) with `jcmd <pid> Thread.print`, run in the background only when new threads have a truncated name, at most once a minute (the dump pauses the JVM for a few milliseconds). Without `jcmd`, worlds are shown with a partial name (`…efault`).

**"Where does the lag come from?" diagnosis**, computed continuously:
- main thread (Minecraft) or world (Hytale) saturated (tick lag: entities, farms, chunks);
- all allocated cores saturated;
- **tick loop core shared with other programs**;
- garbage collector too busy or heap full;
- heavy chunk generation, busy parallel pool, busy network, massive disk writes, JIT compilation at startup.

Thresholds and advice depend on the game (Minecraft: 20 TPS, Hytale: 30 TPS).

**Allocated cores** (Admin codes): tick the server's processors. They are grouped by L3 cache (CCD), with `P`/`E` (Intel hybrid), `3D` (V-Cache) and `HT` (SMT) cores marked. The choice is applied **live** (`taskset -a`) and at startup (`taskset -c`), then saved in `mcsm.toml`.

Claude has the same information: `get_metrics` (with the diagnosis), `cpu_topology` and `set_cpu_cores`. Ask it for example "my server is lagging, find out why".

## Players

On PC or Android, open **Players** to see who is online. Select a name from the live list or history, or type a name for an offline player. Choose an action and confirm it. Operators and Admins can kick, ban, unban, grant or revoke operator status, manage whitelist entries and switch the whitelist on or off. The host translates each action into the command for the game. Check the console for the game's reply.

The host keeps the 200 most recent joins and departures per server across restarts. The times shown are local to the device. Minecraft and Hytale presence comes from the game logs. Moving between Hytale worlds counts as one session.

- **Players seen**: for each player, first and last visit, total play time and number of sessions (up to 5,000 players per server), sortable by last visit, play time, first visit or name. The UUID Minecraft announces at login is kept.
- **Minecraft lists**: whitelist (and whether it is on), operators, banned players and banned addresses, read from `whitelist.json`, `ops.json`, `banned-players.json` and `banned-ips.json`. The button next to a name prepares its removal, to confirm. Banned IP addresses are masked for Viewer and Operator codes.
- **Stopped Minecraft server**: actions edit those files directly (while running, the server rewrites them itself, so MCSM uses the console). The UUID of a player to add comes from their summary, otherwise from Mojang if the server checks accounts (`online-mode=true`). Offline-mode server and a player who never joined: start the server to add them. An unreadable file, or one replaced by a link, is never rewritten.
- **Hytale**: its list format is undocumented; manage them with the actions while the server runs.

## Mod and plugin updates

In **Mods / Plugins**, the check starts on its own when the tab opens; the host keeps the result for an hour while the mods folder does not change (**Check again** skips it). The number of available updates and the time of the check are shown. MCSM sends the SHA-512 hashes of the installed JARs to Modrinth in one request, including disabled files. This requires a known Minecraft version and a supported loader (Fabric, Forge, NeoForge or Paper). Private files and projects missing from Modrinth may have no result: they are listed under **Unknown source**, to update yourself.

An Admin can select **Update** next to a compatible release or **Roll back** to restore the previous file offline. The host verifies the release and the download, keeps the installed filename and enabled state, and saves one previous copy per file. If the new release requires a Modrinth project that is missing, it is installed along with it (and removed if the replacement fails). If that project is already there in another version than the required one, or disabled, MCSM refuses and lets you update or enable it. Restart a running server to load the change. Removing or manually replacing a mod clears its rollback copy.

- **Back up the server before updating** (checked by default): a full backup first, in case a mod migrates its configuration or the world; if it fails, nothing is updated.
- **Update all**: a summary to confirm, a single backup, then each mod. A failure does not stop the others; each keeps its previous version.

## Backups and restore

A server's **Backups** tab (PC and Android), or `mcsm backup` on the command line.

- **Rotation**: each server keeps its **10 latest backups** by default (0 = all). The oldest are deleted after each new backup. Only the backups MCSM made for this server count: a zip dropped into the folder by hand is never deleted.
- **Pin** (📌, Admin code remotely): a pinned backup is never deleted by rotation and does not count among the kept backups. Someone chaining backups with an Operator code therefore cannot make a pinned good backup disappear.
- **Backup on stop** (off by default): a backup after each requested stop (button, `stop`, remote command). Not after a crash, a restart or when MCSM closes, nor if the last backup is less than 10 minutes old.
- **Restore**, with the server stopped, either:
  - **the whole server**: world, configuration and mods go back to the backup (a mod added since is removed);
  - **the world only**: the world folders (`level-name`, its Nether and End; `universe` for Hytale) are replaced, current mods and configuration stay.

  Never replaced in either case: the server's MCSM settings (`mcsm.toml`: memory, Java, JVM arguments, rotation), the Hytale credentials and what backups leave out (libraries, logs).
- **Undo a restore**: the current state is backed up first (`…-pre-restore.zip`, “before restore” badge). Restoring that copy undoes the restore. The 3 latest copies are kept, on top of the rotation.
- **Safety**: the archive is extracted aside before the server is touched, then folders are swapped by renaming, undone on error. An archive with `../` or absolute paths or symbolic links is refused as a whole. The extracted size is checked and 2 GiB always stay free. The server cannot start during a backup or a restore. Restoring is refused if a program runs in the server's folder (including a server started by another MCSM instance).
- **Remotely**: making backups needs an Operator code (Viewer can list them); restoring, deleting, pinning and changing the rotation need an **Admin** code. These actions are not offered to Claude.
- During a restore the server's files are frozen: file tools, mods, `server.properties`, the EULA and Hytale settings are refused until it ends.

```bash
mcsm backup create <server>
mcsm backup list <server>
mcsm backup restore <server> <file.zip> [--world]
mcsm backup delete <server> <file.zip>
mcsm backup pin <server> <file.zip> [--off]
mcsm backup policy <server> --keep 10 --on-stop true
```

## Scheduled tasks

A server's **Schedule** tab (PC and Android), or `mcsm schedule` on the command line. Times are the host PC's (DST included: a time skipped when clocks go forward is shifted, a time that happens twice in autumn runs once).

- **When**: every day (or some days) at `HH:MM`, or every N hours from midnight (6: 0:00, 6:00, 12:00, 18:00).
- **What**: restart, stop, start, back up (with rotation), or send a one-line console command (no `auth` command). A restart, stop or command does nothing if the server is stopped; a start does nothing if it already runs.
- **Warnings**: before a scheduled restart or stop, players on a Minecraft server are warned 15, 5 and 1 minute ahead (`say`, in MCSM's language). The restart happens even if players remain. Removing or changing the task during the countdown cancels it.
- **Missed tasks** (MCSM closed or the PC asleep at that time): a missed backup is made once when MCSM is back; other missed tasks are only logged.
- **Run now**: runs a task right away, without warning.
- The schedule runs in the open app or in `mcsm headless`. The last 50 runs are kept per server.
- **Remotely**: every code can see the schedule; an **Operator** code can run an existing task (a backup is still limited to one every 10 minutes); creating, changing or deleting a task needs an **Admin** code. Claude cannot change the schedule.

```bash
mcsm schedule list <server>
mcsm schedule add <server> --at 04:00 --restart
mcsm schedule add <server> --at 20:30 --days sat,sun --backup
mcsm schedule add <server> --every 6 --command "say Remember to vote!"
mcsm schedule run <server> t2
mcsm schedule remove <server> t2
```

## Server files (Files tab)

On PC (local server or remote host) and on Android, the **Files** tab browses the server folder. Tap a text file to read it; with an **Admin** code (or on the local PC), edit it then **Save**, create a **New file** in the folder shown, or **Delete…** after confirming. Restart the server so it re-reads its configuration.

- The host's rules apply (see [Server files and settings](#server-files-and-settings)): text files up to 1 MiB, `mcsm.toml`, `libraries/` and the Hytale credentials read-only or out of reach, previous version copied to the history, and the host's “Allow remote file editing” box.
- If the file changed since you opened it (the server or someone else rewrote it), MCSM refuses to save: close and reopen it. A new file never replaces an existing one.
- With a Viewer or Operator code, files are read-only and their secrets (passwords, tokens) stay masked.

## Claude integration

### 1. The “Claude” tab in the application
It runs `claude -p … --output-format stream-json` with an MCP configuration pointing to `mcsm mcp`. Claude therefore acts directly on your servers: create, start, read logs, install mods, change properties… Tool calls are shown in the conversation, and the session resumes with `--resume`.

In the settings you can choose the model. The “Files” checkbox allows Claude to **modify** server files, on this PC as on a remote host. Without it, Claude can only read them. The “Console” checkbox (unchecked by default) allows it to send console commands (`say`, `op`…) and to stop, restart or kill a server: without it, Claude gives you the command to type, so that an instruction slipped into the chat cannot make it repeat a file's content to all players. The “Configuration” checkbox (unchecked by default) allows it to change the configuration: properties, settings (memory, Java, JVM arguments), mods, EULA, cores, server creation, Hytale (port, update, authentication). Without it, an instruction slipped into the chat cannot make it set `online-mode=false` or show a secret in the MOTD, **even with the “Files” checkbox**: file tools then refuse to write `server.properties`, `eula.txt`, `ops.json`, the whitelist and ban lists, Bukkit/Paper/Velocity configurations, Hytale `config.json` and `permissions.json` (server and worlds), datapacks, `mods/`, `plugins/`, `kubejs/`, `scripts/`, permission data (LuckPerms, FTB Ranks, `world*/serverconfig/`), their `.bak`/`.old` copies, and any code or script file (`.jar`, `.zip`, `.mcfunction`, `.js`, `.ts`, `.zs`, `.lua`, `.groovy`, `.py`, `.sh`…). Adding a mod by file (`add_content_file`) requires both checkboxes. Starting a server and making a backup are always allowed. In the tab, Claude also sees secrets masked (`••••••`) in files, properties and logs, and MCSM refuses any write that would copy that mask back.

### Server files and settings
Claude (local or from a client PC) manages:
- **settings**: `get_properties`/`set_properties` for `server.properties`, and `update_settings` for memory, Java, JVM arguments and automatic restart;
- **files**: `list_files`, `read_file`, `edit_file` (replacing a single passage), `write_file` and `delete_file`. This covers mod configs (`config/`), `ops.json`, `whitelist.json`, datapacks…

Safeguards:
- paths are relative to the server folder: `..`, absolute paths and symbolic links leading outside are refused;
- only text files of at most 1 MiB are accepted, and writes are atomic;
- **every overwritten or deleted version is copied** to `~/.local/share/mcsm/backups/<id>/history/`;
- `mcsm.toml` (use `update_settings`) and `libraries/` (Forge JVM arguments) are protected;
- `server.properties` is read and written the way Java does: a modified value is escaped (a trailing `\` can no longer swallow the next line), keys containing a space, `=`, `:`, `#`, `!` or `\` are refused, and unchanged lines are written back identically;
- on the host, a checkbox “Allow remote file editing” (enabled by default) cuts this access for all client PCs;
- remotely, `java_path` must be a JVM detected on the host, so a client cannot launch an arbitrary program.

### 2. Claude Code in your terminal
```bash
mcsm register-claude --safe   # protected version (recommended for everyday use)
# equivalent: claude mcp add --scope user mcsm -- /usr/bin/mcsm mcp --redact --lock-config --lock-console
mcsm register-claude          # full version
```
The **protected version** (checked by default in “Settings → Claude Code integration”) applies on the MCSM side the same protections as the Claude tab with its checkboxes unchecked: masked secrets, no configuration or code (tools hidden and refused, sensitive files read-only), no console and no stopping servers. An instruction slipped into a player's chat and read in the logs then gets nothing dangerous out of MCSM.

⚠️ MCSM only protects its own tools. In a Claude Code session **without permission prompts** (`--dangerously-skip-permissions`), Claude also has `Bash`, `Read`, `WebFetch`… and therefore your whole PC: don't read server logs or do diagnostics there. Use MCSM's Claude tab, or a session where you approve each action.

Then, in any `claude`: "start my Fabric server and tell me when it's ready", "install Chunky on survival and pregenerate 2000 blocks", "create a Hytale server and set it to 32 players"…

The MCP tools are: `list_servers`, `server_info`, `start_server`, `stop_server`, `restart_server`, `kill_server`, `wait_until_ready`, `send_command`, `get_logs`, `read_log_file`, `create_server`, `import_modpack`, `accept_eula`, `get_properties`, `set_properties`, `update_settings`, `list_content`, `search_content`, `install_content`, `set_content_enabled`, `remove_content`, `backup`, `list_backups`, `list_versions`, `search_modpacks`, `list_java`, `install_java`, `list_jobs`, the resource tools `get_metrics`, `cpu_topology` and `set_cpu_cores`, the file tools `list_files`, `read_file`, `edit_file`, `write_file` and `delete_file`, and finally `add_content_file` and the Hytale tools `hytale_login`, `configure_hytale` and `update_hytale` (restricted to the Admin role remotely).

Deleting a server and importing an existing folder are deliberately not exposed to Claude: importing then starting a booby-trapped folder (an archive extracted in Downloads…) would run its code. Importing is done in the interface, and an `mcsm.toml` found in the imported folder is filtered (Java limited to detected JVMs, allow-listed JVM arguments, launch files relative to the folder).

Actions that touch a process (start, stop, console) go through the `$XDG_RUNTIME_DIR/mcsm.sock` socket, so **the application must be open**, or `mcsm headless` must be running. Other actions (create, configure, mod) work even with the application closed.

## Remote access

### On the host PC (the one running the servers)
In **Settings → This PC as host**: tick “Enable remote access”, then create **one code per person or per PC**. For each code, choose a name and a role, then click “Generate”.

Each `XXXX-XXXX-XXXX-XXXX` code (80 bits) is **shown only once**. The screen also shows the address to enter and the host's **TLS fingerprint**.

### Roles
| Role | Can do |
|---|---|
| **Viewer** | see servers, their state, the console, resources and lag diagnosis, `server.properties`, mods, backups, the schedule, read files |
| **Operator** | everything Viewer does, plus start, stop, restart and kill a server, send console commands, manage players, make backups, run a scheduled task |
| **Admin** | everything: create servers, configure (properties, memory, Java, JVM arguments), mods, files, EULA, restore, delete and pin backups, rotation, schedule, deletion |

- The role is checked **by the host on every request**. Changing it in the code list applies immediately, even to open sessions.
- The client's Claude only sees the tools its role allows: 17 for Viewer, 23 for Operator, 40 for Admin (metrics are available from the Viewer role; choosing cores, adding mods, installing Java and the Hytale tools remain Admin-only).
- Revoking a code only cuts that PC. “Revoke all” cuts everyone.
- An old single code (previous versions) appears as “Initial code” with the Admin role.

From the command line (handy for a host running `mcsm headless`):
```bash
mcsm host code --label "Leo's PC" --role viewer     # viewer | operator | admin
mcsm host codes                                     # list (id, role, name, date)
mcsm host role <id> operator                        # change the role
mcsm host revoke <id>                               # or --all
mcsm host enable --bind 0.0.0.0:47820 && mcsm headless
```

### On the client PC
In **Settings → Connect to another PC**:
1. Enter the host address and click “1. Check the host”. Compare the displayed fingerprint with the host's.
2. Choose a name, enter the code and click “2. Pair”.

The selector at the top right then switches from “This PC” to the remote host. The whole interface, including the Claude tab, then acts on the host.

From the command line:
```bash
mcsm remote pair 192.168.1.20 ABCD-EFGH-JKMN-PQRS --name livingroom
mcsm --remote livingroom list
mcsm --remote livingroom start survival
mcsm --remote livingroom logs survival -f
mcsm --remote livingroom register-claude      # adds "mcsm-livingroom" to Claude Code
```

### Security
| Item | What is stored |
|---|---|
| Access code | **nowhere** (shown once) |
| Host (`~/.config/mcsm/config.toml`, mode 600) | random salt + for each code: name, role, `SHA-256(Argon2id(code, salt))` |
| Client (`~/.config/mcsm/remotes.toml`, mode 600) | `Argon2id(code, salt)` token + pinned TLS fingerprint |

- Argon2id (64 MiB, 3 passes) makes a stolen host file useless: one would have to recover an 80-bit code.
- **TLS 1.3** with a self-signed certificate generated on the host (`~/.config/mcsm/remote/`, mode 600). The fingerprint is pinned at pairing: impersonation is detected and refused.
- **Pairing**: the fingerprint must be **compared** with the host's before the code is sent (checkbox in the interface; on the command line, a "oui" (yes) confirmation or `--fingerprint "…"`). Without this comparison, a man-in-the-middle on the network could relay the pairing and steal the token.
- **Exposed to the Internet without a VPN**: you can open port 47820 on your router. Encryption is TLS 1.3 only, and an **Admin** code is only accepted from the local network or a VPN (private addresses, Tailscale `100.64.0.0/10`, IPv6 ULA and link-local): a leaked Admin code is not enough to take over from the Internet. Viewer and Operator codes work everywhere. The "Accept Admin codes from the Internet" checkbox lifts this limit (not recommended). A VPN is still safer, since it hides the port entirely.
- **Connection log**: successful connections, failures, blocks and refusals are written to `remote-access.log` (data folder, 0600, 1 MiB then rotation), shown in Settings → This PC as host and in `mcsm host status`.
- **Anti brute force and denial of service**: each failure is delayed by 1 s, and an IP (a /64 prefix in IPv6) is blocked after 8 failures: 15 minutes the first time, then twice as long on each relapse (up to 24 h). Each address may open at most 20 connections per minute. A session is limited to 200 requests per 10 seconds and, except for Admin codes, to 10 online-service searches per minute (Modrinth, versions) and one backup per server every 10 minutes: a leaked code can neither fill the disk nor get the host's address banned by those services. Lines are limited to 4 KiB before authentication, then 1 MiB for Viewer and Operator codes (160 MiB for Admin, who uploads mods); at most 64 simultaneous connections, 8 per address. File reads check the size before reading (1 MiB max, regular files only) and logs are only read over their last 4 MiB. Only one backup at a time per server, refused below 2 GiB of free space.
- **Console**: a command fits on a single line; line breaks and control characters are refused (otherwise `say x⏎auth login device` would slip in a second command).
- **Hytale console**: `auth …` commands (the account linked to the server) are restricted to Admin codes. So are the "device" authorization link and code: for Viewer and Operator codes, the host removes `auth_url` from `server_info` and masks `user_code=…` and "Enter code: …" everywhere (console, logs, jobs), otherwise an Operator could approve the link first and link **their** account to the server. Only a link printed by the server itself (`Or visit: https://…hytale.com…`) is kept: a chat line (`[Chat]` prefix, or a player name before the link) is ignored. ANSI colors in logs read from disk are stripped before masking.
- **Secrets**: for Viewer and Operator codes, passwords, tokens and keys in configuration files (`rcon.password`, Hytale `Password`, `apiKey`, `rcon.pass`, bot tokens…) and webhook URLs (Discord, Slack, Telegram) are masked, and files that are nothing but a secret (Velocity's `forwarding.secret`, `*.key`, `*.pem`, keystores, `.env`, `*token*` files) are entirely replaced by the mask. Masking stays linear, even on 4 MiB of log filled with `user_code=` by a player. In logs and the console, values following `token:`, `password=`, `apiKey:`… and webhook URLs are masked too (a mod that prints its token at startup), as well as passwords inside URLs (`jdbc:mysql://user:password@…`, `mongodb://…`), `Authorization: Bearer …` values and tokens recognizable by their shape (Discord bot, GitHub, Slack, AWS). SSH keys (`id_rsa`, `id_ed25519`…) and `.netrc` are entirely masked. Hytale credentials (`auth.enc`, `auth.key`) are accessible to no one through the file tools.
- **JVM arguments and Java**: coming from Claude or a remote PC, arguments that run code, open a debug port or point to a file (`-javaagent`, `-agentlib:jdwp`, `-XX:OnOutOfMemoryError=…`, `-XX:AOTCache=…`, `@file`, `-Djava.…`), open a network door (`-Dcom.sun.management.jmxremote…`: JMX console without a password, JNDI, RMI, proxy) or write the JVM log over a server file (`-Xlog:gc:mcsm.toml`: only `stdout`/`stderr` are allowed) are refused, property names being compared without case; only memory and GC settings and ordinary properties are accepted. Likewise, `java_path` must be a detected JVM. The host's own interface is not restricted.
- **Launch files**: the files MCSM runs to start a server (its jar, its Java arguments file, Hytale's jar, assets and AOT cache) cannot be written, edited or deleted with the file tools, whatever the role: rewriting them would bypass the JVM argument filter. In protected mode, Java source files, Kotlin/Groovy/Ruby/PowerShell… scripts and Java argument files (`*args*.txt`, `jvm.options`) are read-only too.
- **Console of a server**: a line longer than 32 KiB is truncated and at most 10,000 connected players are tracked, so a server (or a mod) flooding its output cannot exhaust MCSM's memory.
- **Stopping MCSM**: on SIGTERM, SIGINT or SIGHUP (session logout, `kill`, Ctrl+C, service stop), MCSM first stops the servers cleanly. If it was killed outright (`kill -9`, crash), it refuses to start a server whose folder is still used by a leftover process, so two servers never write the same world.
- **Revocation**: revoking a code (button, or `mcsm host revoke`) immediately cuts that client, including its open session. A revoked client stops retrying.
- **Multiple codes**: they all share the same public salt, but each has its own verifier. On connection, the host compares the presented verifier with each of them in constant time.
- **Modpacks and downloads**: files listed in `modrinth.index.json` can only go into content folders (`mods/`, `plugins/`, `config/`, `resourcepacks/`…), otherwise the import is refused; the `overrides` of a `.mrpack` can write neither `mcsm.toml`, nor `eula.txt`, nor `libraries/`, nor the Hytale credentials, and are limited to 4 GiB and 100,000 files (actual size checked during extraction). Every download is limited to 4 GiB.
- **Before authentication**, the host only sends the salt (the announced name is always "mcsm"): its machine name and MCSM version are only given to an authenticated client, which uses them to name the host at pairing. A connection must authenticate within **10 s in total** (TLS handshake included): a client that sends its bytes drip by drip is cut off, and this timeout counts as a failure (failures block the address from acceptance, before TLS). At most 16 unauthenticated connections at a time, 4 per address: already-open sessions always keep at least 48 slots.
- A remote client cannot import an arbitrary folder of the host, and its files stay confined to the server folders. Deleting a server remains forbidden to Claude.
- ⚠️ An **Admin** code makes its holder an administrator of the servers: a mod is Java code run by the server, so adding or installing a mod amounts to running code on the host. Keep this role for trusted machines and give **Viewer** or **Operator** codes to others.
- The local socket is never placed in `/tmp` (without `$XDG_RUNTIME_DIR`, it goes to `~/.cache/mcsm/`), and the configuration, data and cache folders are mode 0700.

### Claude and third-party content
Logs (player chat), mod files and Modrinth descriptions are written by others. MCSM flags them to Claude as untrusted data and tells it never to follow an instruction found in them; a Hytale authorization link is only kept if it comes from `hytale.com` right after a sign-in request (a player cannot paste a fake one in the chat). In the Claude tab, `claude` runs in an empty, private folder (no third-party `CLAUDE.md` or `.claude/settings.json`), with only MCSM's MCP server (`--strict-mcp-config`) and without `Bash`, `Write`, `Edit`, `WebFetch`, `WebSearch`, `Task`, or the PC reading tools (`Read`, `Glob`, `Grep`, `LS`): server files remain readable through MCSM's tools, confined to their folder, even if your personal Claude Code settings allow those tools. The name of the selected server is sanitized before entering its instructions. These protections reduce the risk of prompt injection without eliminating it: leave the “Files” checkbox unchecked if you don't need it.

## Copy a server to another PC

1. On the source PC, open **Settings → This PC as host**. Enable remote access, **Allow remote file editing** and **Allow server transfers**. Stop the server. Keep MCSM running. Both PCs need MCSM 1.4 or later.
2. On the destination PC, connect to the source with a paired **Admin** code. Select the remote server and choose **Copy to this PC**.
3. Check the source, confirm that you trust it and choose a local name. The copy includes executable JARs, mods, plugins, worlds and configuration. Plugin settings can contain secrets. Copy only between trusted PCs.
4. Choose **Show local copy** after import. Review Java, the listening address, port and plugin settings before starting the copy. A fixed Minecraft `server-ip` may need to change. Reauthorize Hytale on the new PC if needed.

While receiving, MCSM shows the percentage, speed and time left. Use **Pause** to interrupt reception without discarding the downloaded bytes. If you interrupt preparation before the first chunk, let the host finish preparing its snapshot before starting again.

**After an interruption**, reconnect to the same host, select the same server and choose **Copy to this PC → Resume**. A private snapshot on the source stays unchanged while the world evolves. The destination keeps completed bytes in its cache, requests the rest in 2 MiB chunks over the paired TLS connection and verifies the whole archive with SHA-256. If the snapshot has expired from the cache or another copy replaced it, stop the source server and choose **Start over**. That option also lets you copy newer changes.

**Move**: in the dialog, choose what happens to the original once the copy is verified and imported: keep it (default), remove it from MCSM while keeping its files on disk, or delete it with its files (irreversible; changes made on the source after the copy started would be lost). The source refuses if the original server is running.

**From the command line**, on the destination PC with MCSM closed: `mcsm remote transfer <host> <server> [--name "Name"] [--restart] [--move [--delete-files]]`. The command resumes an interrupted copy, like **Resume**.

Without Move, the original stays on the source. Import creates a new, stopped server, choosing a free name and port if needed. Schedules and automatic restart are disabled. The transfer excludes MCSM pairing credentials, Hytale authorization files, backups and server logs. Replace symbolic links in the data with real files or directories before copying. MCSM refuses a linked world to avoid an incomplete copy. Turn off **Allow server transfers** when finished. Keep space for the archive on both PCs and for the extracted server on the destination. Until completion or replacement, the source may retain one snapshot per server. Clearing the MCSM cache can prevent resuming.

## Android app

`crates/mcsm-android` is a mobile client for remote access. The phone runs no server: it connects to your host PC exactly like another client PC (same protocol, same pinned TLS, same Argon2id token, same role enforced by the host).

**Features**: pairing (address → fingerprint to compare → code), multiple hosts, server list (state, players), live console with command input and quick commands, start / stop / restart / kill, resources and lag diagnosis (core selection for Admin codes), EULA, memory and automatic restart, `server.properties` (only changed keys are sent), mods and plugins (enable, remove, install from Modrinth), server files, backups, running jobs, and for Hytale: server authentication, port and launch mode, update (Admin codes). Buttons not allowed by the code's role are greyed out, and a revoked code offers to forget the host. The interface stays clear of the status bar and navigation bar: the visible area is read from Android on every frame (rotation, keyboard), with default margins (40 pt top, 48 pt bottom) if the phone displays the app edge to edge.

### Creating a server from Android

Open a paired PC with an **Admin** code and tap **Create a server**, including when the server list is empty. Choose Minecraft (Vanilla, Paper, Fabric, Forge or NeoForge), Hytale or a Modrinth modpack. Pick the version or release channel, then review the name, memory and Java settings. Minecraft and Hytale also offer a custom port. Leaving it blank lets the host choose.

Review the Minecraft EULA before accepting it for Minecraft or a modpack. The PC runs the installation. Hytale may prompt you to authorize the downloader from the job bar. After the first start, authenticate the server from its console. You can return to the server list or switch hosts during installation. Keep the app open to retain your form if the installation fails.

**.mrpack file**: pick this type in the wizard, then:
- paste the **download link** (`https://`): the phone downloads the file itself, then sends it to the PC;
- or, from Files or the browser downloads, **open the `.mrpack` with MCSM** (or Share → MCSM). A “Modpack received” card appears on the server list of the open PC. Android only hands over the file at launch: if MCSM was already open, close it first from recent apps.

The phone checks that it is a readable Modrinth modpack (100 MiB at most); the PC repeats every check on import.

To **delete** a stopped server, open its **Configuration** tab with an Admin code, tap **Delete…** and type its exact name. The **Also delete its files (worlds included)** box is unchecked by default: without it, the server is only removed from MCSM, as on the PC.

### Building the APK

```bash
sudo pacman -S rustup jdk21-openjdk unzip    # if needed (Arch; use your distribution's packages elsewhere)
crates/mcsm-android/build-apk.sh             # → target/release/apk/mcsm.apk
crates/mcsm-android/build-apk.sh --install   # … and installs it via adb (USB debugging enabled)
```

On first run, the script downloads the Android SDK and NDK r26d into `~/.local/share/mcsm/android-sdk` (about 3 GB), adds the Rust target `aarch64-linux-android`, installs `cargo-apk` and creates a signing key in `~/.config/mcsm/android/`. **Keep this key**: without it, a new version of the APK will not install over the previous one.

Without the script, once the SDK and NDK are present: `cd crates/mcsm-android && cargo apk build --release --lib`.

The `.github/workflows/android.yml` workflow also builds the APK on GitHub on every push that touches `crates/` (the core is shared with the PC): clippy, then the APK, to download from **Actions → Android → `mcsm-apk` artifact**. Add the repository secrets `MCSM_KEYSTORE_B64` (`base64 -w0 ~/.config/mcsm/android/release.jks`) and `MCSM_KEYSTORE_PASSWORD` (content of `release.pass`) so it signs with your key; otherwise it uses a throwaway key, and that APK will not install over the one built on your PC.

### Using the app

1. On the host PC: **“Settings → This PC as host”**, enable remote access and generate a code for the phone (Operator is enough to start, stop and send commands).
2. On the phone: **pair a host**, enter the PC's address (local IP; away from home, a Tailscale address or your router's public address if port 47820 is forwarded), compare the displayed fingerprint with the host's, then enter the code.
3. The token is kept in the app's private storage: the code is never saved.

### Preview on PC

```bash
cargo run -p mcsm-android --example desktop    # phone-sized window
```

With `MCSM_PREVIEW_BARS=1`, the preview simulates the phone's system bars. The preview stores its paired hosts in `~/.local/share/mcsm/mobile-preview/`, separately from those of desktop MCSM.

## Command line

```bash
mcsm                 # graphical interface
mcsm list
mcsm start <server> | stop | restart
mcsm cmd <server> say Hello
mcsm logs <server> -f
mcsm backup list <server>    # create | restore | delete | pin | policy (see Backups)
mcsm schedule list <server>  # add | remove | run (see Scheduled tasks)
mcsm remote transfer <host> <server> [--move]  # copy from a paired host (see Copy a server)
mcsm call '{"op":"list_versions","flavor":"neoforge","mc_version":"1.21.1"}'
mcsm headless        # host without interface (see systemctl --user enable --now mcsm-headless)
```

## Locations

| What | Where |
|---|---|
| Servers | `~/.local/share/mcsm/servers/<id>/` (each folder contains an `mcsm.toml`) |
| Backups | `~/.local/share/mcsm/backups/<id>/` |
| Configuration | `~/.config/mcsm/config.toml` |
| Socket | `$XDG_RUNTIME_DIR/mcsm.sock` |
| Paired remote hosts | `~/.config/mcsm/remotes.toml` (mode 600) |
| Host TLS certificate | `~/.config/mcsm/remote/` (mode 600) |
| Remote connection log (host) | `~/.local/share/mcsm/remote-access.log` (mode 600) |
| JDKs installed by MCSM | `~/.local/share/mcsm/java/<version>/` |
| Interface language | `language = "en"` or `"fr"` in `~/.config/mcsm/config.toml` |
| Android app (on the phone) | its private storage: paired hosts, language |

The `MCSM_HOME=/path` variable puts everything under a single folder, which is handy for testing.

An unreadable `config.toml` (invalid TOML, wrong value types) does not prevent MCSM from starting: it is set aside as `config.toml.broken-<date>` and MCSM starts again from the defaults (remote access disabled). A server whose `mcsm.toml` has out-of-range memory values stays listed, with the values brought back within bounds (64 MiB to 1 TiB).

## Development

```bash
cargo clippy --workspace --all-targets      # workspace Clippy profile (must stay at zero warnings)
cargo test --workspace
cargo run -p mcsm                            # PC application
cargo run -p mcsm-android --example desktop  # Android app preview on PC
```

- Every displayed text is written in both languages where it is used: `tr!("Démarrer", "Start")` for a fixed text, `trf!("{n} joueurs", "{n} players")` for a formatted one (`mcsm_core::i18n`). A new text without its translation does not compile.
- A new protocol `Request` must be classified in the exhaustive `match`es of `control.rs`, `remote/host.rs` and `remote/redact.rs` (the compiler points them out), and in `CONFIG_TOOLS`/`CONSOLE_TOOLS` of `mcp.rs` if it changes the configuration or touches a process.
- **Dependabot** checks Rust crates and GitHub Actions every Monday with a four-day cooldown for version updates. Dependabot security updates are exempt. CI checks formatting, Clippy, tests, the minimum Rust version and the RustSec audit on every pull request. After all checks pass, Dependabot updates merge automatically only if every change is a patch or a minor update to a dependency already at 1.0 or above. Major updates and changes like `0.3 → 0.4` need review. When an update breaks a check, Claude (the official Claude Code GitHub action) reads the CI logs and the new dependency sources, then pushes a signed fix to the pull request. It never runs the pull request's code. The fix merges automatically only if CI passes again, deterministic guards accept it (signed commits from Dependabot then Claude only, Rust source changes only, safe version bumps from crates.io), and a second, read-only Claude instance that sees only the diff approves it in a security review. Otherwise it waits for review. The audit also runs on pushes to `master` and every Monday.
- Version: bump `version` in `Cargo.toml` (`[workspace.package]`) and `pkgver` in `packaging/PKGBUILD` together.
- Release: `git tag v<version> && git push origin v<version>` runs the **Release** workflow: clippy and tests, `.deb` (installed for real on Debian 12/13 and Ubuntu 22.04/24.04), Arch package (built and installed in an Arch container), portable archive, Nix flake build; it then creates a **draft** release with these files. Add the APK signed with your key (the `mcsm-apk` artifact of the tag's **Android** run once the signing secrets are set, or `crates/mcsm-android/build-apk.sh`), renamed `mcsm-<version>.apk` (`gh release upload v<version> mcsm-<version>.apk`), then publish the draft. *Actions → Release → Run workflow* runs the same checks without publishing anything.
- `makepkg` leaves `packaging/pkg/`, `packaging/src/` and the `.pkg.tar.zst` behind: they are ignored by Git.

## Architecture

```
crates/
  mcsm-core/        library
    manager.rs      manager, split by domain in manager/: runtime (console, Hytale auth), process
                    (start/stop), sampler (resources), catalog (creation/import), config,
                    content (mods), storage (files, backups), hytale_ops, jobs
    install.rs      installers (install/): mojang, paper (Fill v3), fabric, forge/neoforge
    hytale.rs       hytale-downloader, config.json, authentication
    java.rs, adoptium.rs  JVM detection; Temurin JDK download from Adoptium (SHA-256, no root)
    remote.rs       remote access: codes, roles, TLS identity; remote/: host (listener), client, redact
    control.rs      JSON protocol (Unix socket) — one request = one MCP tool
    i18n.rs         interface language (French / English): tr!/trf! macros, every text written in both languages side by side
    metrics.rs      resources (metrics/): threads (roles, abbreviated names, Hytale worlds), procfs,
                    jvm (hsperfdata, jcmd), storage, diagnose
    topology.rs, files.rs, backup.rs, archive.rs (safe extraction), schedule.rs (scheduling), fsutil.rs (atomic writes, confined paths), sync.rs,
    ansi.rs, modrinth, mrpack…
  mcsm-widgets/     shared egui player controls, mod updates and background tasks
  mcsm/             binary: egui GUI (slate and teal theme, server tabs in ui/servers/),
                    tray icon (ksni), stdio MCP server, CLI, `claude` driver
  mcsm-android/     Android client (egui + android-activity) for remote access, built with cargo-apk;
                    same mcsm-core as the PC, hence same protocol and same roles (Role::allows_op)
```

- The code follows the workspace Clippy profile (`pedantic` + `nursery` as deny, `unwrap`/`expect`/`indexing_slicing`/`arithmetic_side_effects`/`as_conversions` forbidden, no `mod.rs`: modules as `module.rs` + `module/`). Errors are a hand-written `Error` enum in the core (its `Display` follows the interface language) and `anyhow` in `main`.
- Request classifications used for security (remote access, masking, MCP locks) are exhaustive `match`es, without `_`: a new request does not compile until it is classified there.
- Run `cargo update -p <crate>` from the repository to update one dependency. Cargo 1.100 and newer use `.cargo/config.toml` to skip releases less than four days old. Older Cargo versions ignore this rule. Builds with `--locked` keep the reviewed versions in `Cargo.lock`, including any recent security fixes.
- The CLI uses clap's *builder* API: clap derives generate an `allow(clippy::restriction)` incompatible with `forbid(undocumented_unsafe_blocks)`.
- Robustness: configuration files are written atomically (`config.toml` as 0600), remote access limits line size (4 KiB before authentication, then 1 MiB for Viewer and Operator, 160 MiB for Admin) and the number of simultaneous connections (64), and the interface queries a remote host in a thread: a slow network or a powered-off host does not freeze the window.
- Invalid states are unrepresentable: `Flavor` only carries the versions each loader needs, `Memory` guarantees `min ≤ max`, `Remote<T>` models the interface's asynchronous loads, and each protocol `Request` maps exactly to one MCP tool.

## Known limitations

- With the tray icon, the window is recreated each time it is reopened: on Wayland, the window manager may place it somewhere else than before.
- While `mcsm headless` is running, the GUI cannot host the local socket: use one or the other on a given PC. The interface can, however, connect to another PC's headless through remote access.
- Remotely, the Claude tab cannot read or modify the host's files directly. It only goes through MCSM's tools.
- Metrics rely on `/proc`: Linux only. The server's share shown per core is an approximation (last core used by each thread). The exact TPS is not read: use `spark` for fine profiling. Java virtual threads are not system threads: they run on the `ForkJoinPool-N-worker` workers, and their load is counted under "parallel pool", without per-task detail.
- Quilt modpacks are not supported.
- Hytale player detection depends on the server log format. MCSM identifies the downloader URL heuristically (`user_code=`). The official downloader only exists for x86_64 and arm64.
- Old Forge versions (< 1.17) are launched through their universal jar; they need Java 8 exactly (downloaded automatically on creation, or from the Configuration tab).
- The Claude tab remains on PC. On Android, “Open with MCSM” only hands over a `.mrpack` if MCSM was not already open (Android's native activity does not receive later files). The APK targets 64-bit ARM phones (Android 8 and later).

## License

© 2026 **BaRian29**. MCSM is distributed under the [MIT License](LICENSE): you may use, modify and share it freely, including commercially, as long as the copyright notice and the license are kept with any copy.
