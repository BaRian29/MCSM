# Bug fixes

For every bug fix in this workspace, keep a regression test with the fix.

1. Before changing production code, add or extend a test that reproduces the bug and asserts the intended observable behavior.
2. Run the test against the unfixed code. Confirm the assertion fails because of the reported bug. If it passes or fails for another reason, correct the reproduction first.
3. Fix the bug and rerun the same test with the same expectation. Confirm it passes, then run `cargo test --workspace --locked`.
4. In the change summary, name the regression test and describe the failure before the fix and the passing result afterward.

# Working on MCSM without rereading it

The workspace is about 48,000 lines. Don't read whole files to get oriented.

- Start from [docs/code-map.md](docs/code-map.md): one line per file with its purpose. Then
  `grep -n` for the function or type you need and read only that range (`sed -n 'A,Bp'`).
- Tests live next to the code (`mod tests`, or `<module>/tests.rs`). Run only the tests you
  touch while working (`cargo test -p mcsm-core --locked -- <name>`), and the whole suite
  once at the end.

## Crates

- `mcsm-core`: everything that isn't drawing. `manager/` owns servers (start/stop in
  `process.rs`, backups in `storage.rs`, mods in `content.rs`, schedule in `scheduler.rs`,
  transfers in `migration.rs`). Game specifics live in `horizon.rs`, `hytale.rs` and
  `install/`.
- `mcsm`: the PC app (egui `ui/`), the CLI (`cli.rs`, `main.rs`), the MCP server for Claude
  (`mcp.rs`) and `target.rs` (local manager or remote host).
- `mcsm-widgets`: tabs shared by the PC and the phone (Files, Players, mod updates).
- `mcsm-android`: the phone client. It only talks to a host through the remote protocol.

## Adding an operation the clients can call

1. `control.rs`: add a `Request` variant and its arm in `handle`.
2. `remote.rs`: list the op name in `VIEW_OPS` or `OPERATE_OPS` (anything else is Admin
   only); add a `FEATURES` entry if older hosts lack it, so clients can hide the button.
3. `remote/host.rs` (`refused_remotely`) and `remote/redact.rs` if the op touches secrets,
   code, files or settings that limited codes must not see.
4. `mcp.rs` if Claude should have it (and its locks: `--lock-config`, `--lock-files`…).
5. Clients: `mcsm/src/target.rs` and `ui/`, `mcsm-android/src/`, or a shared widget.
6. Both READMEs (`README.md`, `README.fr.md`).
7. If the command line changes: `docs/cli.md` and `docs/cli.fr.md`.

## Conventions

- User-facing text is bilingual: `tr!("français", "English")`, or `trf!` with arguments.
  Code comments are in French.
- Clippy is pedantic, with `too_many_lines` at 100: split long functions rather than
  silencing the lint.
- Before a commit: `cargo fmt --all`, `cargo clippy --workspace --all-targets --locked -- -D warnings`
  and `cargo test --workspace --locked`.
