//! The agy hook install: upstream's `Agy` cases of `AgentHooksInstallTests.swift` (the `hooks.json` merge) and of
//! `AgentHooksFilesTests.swift` (the install on a temp home).

use serde_json::Value;

use super::config::{AgyMerge, HookForm};
use super::hooks::{AgyPlan, AgyResult};
use super::*;

const SCRIPT_DIR: &str = "/home/me/.config/ngterm/agent-status";

const CHAT_BLOCK: &str = r#"  "chat": {
    "Stop": [{"type": "command", "command": "~/.gemini/config/skills/chat/scripts/chat.py agy-hook", "timeout": 10}]
  }"#;

const COOKBOOK_BLOCK: &str = r#"  "ngterm-status": {
    "PreInvocation": [{"type": "command", "command": "\"$HOME/.config/ngterm/hooks/agy/agy-status-hook.sh\" invocation", "timeout": 5}],
    "PostToolUse": [{"matcher": "", "hooks": [{"type": "command", "command": "\"$HOME/.config/ngterm/hooks/agy/agy-status-hook.sh\" tool-done"}]}]
  }"#;

fn merged(existing: Option<&str>, form: HookForm, script_dir: &str) -> String {
    match config::merge_agy_hooks(existing, form, script_dir) {
        AgyMerge::Merged(contents) => contents,
        other => panic!("expected a merge, got {other:?}"),
    }
}

fn object(text: &str) -> serde_json::Map<String, Value> {
    serde_json::from_str::<Value>(text)
        .unwrap()
        .as_object()
        .cloned()
        .unwrap()
}

#[test]
fn a_merge_with_no_file_writes_the_named_hook() {
    let contents = merged(None, HookForm::Posix, SCRIPT_DIR);
    let root = object(&contents);
    let block = root["ngterm-status"].as_object().unwrap();
    let mut keys: Vec<&str> = block.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["PreInvocation", "PreToolUse", "Stop"]);
    let tool = &block["PreToolUse"][0];
    assert_eq!(tool["matcher"], "ask_question|ask_permission");
    assert_eq!(
        tool["hooks"][0]["command"],
        format!("'{SCRIPT_DIR}/ngterm-agy-status.sh' ask")
    );
    assert_eq!(
        block["Stop"][0]["command"],
        format!("'{SCRIPT_DIR}/ngterm-agy-status.sh' stop")
    );
    assert_eq!(
        block["PreInvocation"][0]["command"],
        format!("'{SCRIPT_DIR}/ngterm-agy-status.sh' invocation")
    );
    for handler in [&block["PreInvocation"][0], &tool["hooks"][0], &block["Stop"][0]] {
        assert_eq!(handler["type"], "command");
        assert_eq!(handler["timeout"], 5);
    }
    assert!(!contents.contains("\\/"));
}

#[test]
fn the_windows_form_starts_the_powershell_adapter_with_its_longer_timeout() {
    let dir = "C:/Users/me/.config/ngterm/agent-status";
    let root = object(&merged(None, HookForm::Windows, dir));
    let stop = &root["ngterm-status"]["Stop"][0];
    assert_eq!(
        stop["command"],
        format!(
            "{} \"{dir}/ngterm-agy-status.ps1\" stop",
            config::WINDOWS_POWERSHELL_FILE
        )
    );
    assert_eq!(stop["timeout"], 10);
    let rerun = serde_json::to_string(&root).unwrap();
    assert_eq!(
        config::merge_agy_hooks(Some(&rerun), HookForm::Windows, dir),
        AgyMerge::Unchanged
    );
    let moved = merged(Some(&rerun), HookForm::Posix, SCRIPT_DIR);
    assert!(moved.contains("ngterm-agy-status.sh' stop") && !moved.contains(".ps1"));
}

#[test]
fn a_merge_replaces_the_cookbook_block_and_keeps_other_hooks() {
    let existing = format!("{{\n{CHAT_BLOCK},\n{COOKBOOK_BLOCK}\n}}\n");
    let contents = merged(Some(&existing), HookForm::Posix, SCRIPT_DIR);
    assert_eq!(object(&contents)["chat"], object(&existing)["chat"]);
    assert!(!contents.contains("agy-status-hook.sh"));
    assert!(contents.contains("ngterm-agy-status.sh"));
}

#[test]
fn a_merge_of_its_own_output_changes_nothing() {
    let contents = merged(Some(&format!("{{\n{CHAT_BLOCK}\n}}\n")), HookForm::Posix, SCRIPT_DIR);
    assert_eq!(
        config::merge_agy_hooks(Some(&contents), HookForm::Posix, SCRIPT_DIR),
        AgyMerge::Unchanged
    );
}

#[test]
fn a_merge_rewrites_its_own_block_for_another_script_directory() {
    let contents = merged(None, HookForm::Posix, SCRIPT_DIR);
    let rewritten = merged(
        Some(&contents),
        HookForm::Posix,
        "/home/other/.config/ngterm/agent-status",
    );
    assert!(rewritten.contains("/home/other/.config/ngterm/agent-status/ngterm-agy-status.sh"));
}

