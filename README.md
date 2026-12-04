# claude-task-monitor

**English** | [한국어](README.ko.md)

A lightweight Rust TUI that shows Claude Code's `/tasks` background work (Agent, Background Bash) **in real time from an external terminal**.
It is designed to sit in a narrow pane of a terminal multiplexer such as Herdr.

- **No** Claude Code configuration changes, hook installation, external API calls, or extra AI token usage.
- Logs (JSONL) and output files are opened **read-only**.
- Runs on `notify` (inotify) plus a single event loop, with no async runtime.

## Installation

Requires Rust (edition 2024, rustc 1.85 or later).

```sh
git clone <repo> claude-task-monitor
cd claude-task-monitor
cargo install --path .        # ~/.cargo/bin/claude-task-monitor
# or
cargo build --release         # target/release/claude-task-monitor
```

## Usage

```sh
claude-task-monitor                 # load tasks from the last 24 hours, then watch live
claude-task-monitor --since 2       # only the last 2 hours
claude-task-monitor --once          # print the current list as a table without the TUI and exit
```

### Options

| Option | Default | Description |
|---|---|---|
| `-c, --config-dir <DIR>` | `$CLAUDE_CONFIG_DIR` or `~/.claude` | Claude config directory. Reads `<DIR>/projects/**/*.jsonl` |
| `-t, --tmp-dir <DIR>` | `/tmp/claude-<uid>` | Root of task output files (`**/tasks/*.output`) |
| `-s, --since <HOURS>` | `24` | Initial lookback window. Older events/files are ignored |
| `--tick-ms <MS>` | `250` | Screen refresh interval |
| `--rescan-secs <S>` | `5` | File rescan interval (registers new files, compensates for missed watch events) |
| `--max-finished <N>` | `100` | Maximum number of finished tasks kept in memory |
| `--stale-mins <M>` | `60` | A task with no completion notification and no activity for this long becomes Unknown |
| `--keep-mins <M>` | `5` | Finished (or Unknown) tasks older than this are removed from the list and counters. Running tasks are kept. `0` means no limit |
| `--ascii` | | Use ASCII symbols (`*`, `#`, `-`, etc.) instead of `●`/`■`/`─` |
| `--once` | | Print a snapshot and exit (for scripting/debugging) |
| `-h, --help` / `-V, --version` | | Help / version |

## Screen

```
 CLAUDE TASK MONITOR                                     ● LIVE
 ALL PROJECTS · AUTO REFRESH                            4 files
────────────────────────────────────────────────────────────────
 RUN          DONE         FAIL        STOP         UNK
 1            5            1           1            1
────────────────────────────────────────────────────────────────
 ● RUN  BASH   demo                                       00:10
 Start dev server
 ✓ DONE AGENT  demo                                       09:56
 Analyze log structure
 ✗ FAIL BASH   demo                                       03:53
 npm test
────────────────────────────────────────────────────────────────
 SELECTED TASK
 Project: demo
 Model: -
 ID: blive0001 · session 22222222
 Output: ready on http://localhost:3000
────────────────────────────────────────────────────────────────
 ↑↓ Select | a Active | p Project | t Type
 Tab Session | Enter Detail | r Refresh | q Quit
```

- **Header**: title and watch status (`● LIVE` = inotify watching, `● POLL` = rescan only, `● ERR` = error; the error is shown at the bottom).
  The subtitle shows the current scope and filters (`PROJECT x · SESSION 1e461d7d · ACTIVE · BASH`).
- **Counters**: RUN/DONE/FAIL/STOP are always shown; KILL/UNK only when there is at least one.
  They count tasks within the project/session scope; the active-only (`a`) and type (`t`) filters do not affect them.
- **List**: two lines per task (status, type, project, elapsed / description). When a project is selected (`p`), the project name is omitted.
  Elapsed is `MM:SS`, `H:MM:SS` for an hour or more, `1d03h` for a day or more; for finished tasks it is the run time.
- **Selected task**: project, model, task ID and session; the last line shows the completion summary → the last line of the Bash output file → a status description, in that order of preference.
- **Height-based layouts**
  - 30 rows or more: the full screen above
  - 16–29 rows: one-line counters and one-line key help. The selected-task panel appears only at 24 rows or more
  - Under 16 rows: title and counters merged into one line, and one line per task
