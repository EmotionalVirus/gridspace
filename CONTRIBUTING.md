# Contributing

Bug reports and pull requests are welcome. For a larger change, please open an issue first so we can agree on the
direction: gridspace aims to stay small and light.

- **Bugs**: say what you did, what happened and your Windows version. If gridspace closed by itself, add the last
  entry of `%LOCALAPPDATA%\gridspace\crash.log`. Check it, and any screenshot, for private paths or text first.
- **Security problems**: use *Report a vulnerability* on the repository's Security tab, not a public issue.
- **Before a pull request**: `cargo test --workspace` must pass. If you touched panes, hooks or drawing, also run
  `scripts\check.ps1` ([docs/testing.md](docs/testing.md)) and try the change by hand.
- **License**: your contribution is released under the project's [license](LICENSE), MIT with the Commons Clause.
- **Changes in `vendor/iced_term`**: mark them `gridspace patch` in the code and list them in `VENDORED.md`.
