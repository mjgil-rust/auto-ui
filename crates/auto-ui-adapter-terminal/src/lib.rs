//! Auto UI adapter for the `terminal` desktop app.
//!
//! The terminal binary exposes a display-free automation mode
//! (`terminal --automation-run` with `TERMINAL_AUTOMATION_SCRIPT` and
//! `TERMINAL_AUTOMATION_OUT` set). The app drives its real egui front-end with
//! synthetic events, no window and no desktop input, and writes a JSON state
//! snapshot per requested step. This adapter runs those scripts, checks the
//! snapshots, and writes a standard Auto UI report.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use auto_ui_artifacts::artifact_kind;
use auto_ui_artifacts::{write_report, Report};
use auto_ui_core::{build_output_dir, expand_path, repo_root, CompletedRun};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const TARGET_ID: &str = "terminal";
/// Every scenario the adapter supports.
pub const SCENARIOS: &[&str] = &[
    "smoke",
    "commands",
    "splits",
    "tabs",
    "scrollback",
    "broadcast",
    "resize",
    "full",
];
/// The individual scenarios that `full` runs back to back.
const BASIC_SCENARIOS: &[&str] = &[
    "smoke",
    "commands",
    "splits",
    "tabs",
    "scrollback",
    "broadcast",
    "resize",
];
const DEFAULT_TIMEOUT_MS: u64 = 120_000;

/// Per-scenario app configuration (`[app]` table in the scenario TOML).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalAppConfig {
    /// Path to the terminal checkout. Defaults to `$AUTO_UI_TERMINAL_ROOT` or `~/git/terminal`.
    pub root: Option<String>,
    /// Path to the terminal binary. Defaults to `<root>/target/release/terminal`.
    pub binary: Option<String>,
    /// Extra environment variables for the automation process.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// Per-run configuration (`[run]` table in the scenario TOML).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalRunConfig {
    /// Process timeout in milliseconds (default 120000).
    pub timeout_ms: Option<u64>,
}

/// Adapter configuration parsed from the scenario file value.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalConfig {
    #[serde(default)]
    pub app: TerminalAppConfig,
    #[serde(default)]
    pub run: TerminalRunConfig,
}

pub fn scenario_names() -> &'static [&'static str] {
    SCENARIOS
}

fn config_from_scenario(value: &Value) -> Result<TerminalConfig> {
    if value.is_null() {
        return Ok(TerminalConfig::default());
    }
    serde_json::from_value(value.clone())
        .with_context(|| "invalid terminal scenario configuration (expected [app]/[run] tables)")
}

pub fn validate_named_scenario(scenario: &str, value: &Value) -> Result<()> {
    let name = auto_ui_core::normalize_name(scenario);
    if !SCENARIOS.contains(&name.as_str()) {
        bail!(
            "Unsupported terminal scenario {name:?}. Supported scenarios: {}.",
            SCENARIOS.join(", ")
        );
    }
    config_from_scenario(value)?;
    Ok(())
}

/// Resolve the terminal checkout root.
fn resolve_app_root(raw: Option<&str>) -> Result<PathBuf> {
    if let Some(raw) = raw {
        return expand_path(raw);
    }
    if let Ok(env_root) = std::env::var("AUTO_UI_TERMINAL_ROOT") {
        if !env_root.trim().is_empty() {
            return expand_path(&env_root);
        }
    }
    let candidate = repo_root().join("../terminal");
    if candidate.join("Cargo.toml").is_file() {
        return Ok(candidate.canonicalize().unwrap_or(candidate));
    }
    expand_path("~/git/terminal")
}

/// Resolve the release binary used for the display-free run.
fn resolve_binary(app_root: &Path, raw: Option<&str>) -> Result<PathBuf> {
    let binary = match raw {
        Some(raw) => {
            let expanded = expand_path(raw)?;
            if expanded.is_absolute() {
                expanded
            } else {
                app_root.join(expanded)
            }
        }
        None => app_root.join("target/release/terminal"),
    };
    if !binary.is_file() {
        bail!(
            "terminal binary not found at {}; build it with `cargo build --release -p terminal` in {}",
            binary.display(),
            app_root.display()
        );
    }
    Ok(binary)
}

