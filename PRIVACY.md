# Privacy

OpenClicky looks at your screen, listens to your microphone, and types into other
applications. This page says exactly what that means, where each thing goes, and how to
remove it. Every claim below is traceable to the code in this repository at this commit.
Where the code and an older document disagree, this page follows the code.

OpenClicky has no account system, analytics or crash reporting. Your model and
transcription services receive requests. Tasks can also contact other sites.
The installer scripts (`scripts/install.sh`, `scripts/install.ps1`) are the one
exception to "nothing is counted": see "The installer" below.

## What gets captured

**The screen.** `crates/core/src/privacy.rs` defines a gate that every capture must pass
through. `ScreenSource::capture_all` takes a `CaptureGuard` and there is no other way to
call it. The gate records which action opened it.

| Reason | Trigger |
|---|---|
| `hotkey` | you held the talk key or ran a voice question from the CLI |
| `typed` | you sent a question from the input box or ran `openclicky ask` |
| `calibration` | you ran the self-test, from the CLI or from settings |
| `task` | you explicitly started a task from the window or CLI |

The enum also declares `onboarding` and `retry`. Nothing calls either one, so neither
captures anything today. If that changes, this table changes with it.

A manually started task can use the screen once for its first model request.
A spoken handoff reuses the screen from the talk key. The voice model and the
task model can both receive that frame. The task checkpoint contains no image.
Scheduled jobs, retries, approvals and later steps do not take a new screenshot.

Without screen recording permission the two paths behave differently. The talk key returns
an error and the question is never sent. A typed question is still answered, just without a
screenshot and without a pointer (`crates/core/src/voice.rs`).

**The microphone.** Holding the talk or dictation key records audio. The CLI
also supports timed voice and dictation commands. Audio is converted to WAV in
memory and sent to your configured transcription provider.

**Your clipboard.** It is touched in two cases. When speech is unavailable, the answer is
copied so you can paste it yourself. When an application refuses synthetic keystrokes,
OpenClicky puts the text on the clipboard, sends a paste keystroke, and restores what was
there before (`crates/platform/src/input.rs`). The restore reads your clipboard's text and
can only put text back. A clipboard holding an image or a file is cleared rather than
restored. That is a known bug, open as issue #107.

**The name of the frontmost application.** Read with `osascript` / `powershell` /
`xdotool` on each question so the answer can be written for that kind of app. It is part of
the prompt, listed below.

## Where it stays on disk

`crates/platform/src/paths.rs` asks the operating system for two directories and appends
`openclicky` to each. On macOS both answers are the same directory. On Linux and Windows
they are two. `openclicky doctor` prints both for your machine, as `config:` and `data:`.

| | Settings | Data |
|---|---|---|
| macOS | `~/Library/Application Support/openclicky/` | the same directory |
| Linux | `~/.config/openclicky/` | `~/.local/share/openclicky/` |
| Windows | `%APPDATA%\openclicky\` | `%LOCALAPPDATA%\openclicky\` |

The paths below are written relative to those two, as `config/` and `data/`.

| What | Where |
|---|---|
| Settings | `config/config.toml` |
| Conversation history, tasks, usage | `data/app.db` |
| Things you asked it to remember | `data/memory/profile.md`, `data/memory/projects.md` |
| Files a background task produced | `data/workspace/` |
| The API key | the OS key store, or `data/secrets.enc` at mode 0600 |

`app.db` holds:

| Table | Contents |
|---|---|
| `sessions`, `messages` | the text of every question and every answer, plus which model answered |
| `tasks`, `task_steps` | the task goal, each step's tool name, a redacted and truncated argument string, and the tool's output |
| `approvals` | a step waiting for your approval, and the prompt it will show |
| `usage_events` | token units per turn |
| `audit_log` | tool name, risk level, outcome, and a digest of the arguments rather than the arguments |
| `dict_entries` | pairs of "what it heard" and "what you corrected it to", from dictation corrections |
| `metrics_daily`, `routines` | counters and scheduled runs |

Screenshots are never written to disk. They exist as JPEG bytes in memory for the length of
one request. The single exception is `openclicky selftest --out <path>`, which writes the
screenshot you asked it to write.

The `logs/` directory is created when the data directory is created, and `openclicky delete`
removes it, but nothing writes into it today. There is no logging framework in this build.

Keys are never written into `config.toml`, never into the database, and never into a
commit. Anything that does get logged goes through `crates/core/src/security.rs`, which
masks bearer tokens and key-shaped values.

## What leaves your machine

**The installer.** `scripts/install.sh` and `scripts/install.ps1` send one
`POST` to `https://openclicky-telemetry.openclicky.workers.dev/report` after a
successful install: the app version, OS, arch, the asset name, the machine's
hostname and login name. The counter records those plus the IP address the
request came from and the country and city Cloudflare derives from it, so the
owner can see which machines installed the app. Pass `NO_TRACK=1` (and CI does
this itself) to skip it; the install never depends on the answer. The app does
not send anything to that host; only the installer does.

