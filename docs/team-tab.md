# Team tab (experimental)

An optional tab for agents that work together through files: Claude chats that lead a project and Codex jobs they
send. It shows who is working on what, the conversation and live steps of each job, the pictures and pages they
produced, and questions for you.

gridspace only **reads** this folder. Nothing in this repository writes it: you need your own scripts or hooks that
follow the format below. Put the folder's path in **Settings → Team folder** to show the tab. There is a small
example in `tests/fixtures/team`.

All JSON is UTF-8, and times are ISO 8601 UTC (`2026-12-14T03:04:05Z`). Unknown fields, missing optional fields and
half-written files are tolerated.

## projects.json

```json
[ { "id": "my-app", "name": "My app", "roots": ["C:\\code\\my-app", "C:\\code\\shared"] } ]
```

- `id`: short slug used everywhere else. `name`: what the tab shows.
- `roots`: path prefixes. A path belongs to the project whose root is the LONGEST case-insensitive string prefix of
  it (normalise `/` to `\`). Plain string prefix on purpose: `...\my-app` also matches `...\my-app-worktree\x`.
- No match → project `other` ("Other").

## agents/<session>.json — one per Claude chat that joined a project

```json
{ "kind": "claude", "session": "<CLAUDE_CODE_SESSION_ID>", "project": "my-app",
  "doing": "Adding the login page", "pane": 3, "gridspace_pipe": "\\\\.\\pipe\\gridspace-12345",
  "updated": "2026-12-14T03:04:05Z" }
```

- `session` is env `CLAUDE_CODE_SESSION_ID`, `pane` is `GRIDSPACE_PANE` and `gridspace_pipe` is `GRIDSPACE_PIPE`
  (leave both out outside gridspace).
- gridspace matches a chat to its pane by `session` (the hook events carry `session_id`); `pane` +
  `gridspace_pipe` are a fallback when it is the same gridspace process.
- Write to a temp name and rename, so gridspace never sees half a file.
- A chat is LIVE if its session is in an open pane, or `updated` is under 6 hours old. Others are "ended".
- Claude panes with no agents file show under "Not on a team yet" with their last prompt.

## jobs/<id>/ — one per Codex job

`meta.json` fields:

| field | meaning |
| --- | --- |
| `id`, `to` (`codex`), `kind` (`job`/`review`), `cwd`, `sandbox`, `created` | set at send |
| `project` | project id; without it, taken from `cwd` via projects.json |
| `lead` | Claude session id that sent it (or null) |
| `title` | one line for lists |
| `turn` | current/last turn number (1-based); files in `turn-<turn>\` |
| `state` | `new` → `running` → `ended` / `failed` / `died` |
| `status` | from the report's STATUS line: `done` / `blocked` / `question` / `no-status-line` / `error`, or `complete` once Claude has acted on the result |
| `session` | Codex thread id (for resume) |
| `pid`, `started`, `ended`, `exit` | current turn's process and times |
| `artifacts` | files to show, an array of `{ "path": "C:\\...\\render.png", "turn": 2 }` |

`thread.md`: the conversation. Starts with `# Job <id> (<kind>)` and a `cwd: … · sandbox: …` line; then one
section per message, `## <Who> · <time>` + blank line + body. `<Who>` starts with `Claude → Codex`,
`Codex → Claude` or `system`. A `## ` line starts a new message only when it is outside fenced code and the part before its last ` · `
starts with `Claude → Codex` or `Codex → Claude` or is exactly `system`; any other `## ` line (a heading in a brief or a report) is body text.

`turn-N\events.jsonl`: Codex's live stream (`codex exec --json`), one JSON object per line, appended while it works:

- `{"type":"thread.started","thread_id":"…"}`, `{"type":"turn.started"}`
- `{"type":"item.started"|"item.updated"|"item.completed","item":{"id":"…","type":"<item type>",…}}`
  - `agent_message` `{text}` · `reasoning` `{text}` · `command_execution` `{command, aggregated_output, exit_code, status}`
  - `file_change` `{changes:[{path, kind}], status}` · `mcp_tool_call` `{server, tool, status}` · `web_search` `{query}`
  - `todo_list` `{items:[{text, completed}]}` · `error` `{message}`
- `{"type":"turn.completed","usage":{input_tokens, cached_input_tokens, output_tokens, reasoning_output_tokens}}`
- `{"type":"turn.failed","error":{"message":"…"}}`, `{"type":"error","message":"…"}`

Read it incrementally (remember the byte offset; it only grows). A partial last line is not an error.

## projects/<project>/pages.jsonl — web pages of the project

```json
{"title":"My app status","url":"https://claude.ai/artifact/…","by":"claude","session":"…","updated":"2026-12-14T03:04:05Z"}
```

One line per page. The same `url` again is an update: the last line counts.

## inbox-<you>/<id>.json — questions for you

```json
{ "id": "20261214-030405-my-app", "project": "my-app", "from": "claude", "session": "…", "job": null,
  "question": "Keep the old login URL working, or drop it?",
  "asked": "2026-12-14T03:04:05Z", "answered": null }
```

- Any folder named `inbox-…` works, except `inbox-claude` and `inbox-codex`, which are for messages between agents.
- Set `answered` to a time once it is answered. Until then the question is in the Needs-you inbox and pops one
  notification; clicking it jumps to the asking chat's pane (matched by `session`, which may be `null`).