pub fn run_named_scenario(
    scenario: &str,
    value: Value,
    output_override: Option<String>,
) -> Result<CompletedRun> {
    let name = auto_ui_core::normalize_name(scenario);
    if !SCENARIOS.contains(&name.as_str()) {
        bail!(
            "Unsupported terminal scenario {name:?}. Supported scenarios: {}.",
            SCENARIOS.join(", ")
        );
    }
    let config = config_from_scenario(&value)?;
    let app_root = resolve_app_root(config.app.root.as_deref())?;
    let binary = resolve_binary(&app_root, config.app.binary.as_deref())?;

    let names: Vec<&'static str> = if name == "full" {
        BASIC_SCENARIOS.to_vec()
    } else {
        BASIC_SCENARIOS
            .iter()
            .copied()
            .filter(|candidate| *candidate == name)
            .collect()
    };

    let prefix = format!("auto-ui-terminal-{name}");
    let output_dir = build_output_dir(output_override.as_deref(), &prefix)?;
    fs::create_dir_all(&output_dir)?;
    let progress_path = output_dir.join("progress.log");
    {
        use std::io::Write as _;
        let mut file = fs::File::create(&progress_path)?;
        writeln!(file, "terminal {name}: binary={}", binary.display())?;
    }

    let mut report = Report::new(TARGET_ID, &name, "display_free", &app_root);
    report.push_lifecycle_event(
        "prepare",
        &format!(
            "binary={} app_root={}",
            binary.display(),
            app_root.display()
        ),
    );
    report.add_artifact(
        artifact_kind::PROGRESS_LOG,
        &progress_path,
        Some("live progress log".to_string()),
        Value::Null,
    );

    let output_dir_for_report = output_dir.clone();
    let result = (|| -> Result<CompletedRun> {
        let mut summaries = Vec::new();
        for scenario_name in &names {
            let summary = run_one(
                &binary,
                &app_root,
                scenario_name,
                &config,
                &output_dir,
                &mut report,
            )?;
            summaries.push(summary);
        }
        report.set_details(json!({
            "binary": binary.display().to_string(),
            "scenarios": summaries,
        }));
        report.push_lifecycle_event("stop", "all terminal scenarios finished");
        report.finish_ok();
        let report_path = write_report(&output_dir, &report)?;
        println!("wrote {}", report_path.display());
        Ok(CompletedRun {
            output_dir,
            report_path,
        })
    })();

    if let Err(err) = &result {
        report.finish_error(err.to_string());
        if let Err(err) = write_report(&output_dir_for_report, &report) {
            eprintln!("warning: failed to write error report: {err:#}");
        }
    }
    result
}

