---
name: auto-ui-macos-prompt-debug-screenshot
description: Run Auto UI prompt_debug with native macOS window screenshot capture (screencapture -x -o -l) and background launch settings. Use on macOS when capturing a live rust-chatbot prompt_debug window screenshot without Linux Xvfb.
---

# Auto UI macOS prompt_debug screenshot

Use `auto-ui` (`MacOsWindowDriver`) together with `rust-chatbot`'s
`scripts/auto_ui_prompt_debug.sh` to run a live `prompt_debug` scenario and
capture a single-window PNG screenshot on macOS.

## Prerequisites

- Build the release `auto-ui` binary in this repo:
  ```sh
  cargo build --release --bin auto-ui
  ```
  If using a custom target directory, pass `AUTO_UI_BIN=/path/to/auto-ui`.
- Build release `chatbot-ctl` and `rust-chatbot` in the target `rust-chatbot`
  checkout (never debug builds).
- Run from a local macOS desktop terminal (not over SSH; `ensure_display` rejects
  `SSH_CONNECTION`).
- Ensure the terminal/runner has macOS **Accessibility** and **Screen Recording**
  permissions (`System Settings > Privacy & Security`).

## How capture works on macOS

- `scripts/auto_ui_prompt_debug.sh` detects `Darwin` and skips the Linux
  `/proc/<pid>/environ` lookup for `DISPLAY`, `XAUTHORITY`, and
  `XDG_RUNTIME_DIR`.
- It writes a `prompt_debug` TOML config with `keep_front = false` and launches
  `auto-ui run --config ...` with `AUTO_UI_LAUNCH_BACKGROUND=1`.
- `MacOsWindowDriver::find_windows_for_pid` selects only onscreen layer-0 named
  windows (`is_capture_window`) so helper/tooltip windows are never captured.
- `MacOsWindowDriver::screenshot` tries `CGWindowListCreateImage` first and
  falls back to `/usr/sbin/screencapture -x -o -l <window_id> <output_path>`
  (silent, no shadow, single-window capture) on newer macOS releases where
  `CGWindowListCreateImage` returns `None`.
- The runner sends the prompt with `chatbot-ctl send` scoped to the launched PID
  and session, waits for `ai_response_end`, captures
  `<provider>-<session8>-prompt-window.png`, and writes `report.json` with a
  `window_screenshot` artifact.

## Run a prompt_debug screenshot capture

```sh
AUTO_UI_BIN="$AUTO_UI_ROOT/target/release/auto-ui" \
  ./scripts/auto_ui_prompt_debug.sh \
  --provider agy \
  --session-id <session-id> \
  --prompt '<prompt>' \
  --output-dir <output-dir> \
  --trace-timeout 120
```

For strong end-to-end LSP compliance verification, pass through
`scripts/auto-ui-test-lsp-verify.sh`:

```sh
AUTO_UI_BIN="$AUTO_UI_ROOT/target/release/auto-ui" \
  ./scripts/auto-ui-test-lsp-verify.sh \
  --provider agy \
  --session-id <session-id> \
  --session-json <session-json> \
  --output-dir <output-dir> \
  --trace-timeout 120
```

## Safety and troubleshooting

- Keep `keep_front = false` and `AUTO_UI_LAUNCH_BACKGROUND=1` unless the user
  explicitly asks for a foreground window.
- Preserve `report.json`, `progress.log`, and the PNG screenshot when inspecting
  failures.
- If `screencapture` fails with exit code 1 (`could not create image from window`)
  or `MacOsWindowDriver::find_windows_for_pid` cannot match a launched window
  because `kCGWindowName` is `nil` on an onscreen layer-0 window, grant **Screen
  Recording** permission to the terminal/host app running `auto-ui`.
- If `check_required_tools` fails, check Accessibility permission.
- If `rust-chatbot` has no pre-existing session window for the provider, create
  or select a dedicated test session first so earlier turns cannot satisfy
  per-turn assertions.