- Under 40 columns wide, counters collapse to one line and the type is shortened to one letter (`A`/`B`).
- Wide characters (e.g. Korean) are truncated by display width (`unicode-width`) with a trailing `…`.
- `●`, `■` and `─` are East Asian Ambiguous characters and may render two cells wide in CJK-configured terminals. Use `--ascii` if lines are misaligned.
- Detail view (Enter): status and the reason for it, session/project/working paths, model, start/end times, ToolUse ID, output file path (and whether it exists),
  description, command, notification summary, Agent result, and the last 30 lines of the Bash output file.
  If the list area has 12 or more rows the view splits with the list; otherwise it is shown full-screen.

## Key bindings

| Key | Action |
|---|---|
| `↑` / `↓` (`k` / `j`) | Select a task. By default the selection follows the top (newest) task; choosing another task pins it |
| `Home` / `End` (`g` / `G`) | First / last. Returning to the top (including via filter changes) resumes following the newest task |
| `a` | Toggle showing only running tasks |
| `p` / `P` | Cycle project scope: all → each project (by name) → all. Changing it resets the session scope |
| `Tab` / `Shift+Tab` | Cycle session scope: all → each session (most recently started first) → all. Only sessions within the project scope |
| `t` | Type filter: all → Agent → Bash |
| `Enter` | Open/close details |
| `Esc` | Close details. Outside the detail view, clear all filters |
| `PgUp` / `PgDn` | Scroll details |
| `r` | Refresh (rescan files + check size changes) |
| `q`, `Ctrl+C` | Quit |

## Status determination

### Data sources

- `${CLAUDE_CONFIG_DIR:-~/.claude}/projects/<project>/<session>.jsonl`
- `.../<session>/subagents/agent-*.jsonl` (background Bash launched by subagents)
- `/tmp/claude-<uid>/<project>/<session>/tasks/<task-id>.output` (only existence, modification time and the tail are read)

### Start

| Type | Condition | Collected |
|---|---|---|
| Agent | `toolUseResult.agentId` present, `status == "async_launched"`, `isAsync == true` | description, resolvedModel, outputFile |
| Bash | `toolUseResult.backgroundTaskId` present | backgroundCwdHint, the assistant `Bash` call with the same `tool_use_id` (command, description) |
| Agent (early detection) | `requestShape == "background"` in `subagents/agent-<id>.meta.json` + transcript file | description, agentType, model alias, toolUseId, first record's time and cwd |
| Bash (early detection) | A `tasks/b<id>.output` file exists and is at least 3 seconds old (scanned every second) | File creation time (= start time), project name from the session cwd |

In Claude Code REPL (code mode) sessions, `isVirtual`/`turnCompanion` records are written only **when the eval (turn) ends**,
so the `async_launched` result is not in the session file while the eval is running. Agents are therefore first created from the
`meta.json` and transcript files that appear immediately on launch, then merged by `toolUseId` with the `async_launched` result and completion notification written later
(the model is later updated from `resolvedModel`). Transcripts of foreground (synchronous) Agents are not treated as tasks.
Also, REPL-mode records are stamped with the **turn end time**, so the `async_launched` result can be timestamped later than the completion notification.
For that reason the Agent start time prefers the first record's timestamp in the `subagents/agent-<agentId>.jsonl` transcript, and the transcript's latest record timestamp counts as Agent activity.
The model prefers `resolvedModel` over the alias in the call arguments (`sonnet`).

### Completion

Reads `task-id`, `tool-use-id`, `output-file`, `status`, `summary` and `result` from `<task-notification>` blocks.

| status | State |
|---|---|
| `completed` | Completed |
| `failed` | Failed |
| `killed` | Killed |
| anything else | Unknown (finished) |

A TaskStop result with `toolUseResult.task_id` and a `message` starting with `Successfully stopped task` is **Stopped**,
and takes precedence over the `killed` notification that follows.

Notifications are read only from these locations (the same notification is recorded multiple times in real logs):
the `content` of `queue-operation` (`operation == "enqueue"`), `attachment.prompt`, and string `content` of `user` messages.
Notification text quoted in `api-request-blob`, assistant bodies, or tool_result is ignored.

### Merge rules