/// Run one embedded automation script to completion, check its snapshots and
/// record its artifacts/measurements on `report`. Returns a summary object for
/// the report details.
fn run_one(
    binary: &Path,
    app_root: &Path,
    scenario_name: &str,
    config: &TerminalConfig,
    output_dir: &Path,
    report: &mut Report,
) -> Result<Value> {
    // The `commands` scenario `cd`s into a scratch directory that the shell
    // finds through this env var, so the script text stays path-independent.
    let scratch_dir = if scenario_name == "commands" {
        Some(prepare_commands_scratch(output_dir)?)
    } else {
        None
    };
    let script = script_for(scenario_name)?;
    let script_path = output_dir.join(format!("automation-{scenario_name}.toml"));
    fs::write(&script_path, script)
        .with_context(|| format!("failed to write {}", script_path.display()))?;
    let snapshot_dir = output_dir.join("automation").join(scenario_name);
    if snapshot_dir.exists() {
        fs::remove_dir_all(&snapshot_dir)
            .with_context(|| format!("failed to clear {}", snapshot_dir.display()))?;
    }
    fs::create_dir_all(&snapshot_dir)?;
    let stdout_path = output_dir.join(format!("{scenario_name}.stdout.log"));
    let stderr_path = output_dir.join(format!("{scenario_name}.stderr.log"));
    let stdout = fs::File::create(&stdout_path)?;
    let stderr = fs::File::create(&stderr_path)?;

    report.push_lifecycle_event("launch", &format!("scenario={scenario_name}"));
    let started = Instant::now();
    let mut command = Command::new(binary);
    command
        .current_dir(app_root)
        .arg("--automation-run")
        .env("TERMINAL_AUTOMATION_SCRIPT", &script_path)
        .env("TERMINAL_AUTOMATION_OUT", &snapshot_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    if let Some(scratch_dir) = &scratch_dir {
        command.env(COMMANDS_SCRATCH_ENV, scratch_dir);
    }
    for (key, value) in &config.app.env {
        command.env(key, value);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("failed to spawn {}", binary.display()))?;

    let timeout = Duration::from_millis(config.run.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS));
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "terminal {scenario_name} timed out after {} ms\nstderr:\n{}",
                timeout.as_millis(),
                tail(&stderr_path)
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let duration_ms = started.elapsed().as_millis() as i64;
    report.push_timed_measurement(&format!("{scenario_name}_duration_ms"), duration_ms, "ms");

    report.add_artifact(
        artifact_kind::AUTOMATION_SCRIPT,
        &script_path,
        Some(format!("automation script for {scenario_name}")),
        json!({ "scenario": scenario_name }),
    );
    report.add_artifact(
        artifact_kind::TRACE_LOG,
        &stdout_path,
        Some(format!("stdout for {scenario_name}")),
        json!({ "scenario": scenario_name, "stream": "stdout" }),
    );
    report.add_artifact(
        artifact_kind::TRACE_LOG,
        &stderr_path,
        Some(format!("stderr for {scenario_name}")),
        json!({ "scenario": scenario_name, "stream": "stderr" }),
    );

    if !status.success() {
        bail!(
            "terminal {scenario_name} exited with {} \nstderr:\n{}",
            status,
            tail(&stderr_path)
        );
    }

    let mut snapshot_paths = Vec::new();
    for expected in expected_snapshots(scenario_name) {
        let path = snapshot_dir.join(format!("{expected}.json"));
        if !path.is_file() {
            bail!(
                "terminal {scenario_name} did not write snapshot {expected} at {}",
                path.display()
            );
        }
        snapshot_paths.push(path);
    }

    let checks = check_snapshots(scenario_name, &snapshot_dir)?;
    let snapshot_count = snapshot_paths.len() as i64;
    for path in &snapshot_paths {
        report.add_artifact(
            artifact_kind::SNAPSHOT_JSON,
            path,
            Some(format!("state snapshot for {scenario_name}")),
            json!({ "scenario": scenario_name }),
        );
    }
    report.push_measurement_with_name_value(&format!("{scenario_name}_exit_code"), 0);
    report.push_measurement_with_name_value(&format!("{scenario_name}_snapshots"), snapshot_count);
    report.push_lifecycle_event(
        "collect",
        &format!(
            "scenario={scenario_name} snapshots={snapshot_count} checks={}",
            checks.len()
        ),
    );
    Ok(json!({
        "scenario": scenario_name,
        "exit_code": 0,
        "duration_ms": duration_ms,
        "snapshots": snapshot_count,
        "checks": checks,
    }))
}

/// Last few lines of a log file for error messages.
fn tail(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}

/// Snapshots a script must leave behind.
fn expected_snapshots(scenario_name: &str) -> &'static [&'static str] {
    match scenario_name {
        "smoke" => &["after_echo", "bye"],
        "commands" => &[
            "after_cd_pwd",
            "after_ls",
            "after_mkdir",
            "after_redirect",
            "bye",
        ],
        "splits" => &["three_panes", "focus_left", "focus_next", "zoomed", "done"],
        "tabs" => &["two_tabs", "next_tab", "confirm_dialog", "done"],
        "scrollback" => &["scrolled_up", "back_to_end", "done"],
        "broadcast" => &[
            "broadcast_on",
            "excluded",
            "history_open",
            "history_closed",
            "done",
        ],
        "resize" => &["before", "after", "done"],
        _ => &[],
    }
}

/// The embedded automation script for a scenario.
fn script_for(scenario_name: &str) -> Result<&'static str> {
    match scenario_name {
        "smoke" => Ok(SCRIPT_SMOKE),
        "commands" => Ok(SCRIPT_COMMANDS),
        "splits" => Ok(SCRIPT_SPLITS),
        "tabs" => Ok(SCRIPT_TABS),
        "scrollback" => Ok(SCRIPT_SCROLLBACK),
        "broadcast" => Ok(SCRIPT_BROADCAST),
        "resize" => Ok(SCRIPT_RESIZE),
        other => bail!("no embedded automation script for terminal scenario {other:?}"),
    }
}

