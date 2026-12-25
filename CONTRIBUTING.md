# Contributing to wingspan

Bug reports, ideas and pull requests are welcome.

- **A bug:** [report it](https://github.com/isarns/wingspan/issues/new?template=bug_report.yml) with your Windows build (`winver`), your wingspan version and the lines of the log around the moment it went wrong. The log holds file paths with your Windows user name in them: read it before you post it.
- **An idea:** [suggest it](https://github.com/isarns/wingspan/issues/new?template=feature_request.yml) and say what a Mac does in that spot. wingspan copies the Mac, so that settles most questions.
- **A security problem:** see [SECURITY.md](SECURITY.md), not a public issue.

Everyone here follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## Build it

wingspan is written in Rust. [`rust-toolchain.toml`](rust-toolchain.toml) pins the toolchain and the target `x86_64-pc-windows-msvc`; rustup installs them. The developer tasks are in [`Taskfile.yml`](Taskfile.yml) ([Task](https://taskfile.dev)); `task` lists them.

| Task | What it does |
|---|---|
| `task build` | Builds the release `wingspan.exe` into `target\x86_64-pc-windows-msvc\release\` (on Windows). |
| `task verify` | Every local check before pushing: `fmt:check`, `lint`, `test`, `check`, `build`. |
| `task fmt`, `task fmt:check` | Formats the code, or checks that it is formatted. |
| `task lint` | Clippy on the Windows target; any warning fails. |
| `task test` | The unit tests, on any system. |
| `task check` | Type-checks the code and the tests for the Windows target. |
| `task lint:actions` | actionlint and zizmor on the workflows. |
| `task site` | Builds the website and serves it for a preview. |
| `task hooks` | Installs the git hooks. |
| `task release:check -- vX.Y.Z` | Checks a published release the way wingspan checks an update. |

On macOS or Linux you can cross-compile with [cargo-xwin](https://github.com/rust-cross/cargo-xwin) and LLVM: `cargo xwin build --release --locked --target x86_64-pc-windows-msvc`.

The git hooks ([pre-commit](https://pre-commit.com)) check whitespace, YAML and TOML, the workflows (actionlint, zizmor) and the formatting on every commit, and run Clippy and the unit tests on every push.

## Send a pull request

1. Run `task hooks` once, and `task verify` before you push.
2. Title it as a [Conventional Commit](https://www.conventionalcommits.org), such as `fix(spaces): …` or `docs: …`.
3. If the change can be seen, add a screenshot or a short clip.
4. If wingspan behaves differently afterwards, change the [docs](site/docs) in the same pull request, and add a line under **Unreleased** in the [changelog](CHANGELOG.md).

[`docs/PRD.md`](docs/PRD.md) says what wingspan should do and why.

## End-to-end tests

`tests/e2e/` holds a driver that runs the real `wingspan.exe` on Windows, opens its own test windows, maximizes them, switches spaces and closes them as a user would, and checks which windows are hidden, where they are, and what the log and the journal say.

> [!WARNING]
> It creates and removes Windows desktops, restarts Explorer and writes your `Run` registry value. Run it on a spare PC or in a virtual machine, never on the PC you work on.

```sh
cargo test --release --locked --target x86_64-pc-windows-msvc --no-run
```

builds it and prints its path (`Executable tests/e2e/main.rs (…\e2e-<hash>.exe)`). Run that exe with `--app <path to wingspan.exe>`:

- `--list` lists the scenarios; `--only <text>` runs those whose name contains it; `--repeat <n>` runs them n times.
- `--animation off|slide|mac` sets the animation for every scenario that does not set its own (default `off`).
- `--fresh-explorer` restarts Explorer before the first scenario and after any scenario that showed the Mac-style overlay; `--patience <n>` waits n times longer for each outcome, on a slow machine.
- The update scenarios need `--fixtures <folder>`, made by [`tests/update-fixtures.sh`](tests/update-fixtures.sh) (on macOS, with minisign and cargo-xwin). `elevated_window_is_left_alone` needs a scheduled task `ws-elevated` that runs `C:\ws\elevated.cmd` as administrator.
- The scenarios with `chrome` in their name need Google Chrome installed for all users.
- The scenarios with two screens, such as `two_screens_switch_alone`, need a second screen to the left of the main one.
- The `gate_` scenarios test Windows itself, not wingspan: whether its cloak hides each kind of window, what the taskbar, `Alt+Tab` and Task View do with a hidden one, and what a hung Explorer does with a call that was given up. They run only when `--only` names them (`--only gate_`).

It first empties its scratch folder, `%TEMP%\wingspan-e2e`, and stops if a file there is still in use. It prints `PASS <name>` or `FAIL <name>: <reason>` for each scenario, and its exit code is the number of failures.

## The website

`site/` holds the landing page (`index.html`) and the docs as Markdown (`site/docs/*.md`), which `site/build.mjs` turns into pages. `task site` builds it and serves it at `http://127.0.0.1:8000`. A push to `main` publishes it.
