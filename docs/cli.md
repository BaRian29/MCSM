# MCSM on the command line

🇬🇧 **English** · 🇫🇷 [Français](cli.fr.md) · [Back to the README](../README.md)

The `mcsm` command drives the servers from a terminal, a script or an SSH session, on this PC or on a remote host. The built-in help details every command: `mcsm --help`, `mcsm backup --help`, `mcsm backup restore --help`…

## Contents

- [The basics](#the-basics)
- [What needs MCSM open](#what-needs-mcsm-open)
- [Server without a screen](#server-without-a-screen)
- [Start, stop, console](#start-stop-console)
- [Backups](#backups)
- [Scheduled tasks](#scheduled-tasks)
- [Worlds](#worlds)
- [Duplicate a server](#duplicate-a-server)
- [Crashes](#crashes)
- [Action log](#action-log)
- [Open this PC to remote access](#open-this-pc-to-remote-access)
- [Drive a remote host](#drive-a-remote-host)
- [Claude Code](#claude-code)
- [Everything else: `mcsm call`](#everything-else-mcsm-call)
- [Scripts](#scripts)
- [Troubleshooting](#troubleshooting)

## The basics

```bash
mcsm                          # open the graphical interface (same as `mcsm gui`)
mcsm list                     # servers: id, state, type, version, players, folder
mcsm start survival
mcsm logs survival -f         # follow the console, Ctrl+C to leave
mcsm cmd survival say Hello
mcsm backup create survival
mcsm stop survival
```

- `<server>` is the id (first column of `mcsm list`) or the name, in quotes if it contains a space: `mcsm start "Survival test"`.
- The language is the one chosen in MCSM, or the system's.
- `mcsm --version` prints the installed version.

## What needs MCSM open

The open application (or `mcsm headless`) is what runs the servers. The command line passes requests to it.

| Commands | MCSM closed |
|---|---|
| `start`, `stop`, `restart`, `cmd`, `logs`, `schedule run` | refused |
| `remote transfer` | **requires** MCSM to be closed on this PC |
| all the others | work |

Scheduled tasks only run while the application or `mcsm headless` is running.

## Server without a screen

`mcsm headless` hosts the servers, the schedule and remote access without a window. The packages install a systemd user service:

```bash
systemctl --user enable --now mcsm-headless   # start now and at every login
sudo loginctl enable-linger "$USER"           # start with the PC, without logging in
systemctl --user status mcsm-headless
journalctl --user -u mcsm-headless -f         # MCSM's messages
systemctl --user restart mcsm-headless        # after a change to remote access
```

- When stopped (Ctrl+C, `systemctl --user stop`), MCSM first shuts the servers down cleanly.
- Run either the application or `mcsm headless` on a PC, not both.
- Starting `mcsm headless` does not start the servers: use `mcsm start` or a `--start` scheduled task.

## Start, stop, console

| Command | Effect |
|---|---|
| `mcsm list` | list the servers |
| `mcsm start <server>` | start, without waiting for loading to finish |
| `mcsm stop <server>` | ask for a clean stop, without waiting for it to finish |
| `mcsm restart <server>` | stop, wait, then start again |
| `mcsm cmd <server> <command…>` | send a console command and print the answer |
| `mcsm logs <server>` | print at most the last 500 console lines |
| `mcsm logs <server> -f` | same, then keep following |

- `mcsm cmd` needs no quotes: `mcsm cmd survival whitelist add Steve`. Add them if the command has shell characters (`!`, `*`, `$`, `;`…): `mcsm cmd survival 'say Well done!'`.
- To wait until the server is ready, see [Scripts](#scripts).

## Backups

```bash
mcsm backup create survival
mcsm backup list survival
mcsm backup restore survival survival-20261222-011740.zip           # the whole server
mcsm backup restore survival survival-20261222-011740.zip --world   # the world only
mcsm backup pin survival survival-20261222-011740.zip               # never deleted by rotation
mcsm backup pin survival survival-20261222-011740.zip --off         # unpin it
mcsm backup delete survival survival-20261222-011740.zip
mcsm backup policy survival --keep 10 --on-stop true
```

- `create` works whether the server is running or not. `restore` needs a stopped server.
- `restore` first saves the current state in a `…-pre-restore.zip` file. Restoring that file undoes the operation.
- `policy`: `--keep` is the number of backups kept (0 = all), `--on-stop` backs up on every requested stop (`true` or `false`). An option you leave out keeps its setting.
- **`delete` is immediate, without confirmation.** A pinned backup is refused: unpin it first with `pin … --off`.

## Scheduled tasks

```bash
mcsm schedule add survival --at 04:00 --restart
mcsm schedule add survival --at 20:30 --days sat,sun --backup
mcsm schedule add survival --every 6 --command "say Remember to vote"
mcsm schedule list survival        # tasks, next runs, last 10 runs
mcsm schedule run survival t2      # run now, without warning the players
mcsm schedule remove survival t2
```

| Option of `add` | Value |
|---|---|
| When (exactly one) | `--at HH:MM`, or `--every N`: every N hours from midnight, 1 to 24 |
| Days, with `--at` | `--days mon,tue,wed,thu,fri,sat,sun`; left out = every day |
| What (exactly one) | `--restart`, `--stop`, `--start`, `--backup` or `--command "…"` |

Times are those of the PC hosting the server. A server has at most 20 tasks.

## Worlds

Minecraft Java servers only.

```bash
mcsm world list survival                                      # ● = active world
mcsm world new survival island --seed 42 --type flat --no-structures
mcsm world use survival world
mcsm world import survival ~/.minecraft/saves/MyWorld --name solo
mcsm world import survival ~/Downloads/map.zip
mcsm world export survival world ~/world.zip
mcsm world delete survival island
```

- `new`, `use` and `delete` need a stopped server.
- `new` makes the new world the active one. It is generated on the next start and only appears in `list` after that. The old world is kept.
- `--type`: `normal` (default), `flat`, `amplified` or `large-biomes`.
- `import` adds the world without activating it: pick it afterwards with `mcsm world use`.
- `export` writes a zip in singleplayer format.
- `delete` makes a full backup first and refuses the active world.

## Duplicate a server

```bash
mcsm duplicate survival "Survival test"
mcsm duplicate survival "Survival test" --fresh-world   # without the world: a new one is generated
```

The copy arrives stopped, on a free port, with its schedule off. The original can keep running.

## Crashes

```bash
mcsm crash survival            # likely cause and suggested fixes
mcsm crash survival --report   # raw crash report
```

## Action log

```bash
mcsm log                                  # last 50 actions, latest at the bottom
mcsm log --server survival --since 7d     # minutes (30m), hours (12h) or days (7d)
mcsm log --origin remote --limit 200
```

`--origin`: `local` (the application), `cli` (command line), `claude`, `schedule` or `remote` (remote access).

## Open this PC to remote access

Run these on the PC that hosts the servers. They always configure this PC: `--remote` has no effect on them.

```bash
mcsm host code --label "Phone" --role operator   # create a code and enable access
systemctl --user restart mcsm-headless           # or restart the application
mcsm host status                                 # address, TLS fingerprint, recent connections
```

| Command | Effect |
|---|---|
| `mcsm host code --label <name> --role <role>` | create a code, shown only once, and enable access |
| `mcsm host codes` | list the codes with their ids |
| `mcsm host role <id> <role>` | change a code's role |
| `mcsm host revoke <id>` or `--all` | revoke one code, or all |
| `mcsm host enable [--bind 0.0.0.0:47820]` | enable access, optionally with the listen address |
| `mcsm host disable` | turn access off |
| `mcsm host status` | show the settings and the last 10 connections |

- Roles: `viewer` (look), `operator` (also start, stop, console, back up) and `admin` (everything). `--role` is required (up to 1.6.0, a code created without `--role` was Admin). Details are in the [README](../README.md#roles).
- A code that is created, changed or revoked counts at once. The port, however, only opens when MCSM starts: after enabling access for the first time or changing `--bind`, restart the application or `mcsm-headless`.
- `disable` refuses connections at once; the port closes on the next start.
- Three permissions have no command: set them in **Settings → This PC as host**. Without an interface, stop `mcsm-headless`, edit `~/.config/mcsm/config.toml`, then start it again:

```toml
[remote]
allow_files = true            # edit files, import and export worlds remotely
allow_migration = false       # let another PC copy a server
admin_from_internet = false   # accept Admin codes from outside the local network and VPN
```

## Drive a remote host

```bash
mcsm remote pair 192.168.1.20 ABCD-EFGH-JKMN-PQRS --name livingroom
mcsm remote list
mcsm --remote livingroom list
mcsm --remote livingroom logs survival -f
mcsm --remote livingroom backup create survival
mcsm remote forget livingroom
```

- `pair` shows the host's TLS fingerprint. Compare it with the one from `mcsm host status` on the host before answering "yes". In a script, pass it with `--fingerprint "XXXX XXXX …"`.
- The port is 47820 unless the address gives one (`192.168.1.20:5000`).
- `--remote <host>` goes before or after the command. The host checks the code's role on every request.

| Lowest role | Remote commands |
|---|---|
| Viewer | `list`, `logs`, `backup list`, `schedule list`, `world list`, `crash` |
| Operator | `start`, `stop`, `restart`, `cmd`, `backup create`, `schedule run` |
| Admin | everything else, including `log` and `crash --report` |

### Copy a server to this PC

```bash
mcsm remote transfer livingroom survival --name "Survival"
```

- The server must be stopped on the host, and MCSM closed on this PC. The host must allow files and transfers, and the code must be Admin.
- After a cut, the same command resumes the copy. `--restart` starts over.
- `--move` then removes the original from MCSM on the host, keeping its files. **`--move --delete-files` also deletes its files, for good.**

## Claude Code

```bash
mcsm register-claude --safe                 # recommended
mcsm register-claude                        # full access
mcsm --remote livingroom register-claude    # for a remote host (adds "mcsm-livingroom")
```

This adds MCSM to Claude Code's MCP servers (`claude` must be installed). Claude Code then runs `mcsm mcp` by itself. Options of `mcsm mcp`, if you add it by hand:

| Option | Effect | In `--safe` |
|---|---|---|
| `--redact` | mask passwords and tokens | yes |
| `--lock-config` | refuse configuration, mod and code changes | yes |
| `--lock-console` | refuse console commands and stops | yes |
| `--lock-files` | refuse writing and deleting files | no |

## Everything else: `mcsm call`

`mcsm call` sends a JSON request and prints the answer as JSON. It reaches what has no command of its own.

```bash
# Create a server (accept_eula: you accept https://aka.ms/MinecraftEULA)
mcsm call '{"op":"list_versions","flavor":"paper"}'
mcsm call '{"op":"create_server","name":"Survival","mc_version":"1.21.1","flavor":{"type":"paper"},"memory_mb":4096,"accept_eula":true,"install_java":true}'

# Import an existing server folder
mcsm call '{"op":"import_existing","path":"/home/me/server","name":"Survival"}'

# Configure
mcsm call '{"op":"get_properties","server":"survival"}'
mcsm call '{"op":"set_properties","server":"survival","properties":{"motd":"Welcome","max-players":"10"}}'
mcsm call '{"op":"update_settings","server":"survival","max_memory_mb":4096,"auto_restart":true}'

# Mods and plugins (Modrinth)
mcsm call '{"op":"search_content","server":"survival","query":"lithium"}'
mcsm call '{"op":"install_content","server":"survival","project":"lithium"}'

# Players, resources, forced stop
mcsm call '{"op":"player_action","server":"survival","action":"whitelist_add","name":"Steve"}'
mcsm call '{"op":"get_metrics","server":"survival"}'
mcsm call '{"op":"kill_server","server":"survival"}'
```

- `flavor.type`: `vanilla`, `paper`, `fabric`, `forge`, `neoforge`, `hytale` or `horizon`. For the last two, `mc_version` is required but ignored: use `""`.
- `action`: `kick`, `ban`, `unban`, `op`, `deop`, `whitelist_add`, `whitelist_remove`, `whitelist_on` or `whitelist_off`.
- An unknown operation prints the list of all operations: `mcsm call '{"op":"?"}'`. Their fields are described in [`control.rs`](../crates/mcsm-core/src/control.rs) (`enum Request`). They may change between versions.
- **Nothing asks for confirmation.** `{"op":"delete_server","server":"…","delete_files":true}` erases the server and its files.

## Scripts

| Exit code | Meaning |
|---|---|
| 0 | request accepted |
| 1 | failure, with the message on standard error |
| 2 | malformed command |

Start and wait until the server is ready (`jq` must be installed):

```bash
mcsm start survival
state=$(mcsm call '{"op":"wait_until_ready","server":"survival","timeout_secs":300}' | jq -r .state)
[ "$state" = running ] || echo "Not ready: $state"
```

`wait_until_ready` waits 180 seconds by default and 900 at most. It exits with 0 even if the server crashed: the state is what counts (`stopped`, `starting`, `running`, `stopping` or `crashed`).

Stop, wait, then restore:

```bash
mcsm stop survival
while mcsm call '{"op":"server_info","server":"survival"}' | jq -e '.state.state == "stopping"' >/dev/null; do sleep 1; done
mcsm backup restore survival survival-20261222-011740.zip
```

To read data in a script, prefer `mcsm call`: the layout of `mcsm list` is meant for the screen.

`MCSM_HOME=/absolute/path mcsm …` uses a separate installation, with its own servers and settings. It is handy for trying things safely.

## Troubleshooting

| Message or symptom | What to do |
|---|---|
| "this action needs the MCSM application open" | open MCSM or run `mcsm headless` |
| "another MCSM instance is already listening" | MCSM is already running: use it, or quit it first |
| "stop "…" before restoring…" although it is stopped | a program is open in the server folder, often a terminal: `cd` elsewhere |
| "server not found" | check the id with `mcsm list` |
| the remote host does not answer | on the host: is MCSM open, restarted since access was enabled (`mcsm host status`), and port 47820 (TCP) open in the firewall? |
| "non-interactive terminal" when pairing | add `--fingerprint "…"` |