/// Env var through which the `commands` scenario's shell learns the path of
/// the scratch directory it should `cd` into.
const COMMANDS_SCRATCH_ENV: &str = "AUTO_UI_TERMINAL_SCRATCH";

/// (Re)create `<output_dir>/scratch` with a small known tree — `alpha.txt`,
/// `beta.txt`, and an empty `subdir/` — for the `commands` scenario to move
/// into and list.
fn prepare_commands_scratch(output_dir: &Path) -> Result<PathBuf> {
    let scratch = output_dir.join("scratch");
    if scratch.exists() {
        fs::remove_dir_all(&scratch)
            .with_context(|| format!("failed to clear {}", scratch.display()))?;
    }
    fs::create_dir_all(scratch.join("subdir"))
        .with_context(|| format!("failed to create {}", scratch.display()))?;
    fs::write(scratch.join("alpha.txt"), "alpha\n")?;
    fs::write(scratch.join("beta.txt"), "beta\n")?;
    Ok(scratch)
}

const SCRIPT_COMMANDS: &str = r#"
[[step]]
op = "text"
text = "cd \"$AUTO_UI_TERMINAL_SCRATCH\"\n"

[[step]]
op = "text"
text = "printf 'CWD_%s\\n' \"${PWD##*/}\"\n"

[[step]]
op = "wait_screen"
text = "CWD_scratch"
timeout_ms = 20000

[[step]]
op = "snapshot"
name = "after_cd_pwd"

[[step]]
op = "text"
text = "ls\n"

[[step]]
op = "wait_screen"
text = "alpha.txt"
timeout_ms = 20000

[[step]]
op = "wait_ms"
ms = 300

[[step]]
op = "snapshot"
name = "after_ls"

[[step]]
op = "text"
text = "mkdir -p subdir/inner\n"

[[step]]
op = "text"
text = "ls subdir\n"

[[step]]
op = "wait_screen"
text = "inner"
timeout_ms = 20000

[[step]]
op = "snapshot"
name = "after_mkdir"

[[step]]
op = "text"
text = "echo FILEBODY > out.txt\n"

[[step]]
op = "text"
text = "tr A-Z a-z < out.txt\n"

[[step]]
op = "wait_screen"
text = "filebody"
timeout_ms = 20000

[[step]]
op = "snapshot"
name = "after_redirect"

[[step]]
op = "quit"
name = "bye"
"#;

const SCRIPT_SMOKE: &str = r#"
[[step]]
op = "text"
text = "echo AUTOMATION_SMOKE_$((11*11))\n"

[[step]]
op = "wait_screen"
text = "AUTOMATION_SMOKE_121"
timeout_ms = 20000

[[step]]
op = "snapshot"
name = "after_echo"

[[step]]
op = "quit"
name = "bye"
"#;

const SCRIPT_SPLITS: &str = r#"
[[step]]
op = "action"
action = "right"

[[step]]
op = "action"
action = "down"

[[step]]
op = "snapshot"
name = "three_panes"

[[step]]
op = "action"
action = "focus-left"

[[step]]
op = "snapshot"
name = "focus_left"

[[step]]
op = "action"
action = "focus-next"

[[step]]
op = "snapshot"
name = "focus_next"

[[step]]
op = "action"
action = "zoom"

[[step]]
op = "snapshot"
name = "zoomed"

[[step]]
op = "action"
action = "zoom"

[[step]]
op = "action"
action = "equalize"

[[step]]
op = "quit"
name = "done"
"#;

const SCRIPT_TABS: &str = r#"
[[step]]
op = "action"
action = "tab"

[[step]]
op = "snapshot"
name = "two_tabs"

[[step]]
op = "action"
action = "next-tab"

[[step]]
op = "snapshot"
name = "next_tab"

[[step]]
op = "action"
action = "tab-left"

[[step]]
op = "action"
action = "close"

[[step]]
op = "snapshot"
name = "confirm_dialog"

[[step]]
op = "quit"
name = "done"
"#;

const SCRIPT_SCROLLBACK: &str = r#"
[[step]]
op = "text"
text = "for i in $(seq 1 120); do echo LINE_$i; done\n"

[[step]]
op = "wait_screen"
text = "LINE_120"
timeout_ms = 20000

[[step]]
op = "action"
action = "page-up"