#[test]
fn a_merge_leaves_a_foreign_named_hook_alone() {
    for existing in [
        r#"{"ngterm-status": {"Stop": [{"type": "command", "command": "/usr/local/bin/my-status stop"}]}}"#,
        r#"{"ngterm-status": {"Stop": [{"command": "agy-status-hook.sh stop"}, {"command": "notify-send done"}]}}"#,
        r#"{"ngterm-status": {}}"#,
        r#"{"ngterm-status": "off"}"#,
        r#"{"ngterm-status": {"enabled": false, "Stop": [{"command": "'/x/ngterm-agy-status.sh' stop"}]}}"#,
        r#"{"ngterm-status": {"Stop": [{"command": "'/x/ngterm-agy-status.sh' stop"}, {"type": "http", "url": "https://x"}]}}"#,
        r#"{"ngterm-status": {"PreToolUse": [{"matcher": "x", "hooks": "ngterm-agy-status.sh"}]}}"#,
        r#"{"ngterm-status": {"Stop": [{"command": "\"$HOME/.config/ngterm/hooks/agy/agy-status-hook.sh\" stop; notify-send done"}]}}"#,
        r#"{"ngterm-status": {"Stop": [{"command": "'/x/ngterm-agy-status.sh' stop && say done"}]}}"#,
        r#"{"ngterm-status": {"Stop": [{"command": "$(cat /x)/ngterm-agy-status.sh stop"}]}}"#,
        r#"{"ngterm-status": {"Stop": [{"command": "/x/ngterm-agy-status.sh finish"}]}}"#,
        r#"{"ngterm-status": {"Stop": [{"command": "NGTERM_AGY_IGNORE_BACKGROUND=1 /x/ngterm-agy-status.sh stop"}]}}"#,
        r#"{"ngterm-status": {"Stop": [{"command": "timeout 2 /x/agy-status-hook.sh stop"}]}}"#,
        r#"{"ngterm-status": {"Stop": [{"command": "powershell -File \"C:/x/ngterm-agy-status.ps1\" stop"}]}}"#,
    ] {
        assert_eq!(
            config::merge_agy_hooks(Some(existing), HookForm::Posix, SCRIPT_DIR),
            AgyMerge::UserOwned,
            "{existing}"
        );
    }
}

#[test]
fn an_adapter_command_takes_each_quoting_and_form() {
    for command in [
        r#""$HOME/.config/ngterm/hooks/agy/agy-status-hook.sh" tool-done"#,
        "'/home/me/my dir/ngterm-agy-status.sh' ask",
        "/opt/ngterm/ngterm-agy-status.sh invocation",
        r#"powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "C:/Users/me/my dir/ngterm-agy-status.ps1" stop"#,
    ] {
        assert!(config::is_agy_adapter_command(command), "{command}");
    }
    for command in [
        "stop",
        "'/x/ngterm-agy-status.sh stop",
        "'/x/it's/ngterm-agy-status.sh' stop",
    ] {
        assert!(!config::is_agy_adapter_command(command), "{command}");
    }
}

#[test]
fn a_merge_refuses_a_file_that_is_not_a_json_object() {
    for existing in ["not json", "[1, 2]"] {
        assert_eq!(
            config::merge_agy_hooks(Some(existing), HookForm::Posix, SCRIPT_DIR),
            AgyMerge::Unparseable
        );
    }
    assert!(matches!(
        config::merge_agy_hooks(Some(" \n"), HookForm::Posix, SCRIPT_DIR),
        AgyMerge::Merged(_)
    ));
}

#[test]
fn agy_hooks_need_its_config_directory() {
    let home = Home::new();
    let outcome = home.install_hooks(&no_opencode(&home), None);
    assert_eq!(outcome.agy, AgyResult::NoAgy);
    assert!(!outcome.is_warning());
    assert!(!home.path(".gemini").exists());
    assert!(outcome.text().contains(hooks::agy_text(AgyResult::NoAgy)));
}

#[test]
fn agy_hooks_merge_back_up_and_stay_current() {
    let home = Home::new();
    let original = r#"{"chat": {"Stop": [{"type": "command", "command": "chat.py agy-hook"}]}}"#;
    home.write(".gemini/config/hooks.json", original);

    let plan = hooks::plan(&home.env, &no_opencode(&home), None, None).unwrap();
    assert!(matches!(&plan.agy, AgyPlan::Merge(write) if write.backup.as_deref() == Some(original)));
    let outcome = hooks::apply(&plan).unwrap();

    assert_eq!(outcome.agy, AgyResult::Merged);
    let written = home.read(".gemini/config/hooks.json");
    assert!(written.contains("chat.py agy-hook"));
    let adapter = config::HookForm::HOST.agy_adapter(&hooks::shell_path(&plan.script_dir));
    assert!(written.contains(&adapter), "{written}");
    assert_eq!(home.read(".gemini/config/hooks.json.bak"), original);
    assert!(plan.script_dir.join(config::AGY_WRAPPER_NAME).is_file());
    assert!(plan.script_dir.join(config::WINDOWS_AGY_WRAPPER_NAME).is_file());
    assert!(
        outcome
            .text()
            .contains("agy hooks merged into ~/.gemini/config/hooks.json. Restart agy to load them.")
    );

    let after_first = home.snapshot();
    let plan = hooks::plan(&home.env, &no_opencode(&home), None, None).unwrap();
    assert_eq!(plan.agy, AgyPlan::Current);
    assert_eq!(hooks::apply(&plan).unwrap().agy, AgyResult::AlreadyConfigured);
    assert_eq!(home.snapshot(), after_first);
}

