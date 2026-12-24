"""Write a gridspace config for test runs:
    python scripts/test_config.py OUT.json [panes] [extra claude flags] [folder] [codex prompt]
Uses Haiku so a test prompt costs next to nothing. The folder is this repository
unless given; a Codex prompt goes on the Codex preset's command line."""
import json
import os
import sys

out = sys.argv[1]
panes = int(sys.argv[2]) if len(sys.argv) > 2 else 2
extra = (" " + sys.argv[3]) if len(sys.argv) > 3 else ""
root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
folder = sys.argv[4] if len(sys.argv) > 4 else root
codex = "codex --yolo --no-daemon" + (" '%s'" % sys.argv[5] if len(sys.argv) > 5 else "")
config = {
    "font_size": 14,
    "flash_taskbar": False,
    "presets": [
        {"name": "Haiku", "command": "claude --model haiku" + extra + " --remote-control"},
        {"name": "Codex", "command": codex},
    ],
    "remote_control": True,
    "workspaces": [{"name": "gridspace", "folder": folder, "auto_launch": "Haiku", "panes": panes}],
}
with open(out, "w", encoding="utf-8") as f:
    json.dump(config, f, indent=2)
print(out)