[[step]]
op = "snapshot"
name = "scrolled_up"

[[step]]
op = "action"
action = "scroll-end"

[[step]]
op = "snapshot"
name = "back_to_end"

[[step]]
op = "quit"
name = "done"
"#;

const SCRIPT_BROADCAST: &str = r#"
[[step]]
op = "action"
action = "right"

[[step]]
op = "action"
action = "broadcast"

[[step]]
op = "snapshot"
name = "broadcast_on"

[[step]]
op = "action"
action = "exclude-pane"

[[step]]
op = "snapshot"
name = "excluded"

[[step]]
op = "action"
action = "history"

[[step]]
op = "snapshot"
name = "history_open"

[[step]]
op = "action"
action = "history"

[[step]]
op = "snapshot"
name = "history_closed"

[[step]]
op = "action"
action = "broadcast"

[[step]]
op = "quit"
name = "done"
"#;

const SCRIPT_RESIZE: &str = r#"
[[step]]
op = "snapshot"
name = "before"

[[step]]
op = "resize"
width = 480.0
height = 320.0

[[step]]
op = "wait_ms"
ms = 200

[[step]]
op = "snapshot"
name = "after"

[[step]]
op = "quit"
name = "done"
"#;

/// Load a snapshot written by a script step.
fn load_snapshot(snapshot_dir: &Path, name: &str) -> Result<Value> {
    let path = snapshot_dir.join(format!("{name}.json"));
    let text = fs::read_to_string(&path)
        .with_context(|| format!("cannot read snapshot {}", path.display()))?;
    serde_json::from_str(&text)
        .with_context(|| format!("snapshot {} is not valid JSON", path.display()))
}

/// The focused pane object in a snapshot (`panes[].focused == true`).
fn focused_pane_of(snapshot: &Value) -> Option<&Value> {
    snapshot
        .get("panes")?
        .as_array()?
        .iter()
        .find(|pane| pane.get("focused").and_then(Value::as_bool) == Some(true))
}

fn pane_by_id(snapshot: &Value, id: i64) -> Option<&Value> {
    snapshot
        .get("panes")?
        .as_array()?
        .iter()
        .find(|pane| pane.get("id").and_then(Value::as_i64) == Some(id))
}