#[test]
fn agy_hooks_leave_a_foreign_unparseable_or_unreadable_file_untouched() {
    let cases = [
        (
            r#"{"ngterm-status": {"Stop": [{"command": "/usr/local/bin/my-status stop"}]}}"#,
            AgyResult::UserOwned,
        ),
        ("not json", AgyResult::Unparseable),
    ];
    for (text, expected) in cases {
        let home = Home::new();
        home.write(".gemini/config/hooks.json", text);
        let outcome = home.install_hooks(&no_opencode(&home), None);
        assert_eq!(outcome.agy, expected);
        assert!(outcome.is_warning());
        assert_eq!(home.read(".gemini/config/hooks.json"), text);
        assert!(!home.path(".gemini/config/hooks.json.bak").exists());
    }
    let home = Home::new();
    home.mkdir(".gemini/config/hooks.json");
    let outcome = home.install_hooks(&no_opencode(&home), None);
    assert_eq!(outcome.agy, AgyResult::Unreadable);
    assert!(outcome.is_warning());
}

#[cfg(unix)]
#[test]
fn agy_hooks_are_written_through_a_linked_hooks_file() {
    let home = Home::new();
    home.mkdir(".gemini/config");
    let original = r#"{"chat": {"Stop": [{"type": "command", "command": "chat.py agy-hook"}]}}"#;
    home.write("dotfiles/hooks.json", original);
    let link = home.path(".gemini/config/hooks.json");
    symlink(home.path("dotfiles/hooks.json"), &link).unwrap();

    assert_eq!(home.install_hooks(&no_opencode(&home), None).agy, AgyResult::Merged);

    assert_eq!(fs::read_link(&link).unwrap(), home.path("dotfiles/hooks.json"));
    let written = home.read("dotfiles/hooks.json");
    assert!(written.contains("chat.py agy-hook") && written.contains(config::AGY_WRAPPER_NAME));
    assert_eq!(home.read(".gemini/config/hooks.json.bak"), original);
    assert_eq!(
        home.install_hooks(&no_opencode(&home), None).agy,
        AgyResult::AlreadyConfigured
    );
    assert_eq!(home.read("dotfiles/hooks.json"), written);
}

#[test]
fn an_agy_config_that_is_a_file_is_a_failed_write() {
    let home = Home::new();
    home.write(".gemini/config", "not a directory\n");

    let outcome = home.install_hooks(&no_opencode(&home), None);

    assert_eq!(outcome.agy, AgyResult::WriteFailed);
    assert!(outcome.is_warning());
    assert!(outcome.text().contains(hooks::agy_text(AgyResult::WriteFailed)));
    assert_eq!(home.read(".gemini/config"), "not a directory\n");
}

#[cfg(unix)]
#[test]
fn an_agy_write_failure_leaves_the_rest_of_the_install() {
    let home = Home::new();
    home.mkdir(".gemini/config");
    home.write("store/hooks.json", "{}");
    symlink(home.path("store/hooks.json"), home.path(".gemini/config/hooks.json")).unwrap();
    fs::set_permissions(home.path("store"), fs::Permissions::from_mode(0o555)).unwrap();
    home.mkdir(".codex");

    let outcome = home.install_hooks(&no_opencode(&home), None);
    fs::set_permissions(home.path("store"), fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(outcome.agy, AgyResult::WriteFailed);
    assert!(outcome.is_warning());
    assert_eq!(outcome.codex, CodexResult::Merged, "the other steps still run");
    assert_eq!(home.read("store/hooks.json"), "{}");
}

#[test]
fn each_agy_result_reads_on_one_line_and_only_the_skips_warn() {
    for result in [
        AgyResult::Merged,
        AgyResult::AlreadyConfigured,
        AgyResult::UserOwned,
        AgyResult::Unparseable,
        AgyResult::Unreadable,
        AgyResult::WriteFailed,
        AgyResult::NoAgy,
    ] {
        let text = hooks::agy_text(result);
        assert!(!text.is_empty() && !text.contains('\n'), "{result:?}");
        assert_eq!(
            result.is_warning(),
            matches!(
                result,
                AgyResult::UserOwned | AgyResult::Unparseable | AgyResult::Unreadable | AgyResult::WriteFailed
            )
        );
    }
}