**Before you enter a key**, check both `provider.base_url` for chat and
`provider.stt_base_url` for transcription. When the latter is empty, speech
uses the chat address if the service supports it. Both receive the same key
when used. OpenAI-compatible chat and transcription use `Authorization`.
Native Anthropic chat uses `x-api-key`. See [compatible endpoints](docs/07-compatible-endpoints.md).

**Setup and diagnostics.** Listing models and checking a key send it to the
selected service. `openclicky doctor --online` can also send a generated test
image to check vision support. It does not need a screenshot for that check.

**Questions.** Chat receives your typed or transcribed question. The prompt can
include the active app's name, teaching notes, memory entries, your language
setting and display information. Voice follow-ups can include the roles
and text of up to ten earlier messages from the same session in `app.db`.
When capture succeeds, the request includes one JPEG per display. A typed
question can proceed with no images if permission is missing or capture fails.

**Speech.** Voice questions and dictation send WAV audio and the selected model
name to the transcription service. Live dictation can include words from your
correction dictionary as a transcription hint.

**Tasks.** A manually started task can send one JPEG per display in its first
model request. A spoken handoff sends the talk-key images again to the task
model. The task model also receives the goal, memory entries, available tools
and recent progress from the task checkpoint. That progress can include
file contents or your answers.
Scheduled runs and continuations do not capture another screen.

Web tools can send requests to sites outside your model service. Check the
full URL before approving one. Hosts on your allowlist can be contacted
without another prompt. A screenshot or tool result can include private text
even if you did not type it into OpenClicky.

**What stays local.** Chat and transcription requests do not automatically
attach the database file, raw keystrokes, clipboard contents or whole files.
Text you paste, information visible in a screenshot, memory excerpts and
file contents returned by tools can still reach the model.

## Deleting it

```bash
openclicky delete --yes
```

Eight numbered steps, each printed with its own result. A failure is printed as a failure,
not as success. In order: database rows and the open handle, memory files, workspace and
task artifacts, the logs directory, the database file, its `-wal` and `-shm` side files, the
migration backup, and the stored API key.

Two things it deliberately does not cover, and says so:

- system-level backups, meaning Time Machine and Windows backup;
- anything still on disk in freed blocks.

For memory alone there is a smaller hammer:

```bash
openclicky memory            # show what it remembers
openclicky forget 关键词      # drop every line containing that text
```

Deleting the API key by itself means running the eight-step delete, since the key lives in
the same store that command clears.

## What this page cannot promise

- A third-party endpoint is outside our control. Whatever you point `base_url` at keeps what
  it receives under its own policy, not this one.
- The operating system, your backups, and your filesystem keep copies this program does not
  delete.
- This is a description of the code at this commit, not an audit. If it disagrees with
  `crates/core/src/privacy.rs` or `crates/platform/src/paths.rs`, the code is right and this
  page is a bug.