/// Check one named assertion against the snapshots. Returns a list of
/// `{ "name": ..., "ok": true }` rows or the first failure.
fn check_snapshots(scenario_name: &str, snapshot_dir: &Path) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    let mut record = |name: &str, ok: bool, detail: String| -> Result<()> {
        if !ok {
            bail!("terminal {scenario_name} check {name} failed: {detail}");
        }
        rows.push(json!({ "check": name, "ok": true, "detail": detail }));
        Ok(())
    };

    match scenario_name {
        "smoke" => {
            let s = load_snapshot(snapshot_dir, "after_echo")?;
            let active_tab = s.get("active_tab").and_then(Value::as_i64);
            record(
                "smoke_active_tab",
                active_tab == Some(0),
                format!("active_tab={active_tab:?}"),
            )?;
            let tabs = s.get("tabs").and_then(Value::as_i64);
            record(
                "smoke_single_tab",
                tabs == Some(1),
                format!("tabs={tabs:?}"),
            )?;
            let frame = s.get("frame").and_then(Value::as_i64).unwrap_or(0);
            record("smoke_frames_rendered", frame > 0, format!("frame={frame}"))?;
            let screen = focused_pane_of(&s)
                .and_then(|pane| pane.get("screen"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            record(
                "smoke_echo_roundtrip",
                screen.contains("AUTOMATION_SMOKE_121"),
                format!(
                    "screen contains AUTOMATION_SMOKE_121={}; len={}",
                    screen.contains("AUTOMATION_SMOKE_121"),
                    screen.len()
                ),
            )?;
            if let Ok(home) = std::env::var("HOME") {
                if !home.is_empty() {
                    record(
                        "smoke_starts_in_home",
                        screen.contains(&home),
                        format!("screen contains HOME={home}={}", screen.contains(&home)),
                    )?;
                }
            }
        }
        "commands" => {
            let screen_of = |name: &str| -> Result<String> {
                let snapshot = load_snapshot(snapshot_dir, name)?;
                Ok(focused_pane_of(&snapshot)
                    .and_then(|pane| pane.get("screen"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string())
            };
            let cd_pwd = screen_of("after_cd_pwd")?;
            record(
                "commands_cd_changes_directory",
                cd_pwd.contains("CWD_scratch"),
                format!(
                    "pwd after cd reports the scratch dir={}",
                    cd_pwd.contains("CWD_scratch")
                ),
            )?;
            let ls = screen_of("after_ls")?;
            let listed: Vec<&str> = ["alpha.txt", "beta.txt", "subdir"]
                .into_iter()
                .filter(|entry| ls.contains(entry))
                .collect();
            record(
                "commands_ls_lists_scratch_entries",
                listed.len() == 3,
                format!("ls listed {listed:?}"),
            )?;
            let mkdir = screen_of("after_mkdir")?;
            record(
                "commands_mkdir_then_ls_subdir",
                mkdir.contains("inner"),
                format!("ls subdir shows inner={}", mkdir.contains("inner")),
            )?;
            let redirect = screen_of("after_redirect")?;
            record(
                "commands_redirect_reads_back",
                redirect.contains("filebody"),
                format!(
                    "tr read the redirected file back={}",
                    redirect.contains("filebody")
                ),
            )?;
        }
        "splits" => {
            let three = load_snapshot(snapshot_dir, "three_panes")?;
            let panes = three
                .get("panes")
                .and_then(Value::as_array)
                .map(|p| p.len())
                .unwrap_or(0);
            record("splits_three_panes", panes == 3, format!("panes={panes}"))?;
            let focused_count = three
                .get("panes")
                .and_then(Value::as_array)
                .map(|p| {
                    p.iter()
                        .filter(|pane| pane.get("focused").and_then(Value::as_bool) == Some(true))
                        .count()
                })
                .unwrap_or(0);
            record(
                "splits_one_focused_pane",
                focused_count == 1,
                format!("focused panes={focused_count}"),
            )?;
            let focused = three.get("focused_pane").and_then(Value::as_i64);
            record(
                "splits_newest_split_focused",
                focused == Some(2),
                format!("focused_pane={focused:?}"),
            )?;
            let left = load_snapshot(snapshot_dir, "focus_left")?;
            let left_focused = left.get("focused_pane").and_then(Value::as_i64);
            record(
                "splits_focus_left",
                left_focused == Some(0),
                format!("focused_pane={left_focused:?}"),
            )?;
            let next = load_snapshot(snapshot_dir, "focus_next")?;
            let next_focused = next.get("focused_pane").and_then(Value::as_i64);
            record(
                "splits_focus_next",
                next_focused == Some(1),
                format!("focused_pane={next_focused:?}"),
            )?;
            let zoomed = load_snapshot(snapshot_dir, "zoomed")?;
            let focus_id = zoomed
                .get("focused_pane")
                .and_then(Value::as_i64)
                .unwrap_or(-1);
            let focused_cols = pane_by_id(&zoomed, focus_id)
                .and_then(|pane| pane.get("cols"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let other_cols = pane_by_id(&zoomed, if focus_id == 1 { 0 } else { 1 })
                .and_then(|pane| pane.get("cols"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            record(
                "splits_zoom_regrids_focused_pane",
                focused_cols == 111,
                format!("focused cols={focused_cols} (expected 111)"),
            )?;
            record(
                "splits_zoom_keeps_other_grid",
                other_cols == 55,
                format!("other cols={other_cols} (expected 55)"),
            )?;
        }
        "tabs" => {
            let two = load_snapshot(snapshot_dir, "two_tabs")?;
            let tabs = two.get("tabs").and_then(Value::as_i64);
            record("tabs_two_tabs", tabs == Some(2), format!("tabs={tabs:?}"))?;
            let active = two.get("active_tab").and_then(Value::as_i64);
            record(
                "tabs_new_tab_active",
                active == Some(1),
                format!("active_tab={active:?}"),
            )?;
            let next = load_snapshot(snapshot_dir, "next_tab")?;
            let active = next.get("active_tab").and_then(Value::as_i64);
            record(
                "tabs_next_tab_wraps",
                active == Some(0),
                format!("active_tab={active:?}"),
            )?;
            let confirm = load_snapshot(snapshot_dir, "confirm_dialog")?;
            let confirm_close = confirm.get("confirm_close").and_then(Value::as_bool);
            record(
                "tabs_close_asks_confirmation",
                confirm_close == Some(true),
                format!("confirm_close={confirm_close:?}"),
            )?;
        }
        "scrollback" => {
            let up = load_snapshot(snapshot_dir, "scrolled_up")?;
            let offset = up
                .get("scroll_offset")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            record(
                "scrollback_page_up_scrolls",
                offset > 0.0,
                format!("scroll_offset={offset}"),
            )?;
            let end = load_snapshot(snapshot_dir, "back_to_end")?;
            let end_offset = end
                .get("scroll_offset")
                .and_then(Value::as_f64)
                .unwrap_or(-1.0);
            record(
                "scrollback_scroll_end_returns",
                end_offset == 0.0,
                format!("scroll_offset={end_offset}"),
            )?;
        }
        "broadcast" => {
            let on = load_snapshot(snapshot_dir, "broadcast_on")?;
            let broadcast = on.get("broadcast").and_then(Value::as_bool);
            record(
                "broadcast_enabled",
                broadcast == Some(true),
                format!("broadcast={broadcast:?}"),
            )?;
            let excluded = load_snapshot(snapshot_dir, "excluded")?;
            let broadcast = excluded.get("broadcast").and_then(Value::as_bool);
            record(
                "broadcast_exclude_keeps_broadcast",
                broadcast == Some(true),
                format!("broadcast={broadcast:?}"),
            )?;
            let open = load_snapshot(snapshot_dir, "history_open")?;
            let history_open = open.get("history_open").and_then(Value::as_bool);
            record(
                "history_opens",
                history_open == Some(true),
                format!("history_open={history_open:?}"),
            )?;
            let closed = load_snapshot(snapshot_dir, "history_closed")?;
            let history_open = closed.get("history_open").and_then(Value::as_bool);
            record(
                "history_closes",
                history_open == Some(false),
                format!("history_open={history_open:?}"),
            )?;
        }
        "resize" => {
            let before = load_snapshot(snapshot_dir, "before")?;
            let after = load_snapshot(snapshot_dir, "after")?;
            record(
                "resize_changes_grid",
                before != after,
                format!(
                    "snapshots differ: before_rows={}, after_rows={}",
                    focused_pane_of(&before)
                        .and_then(|pane| pane.get("rows"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                    focused_pane_of(&after)
                        .and_then(|pane| pane.get("rows"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0)
                ),
            )?;
            let before_rows = focused_pane_of(&before)
                .and_then(|pane| pane.get("rows"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let after_rows = focused_pane_of(&after)
                .and_then(|pane| pane.get("rows"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            record(
                "resize_shrinks_rows",
                after_rows < before_rows,
                format!("rows {before_rows} -> {after_rows}"),
            )?;
        }
        other => bail!("no checks for terminal scenario {other:?}"),
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenario_names_cover_embedded_scripts() {
        for name in BASIC_SCENARIOS {
            assert!(script_for(name).is_ok(), "script for {name}");
            assert!(!expected_snapshots(name).is_empty(), "snapshots for {name}");
        }
        assert!(SCENARIOS.contains(&"full"));
        assert_eq!(SCENARIOS.len(), BASIC_SCENARIOS.len() + 1);
    }

    #[test]
    fn validate_rejects_unknown_scenario() {
        let err = validate_named_scenario("nope", &Value::Null)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Unsupported terminal scenario"));
    }

    #[test]
    fn validate_accepts_default_and_app_config() {
        validate_named_scenario("smoke", &Value::Null).unwrap();
        let value = json!({
            "app": { "root": "/tmp/terminal", "binary": "target/release/terminal" },
            "run": { "timeout_ms": 5000 }
        });
        validate_named_scenario("full", &value).unwrap();
    }

    #[test]
    fn validate_rejects_unknown_fields() {
        let value = json!({ "app": { "bogus_field": 1 } });
        assert!(validate_named_scenario("smoke", &value).is_err());
    }

    #[test]
    fn embedded_scripts_are_valid_toml() {
        for name in BASIC_SCENARIOS {
            let script = script_for(name).unwrap();
            let parsed: toml::Value = toml::from_str(script)
                .unwrap_or_else(|err| panic!("script {name} is not valid TOML: {err}"));
            assert!(parsed.get("step").is_some(), "script {name} has steps");
        }
    }
}
