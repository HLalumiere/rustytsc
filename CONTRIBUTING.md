# Contributing to rustytsc

Thanks for your interest. rustytsc is young (1.0 came out 2026-12-21), so the most useful help right now
is trying it on your own desktop and telling us what breaks.

## How this project is made

rustytsc's code is written by [Claude](https://claude.com/claude-code); the maintainer
decides what to build, tests it live against Windows hosts, and reviews every change.
The README's "A note on how this is made" says more. This shapes contributing in two ways:

- **Reports count as much as code.** A precise bug report with a log, from a desktop we
  haven't tested, is often worth more than a patch.
- **Pull requests are welcome**, written by hand or with any tool. They get the same review
  and tests either way. Please say in the description how you tested the change.

## Reporting a bug

Open an issue with the **Bug report** form. It asks for:
- your distribution, desktop and session type (Wayland or X11);
- your GPU;
- the remote computer's Windows version;
- how you installed rustytsc;
- a log.

It is tested on GNOME with an NVIDIA GPU and several monitors, and earlier on WSLg
(Windows' Linux GUI layer); the automated tests run in a sway without a screen. So reports
from KDE Plasma, sway, Hyprland and others, and from Intel and AMD GPUs, are especially
valuable.

Security problems go privately, not in issues: see [SECURITY.md](SECURITY.md).

## Asking or suggesting

Questions and ideas go to [Discussions](https://github.com/HLalumiere/rustytsc/discussions).
For a feature, check the wiki's [Roadmap](https://github.com/HLalumiere/rustytsc/wiki/Roadmap) first, then open a **Feature request**.

## Working on the code

The wiki's [Development](https://github.com/HLalumiere/rustytsc/wiki/Development) page covers the build (Ubuntu 24.04 or 26.04, natively or in WSL2):
`scripts/setup-wsl.sh` installs the dependencies, and `scripts/cargo.sh` runs cargo with
the target directory on the Linux file system. Before sending a change:

```sh
bash scripts/cargo.sh test --workspace
bash scripts/cargo.sh clippy --no-deps --workspace --all-targets -- -D warnings
```

Run both yourself: on a pull request GitHub only runs CodeQL, which looks for security
flaws. The full CI (both commands, `cargo audit`, the smoke tests and the packages) runs
once the change is merged into main, or when a maintainer starts it on a branch.

What helps a change go in:

- **One change per pull request**, in small commits that each build.
- **Tests:**
  - a unit test where the logic allows it;
  - a smoke test (`scripts/*-smoke.sh`) for what our own test servers can show;
  - for something only a live session shows, a case in `docs/LIVE-TESTS.md` (the live test
    suite, run against a real host) and in `docs/LIVE-TEST-GROUPS.md`.
- **Docs with the change.** The [wiki](https://github.com/HLalumiere/rustytsc/wiki) describes
  what works today, and the README gives the overview. A feature, switch or behaviour change
  says in its pull request what the wiki needs, since pull requests can't change the wiki.
  A new or changed setting in `crates/rdpfile/src/catalog.rs` also changes the wiki's
  option pages: `scripts/wiki-options.sh` rewrites their tables.
  `docs/STATUS.md` keeps what is left to do.
- **Match what's there:**
  - the UI follows the existing dialogs' conventions: tooltips, greyed rows that say why,
    undo buttons, spacing;
  - user-visible text is plain and short.
- **No WSLg-only paths.** One design for every desktop. Work around a compositor's quirk
  only with evidence that it is the compositor's.
- **Never commit:**
  - `.rdp` files with credentials;
  - real host names, addresses or accounts (use `*.example` names);
  - logs from your own machines.

## License

rustytsc is dual-licensed under MIT or Apache-2.0. Unless you say otherwise, a
contribution you submit is licensed the same way, as the README's License section states.
FreeRDP (`vendor/FreeRDP`) is a separate project under Apache-2.0.