- The unique key is **(Session ID, Task ID)**. The session is determined, in order, from the `<session>/tasks/` part of the `output-file`/`outputFile` path →
  the record's `session_id` → `sessionId` → the file name.
  (A resumed session file copies past records but replaces only `sessionId` with a new value, so duplicates are removed based on the original session.)
- Start and completion are linked by **ToolUse ID** first; otherwise merged with the single task that has the same Task ID.
- A completion notification read before its start is still merged with the start information read later.
- For duplicate notifications, the **earliest completion time and its status** are kept (re-notifications do not overwrite the first completion).
- Notification bodies are not assumed to be valid XML. Missing closing tags, tags and `&` inside the body, and escaped entities (`&gt;` etc.) are tolerated.

### Tasks without a completion notification

A past start record alone does not establish Running. A task is **Running** only with the following evidence of activity:

- Last activity = max(start time, latest record timestamp in that session's JSONL, output file modification time, latest record timestamp in the Agent transcript)
- If `now - last activity <= --stale-mins`, Running; otherwise **Unknown** (no recent activity)
- When the log records the output file path directly (as with Agents), if the file does not exist 30 seconds after start, Unknown (no output file)
- Missing or inaccessible output files do not cause errors.

## Performance

- Recursive `notify` (inotify) watching processes only changed JSONL files, with a rescan every 5 seconds to catch misses.
- Each file is read only from its stored **byte offset**. A trailing fragment without a newline is held and joined on the next read.
  If a file shrinks or is replaced (inode change), it is re-read from the beginning.
- Lines without relevant markers (`backgroundTaskId`, `async_launched`, `<task-notification>`, etc.) are skipped without JSON parsing.
- Finished tasks are removed after `--keep-mins` (default 5 minutes), and at most `--max-finished` are kept within that window.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

| Module | Role |
|---|---|
| `src/notification.rs` | Lenient `<task-notification>` parser, entity decoding |
| `src/parser.rs` | JSONL records → start/completion/call events |
| `src/state.rs` | Event merging, deduplication, liveness, retention limits |
| `src/tailer.rs` | Byte-offset incremental reader (holds incomplete lines) |
| `src/watcher.rs` | File discovery, notify watching, incremental processing |
| `src/app.rs`, `src/ui.rs`, `src/text.rs` | TUI state, rendering, Unicode width handling |

`tests/fixtures/` contains **anonymized data** modeled on real log structure (paths, prompts and commands are fictitious).

## Known limitations

- The log format is a Claude Code internal implementation detail, not an official spec. If fields change between versions, status determination may change
  (verified against 2.1.x logs).
- Completion notifications are visible only once Claude Code writes them to the session. Tasks that finished after the session ended, or whose
  notification was never written because Claude Code was force-killed, are shown as **Unknown** after `--stale-mins`.
- A Bash command running for a long time without output in an inactive session may become Unknown after `--stale-mins`. Increase the value if needed.
- If the same Agent is resumed and sends another notification, only the **first completion** is reflected.
- The Bash output file path is inferred from the `<tmp-dir>/<project>/<session>/tasks/<id>.output` convention. If Claude Code uses a different temp directory,
  set it with `--tmp-dir` so that output previews and output-based activity detection work.
- In REPL-mode sessions, the Background Bash start record (`backgroundTaskId`) is written only when the eval ends, so until then a
  **provisional task** titled `(백그라운드 명령 · 로그 기록 대기)` ("background command · awaiting log record") is created from the `tasks/<id>.output` file alone and shown as Running.
  Once the log is written it is replaced with the real command and description, keeping the output file's creation time as the start time.
  Foreground commands also create output files while running, so files younger than 3 seconds are ignored, and if the output file is deleted without a log record
  (the foreground command finished) the provisional task is removed from the list. Foreground commands taking longer than 3 seconds may therefore appear briefly until they finish.
  If the start record arrives later than the completion, elapsed time is shown as `-`.
- Information from `api-request-blob` and `poll_events` is not used.
- Once a finished task is removed by the retention time (`--keep-mins`) or limit (`--max-finished`), later duplicate notifications for it are ignored.
- The terminal is restored on panic, error, `q` or `Ctrl+C`. After a forced kill such as `SIGKILL`, you may need to run `reset`.
- Written for Linux (including WSL2) (`/tmp/claude-<uid>`, inode checks).
