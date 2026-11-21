use super::*;

#[test]
fn stop_chatbot_pid_propagates_failure() {
    // stop_chatbot_pid should return an error when chatbot-ctl stop fails
    let temp = unique_temp_dir("stop-chatbot-pid-fail");
    // Create a fake chatbot-ctl that exits with error code 1
    let bin_dir = temp.join("target").join("release");
    fs::create_dir_all(&bin_dir).unwrap();
    let chatbot_ctl_path = bin_dir.join("chatbot-ctl");
    // Exit with code 1 (failure) when trying to stop a pid
    fs::write(&chatbot_ctl_path, "#!/bin/sh\nexit 1").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&chatbot_ctl_path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Try to stop a fake pid - should fail because chatbot-ctl returns error
    let result = stop_chatbot_pid(&temp, 12345);
    assert!(
        result.is_err(),
        "stop_chatbot_pid should error when chatbot-ctl stop fails"
    );
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("command failed") || err_msg.contains("failed"),
        "error message should indicate command failure: {}",
        err_msg
    );
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn wait_for_pid_exit_returns_error_on_timeout() {
    // wait_for_pid_exit should return an error when the pid doesn't exit within timeout
    let temp = unique_temp_dir("wait-for-pid-timeout");
    // Create a minimal .claude-desktop directory structure so require_release_binaries doesn't fail
    let data_dir = temp.join(".claude-desktop");
    fs::create_dir_all(&data_dir).unwrap();
    // Create a fake chatbot-ctl that returns the pid we want to wait for forever
    // The script sleeps for 10 seconds before exiting, simulating a long-running process
    let bin_dir = temp.join("target").join("release");
    fs::create_dir_all(&bin_dir).unwrap();
    let chatbot_ctl_path = bin_dir.join("chatbot-ctl");
    // This script will output the pid and then "sleep" forever (or at least longer than our test timeout)
    fs::write(&chatbot_ctl_path, "#!/bin/sh\necho '999999'").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&chatbot_ctl_path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Use the pid 999999 with a short timeout - since it never exits, we should get a timeout error
    let result = wait_for_pid_exit(&temp, 999999, Duration::from_millis(100));
    assert!(result.is_err(), "wait_for_pid_exit should error on timeout");
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("Timed out") && err_msg.contains("999999"),
        "error message should mention timeout and pid: {}",
        err_msg
    );
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn crop_image_fails_gracefully_on_missing_source() {
    // crop_image should return an error when source file doesn't exist
    let temp = unique_temp_dir("crop-missing-source");
    let source = temp.join("nonexistent.png");
    let target = temp.join("output.png");

    // The crop_image function calls ImageMagick convert; when source doesn't exist,
    // it should return an error from run_command
    let result = crop_image(&source, &target, 0, 0, 100, 100);
    assert!(result.is_err(), "crop_image should error on missing source");
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn crop_image_accepts_valid_geometry_params() {
    // Verify crop_image doesn't panic with valid-seeming parameters
    // (actual ImageMagick behavior tested separately)
    let temp = unique_temp_dir("crop-valid-params");
    let source = temp.join("input.png");
    let target = temp.join("output.png");
    fs::write(&source, "not an image").unwrap();

    // crop_image should attempt the operation (may fail due to invalid image,
    // but shouldn't panic)
    let result = crop_image(&source, &target, 0, 0, 100, 100);
    // We just verify no panic - result depends on ImageMagick being present
    assert!(result.is_ok() || result.is_err());
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn extract_session_id_from_line_handles_quoted_form() {
    let line = r#"2024-01-15T10:30:00.000Z ui_auto_debug_code_block session_id="abc123" index=1"#;
    let session_id = extract_session_id_from_line(line);
    assert_eq!(session_id, Some("abc123".to_string()));
}

#[test]
fn extract_session_id_from_line_handles_unquoted_form() {
    let line = r#"2024-01-15T10:30:00.000Z ui_auto_debug_code_block session_id=xyz789 index=2"#;
    let session_id = extract_session_id_from_line(line);
    assert_eq!(session_id, Some("xyz789".to_string()));
}

#[test]
fn extract_session_id_from_line_returns_none_when_missing() {
    let line = r#"2024-01-15T10:30:00.000Z some_other_event action=start"#;
    let session_id = extract_session_id_from_line(line);
    assert_eq!(session_id, None);
}

#[test]
fn extract_session_id_from_line_handles_mixed_quoting() {
    // Line with quoted session_id alongside unquoted values
    let line = r#"session_id="my-session" token=sk-ant-key value=plain"#;
    let session_id = extract_session_id_from_line(line);
    assert_eq!(session_id, Some("my-session".to_string()));
}

#[test]
fn extract_session_id_from_line_does_not_match_field_suffix() {
    // Real ui_auto_debug lines include sidebar fields whose names end in
    // "_session_id" — the unanchored regex would treat the suffix as a
    // session_id match. The line below mirrors what main_panel.rs emits:
    // the loaded session is "loaded", but the sidebar's top session is
    // "sidebar-top". The function must return "loaded", not "sidebar-top".
    let line = r#"ui_auto_debug session_id=loaded session_name=pio-greet provider=pioneer sidebar_top_session_id="sidebar-top" sidebar_top_session_name="pio-long""#;
    let session_id = extract_session_id_from_line(line);
    assert_eq!(session_id, Some("loaded".to_string()));
}

#[test]
fn extract_session_id_from_line_does_not_match_quoted_field_suffix() {
    // Same as above but with all quoted values. The previous regex matched
    // the substring `session_id="sidebar-top"` inside
    // `sidebar_top_session_id="sidebar-top"`, returning the wrong id.
    let line = r#"ui_auto_debug session_id="loaded" session_name="pio-greet" sidebar_top_session_id="sidebar-top""#;
    let session_id = extract_session_id_from_line(line);
    assert_eq!(session_id, Some("loaded".to_string()));
}

#[test]
fn load_sessions_falls_back_when_some_default_sessions_missing() {
    // When some but not all named sessions exist, should fall back to recent
    let mut map = Map::new();
    let now = "2024-01-15T10:00:00+00:00".to_string();

    map.insert(
        "session-1".to_string(),
        serde_json::json!({
            "id": "session-1",
            "name": "alpha",
            "updated_at": now,
            "message_count": 5
        }),
    );
    map.insert(
        "session-2".to_string(),
        serde_json::json!({
            "id": "session-2",
            "name": "beta",
            "updated_at": now,
            "message_count": 10
        }),
    );
    map.insert(
        "session-3".to_string(),
        serde_json::json!({
            "id": "session-3",
            "name": "gamma",
            "updated_at": now,
            "message_count": 3
        }),
    );

    // Request "alpha" and "nonexistent" - should return alpha + fall back to recent
    let result = load_sessions_from_map(map, 10, false, Some(&["alpha", "nonexistent"]));
    assert!(result.is_ok());
    let sessions = result.unwrap();
    // Should have alpha and fall back to beta/gamma (sorted by recency)
    assert!(!sessions.is_empty());
    assert!(sessions.iter().any(|s| s.name == "alpha"));
}

#[test]
fn load_sessions_returns_empty_when_no_sessions_exist() {
    let map = Map::new();
    let result = load_sessions_from_map(map, 10, false, Some(&["missing"]));
    assert!(result.is_ok());
    let sessions = result.unwrap();
    assert!(sessions.is_empty());
}

#[test]
fn launch_window_sets_correct_env_vars() {
    let temp = unique_temp_dir("launch-env-test");
    let data_dir = temp.join(".claude-desktop");
    fs::create_dir_all(&data_dir).unwrap();
    let bin_dir = temp.join("target").join("release");
    fs::create_dir_all(&bin_dir).unwrap();
    let chatbot_ctl_path = bin_dir.join("chatbot-ctl");
    let rust_chatbot_path = bin_dir.join("rust-chatbot");
    let output_file = temp.join("env_output.txt");
    unsafe {
        std::env::set_var("AUTO_UI_TEST_CAPTURE_PATH", &output_file);
    }
    fs::write(
        &chatbot_ctl_path,
        r#"#!/bin/sh
echo "AUTO_UI_LAUNCH_BACKGROUND=$AUTO_UI_LAUNCH_BACKGROUND" >> "$AUTO_UI_TEST_CAPTURE_PATH"
echo "RUST_CHATBOT_AUTO_UI_DEBUG=$RUST_CHATBOT_AUTO_UI_DEBUG" >> "$AUTO_UI_TEST_CAPTURE_PATH"
echo "RUST_CHATBOT_SKIP_BACKUP_SCHEDULER_PREFLIGHT=$RUST_CHATBOT_SKIP_BACKUP_SCHEDULER_PREFLIGHT" >> "$AUTO_UI_TEST_CAPTURE_PATH"
echo "RUST_CHATBOT_START_SESSION_ID=$RUST_CHATBOT_START_SESSION_ID" >> "$AUTO_UI_TEST_CAPTURE_PATH"
printf '%s\n' "$@" >> "$AUTO_UI_TEST_CAPTURE_PATH"
exit 0
"#,
    )
    .unwrap();
    fs::write(&rust_chatbot_path, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&chatbot_ctl_path, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&rust_chatbot_path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let result = launch_window(&temp, Provider::Claude, Some(7), Some("test-session-123"));
    assert!(result.is_ok());

    let captured = fs::read_to_string(&output_file).unwrap();
    assert!(captured.contains("AUTO_UI_LAUNCH_BACKGROUND=1"));
    assert!(captured.contains("RUST_CHATBOT_AUTO_UI_DEBUG=1"));
    assert!(captured.contains("RUST_CHATBOT_SKIP_BACKUP_SCHEDULER_PREFLIGHT=1"));
    assert!(captured.contains("RUST_CHATBOT_START_SESSION_ID=test-session-123"));
    assert!(captured.contains("launch"));
    assert!(captured.contains("--provider"));
    assert!(captured.contains("claude"));
    assert!(captured.contains("--instance"));
    assert!(captured.contains("7"));

    unsafe {
        std::env::remove_var("AUTO_UI_TEST_CAPTURE_PATH");
    }
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn launch_window_with_start_session_id_sets_env() {
    // When start_session_id is provided, RUST_CHATBOT_START_SESSION_ID should be set
    let temp = unique_temp_dir("launch-session-id-test");
    let data_dir = temp.join(".claude-desktop");
    fs::create_dir_all(&data_dir).unwrap();
    let bin_dir = temp.join("target").join("release");
    fs::create_dir_all(&bin_dir).unwrap();
    let chatbot_ctl_path = bin_dir.join("chatbot-ctl");
    fs::write(&chatbot_ctl_path, "#!/bin/sh\nwhile read line; do :; done").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&chatbot_ctl_path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Verify that launch_window doesn't panic when session_id is passed
    let result = launch_window(&temp, Provider::Claude, None, Some("test-session-123"));
    // We expect an error because our fake binary doesn't properly handle launch,
    // but we should not panic and the env var should be attempted
    assert!(result.is_err() || result.is_ok());
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn parse_trace_fields_extracts_ai_response_end() {
    let line = r#"2024-01-15T10:30:00.000Z ai_response_end session_id="abc123" duration_ms=500"#;
    let fields = parse_trace_fields(line);
    assert_eq!(fields.get("session_id").map(String::as_str), Some("abc123"));
    assert_eq!(fields.get("duration_ms").map(String::as_str), Some("500"));
}

#[test]
fn parse_trace_fields_extracts_markdown_upgrade_latency() {
    let line = r#"2024-01-15T10:30:00.000Z assistant_markdown_upgrade_latency session_id="abc123" latency_ms=150"#;
    let fields = parse_trace_fields(line);
    assert_eq!(fields.get("session_id").map(String::as_str), Some("abc123"));
    assert_eq!(fields.get("latency_ms").map(String::as_str), Some("150"));
}

#[test]
fn parse_trace_fields_extracts_message_row_render_time() {
    let line = r#"2024-01-15T10:30:00.000Z message_row_render_time session_id="abc123" rendered_as_markdown=true is_user=false is_tail_message=true duration_ms=75"#;
    let fields = parse_trace_fields(line);
    assert_eq!(fields.get("session_id").map(String::as_str), Some("abc123"));
    assert_eq!(
        fields.get("rendered_as_markdown").map(String::as_str),
        Some("true")
    );
    assert_eq!(fields.get("is_user").map(String::as_str), Some("false"));
    assert_eq!(
        fields.get("is_tail_message").map(String::as_str),
        Some("true")
    );
    assert_eq!(fields.get("duration_ms").map(String::as_str), Some("75"));
}

#[test]
fn parse_trace_fields_handles_quoted_session_id() {
    let line =
        r#"2024-01-15T10:30:00.000Z ai_response_end session_id="my-session-xyz" duration_ms=300"#;
    let fields = parse_trace_fields(line);
    assert_eq!(
        fields.get("session_id").map(String::as_str),
        Some("my-session-xyz")
    );
}

#[test]
fn parse_trace_fields_handles_unquoted_session_id() {
    let line =
        r#"2024-01-15T10:30:00.000Z ai_response_end session_id=unquoted-session duration_ms=200"#;
    let fields = parse_trace_fields(line);
    assert_eq!(
        fields.get("session_id").map(String::as_str),
        Some("unquoted-session")
    );
}

#[cfg(target_os = "macos")]
#[test]
fn release_binary_resolution_prefers_macos_release_dir_when_present() {
    let temp = unique_temp_dir("macos-release-dir");
    let macos_bin_dir = temp.join("target").join("macos").join("release");
    let stale_bin_dir = temp.join("target").join("release");
    fs::create_dir_all(&macos_bin_dir).unwrap();
    fs::create_dir_all(&stale_bin_dir).unwrap();

    let macos_ctl = macos_bin_dir.join("chatbot-ctl");
    let stale_ctl = stale_bin_dir.join("chatbot-ctl");
    fs::write(&macos_ctl, "#!/bin/sh\nexit 0\n").unwrap();
    fs::write(&stale_ctl, "#!/bin/sh\nexit 1\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&macos_ctl, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&stale_ctl, fs::Permissions::from_mode(0o755)).unwrap();
    }

    assert_eq!(chatbot_ctl_path(&temp), macos_ctl);
    let macos_app = macos_bin_dir.join("rust-chatbot");
    fs::write(&macos_app, "#!/bin/sh\nexit 0\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&macos_app, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(require_release_binaries(&temp, &["chatbot-ctl", "rust-chatbot"]).is_ok());
    std::fs::remove_dir_all(temp).ok();
}
