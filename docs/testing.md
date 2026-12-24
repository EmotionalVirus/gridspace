# Testing

```
cargo test --workspace
```

runs the unit tests, and is what CI runs. The full check also drives the real program:

```
pip install psutil
powershell -ExecutionPolicy Bypass -File scripts\check.ps1          # about 3 minutes
powershell -ExecutionPolicy Bypass -File scripts\check.ps1 -Full    # also sends a few small live prompts
```

It needs `objdump` (part of MinGW-w64) and Claude Code signed in, with this folder trusted (start `claude` in it once and
accept), or `-LiveFolder` set to a folder it already trusts. `-Full` also needs Codex signed in with gridspace's
hooks, and spends a few Haiku and Codex prompts of your plan.

Every run uses its own config in `out\`, not yours. It does rewrite the hook files in `%LOCALAPPDATA%\gridspace` to
point at this build; your installed gridspace writes them back when it next starts.

The program runs on a private Windows desktop (`scripts/hidden_run.py`): nothing shows on your screen and no input
is taken over. Mouse and keyboard cannot be sent to it there, so the checks use the test-only flags below. Test real
typing, clicking and dragging by hand.

## Flags

Test-only flags (`--config`, `--cwd`, `--panes`, `--auto`, `--exec`, `--shot`, `--dump`,
`--inbox`, `--board`, `--add-card`, `--run-card`, `--quiet-toasts`, `--settings`,
`--settings-test`, `--find`, `--wheel`, `--theme`, `--sidebar-folded`, `--drop`; `{shift-enter}` in `--exec` text types Shift+Enter's keys) are
listed at the top of `src/main.rs`. The dump (`--dump`) has a `usage: pane N | cost ... | in
... | out ... | ctx ...` line per pane with usage and a `plan: 5h X% | week Y%` line, with
the title bar, top bar and tooltip text as drawn, a `mode: pane N | alt screen | mouse
| sgr` line per pane (what the app in it switched on), a `look: theme ... | sidebar ... | text
size ...` line, a `dropped: pane N <- path` line per dropped file and a `toast: pane N |
title | "body"` line per pane (the notification it would show). `scripts/hidden_run.py` runs the app
on a hidden desktop and samples memory/CPU (`GRIDSPACE_CPU_WINDOW=a,b` prints CPU use between
those seconds); `scripts/perf_run.ps1` is the render-cost benchmark.
