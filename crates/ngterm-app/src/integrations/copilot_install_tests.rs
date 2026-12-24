//! The GitHub Copilot CLI hooks install: upstream's `Copilot` cases of `AgentHooksInstallTests.swift` (the hooks file
//! and the cookbook recipe), of `AgentHooksFilesTests.swift` (the install on a temp home) and the `COPILOT_HOME` cases
//! of `AgentHooksInstallerTests.swift` and `ServerHookInstallTests.swift`.

use serde_json::Value;

use super::config::{CopilotMerge, HookForm};
use super::hooks::{CopilotPlan, CopilotResult};
use super::*;

const SCRIPT_DIR: &str = "/home/me/.config/ngterm/agent-status";

/// The cookbook recipe's hooks file as published, under this build's names.
const COOKBOOK_FILE: &str = r#"{
  "version": 1,
  "hooks": {
    "userPromptSubmitted": [
      {"type": "command", "bash": "$HOME/.config/ngterm/agent-status/ngterm-agent-status.sh active --blink", "timeoutSec": 5}
    ],
    "postToolUse": [
      {"type": "command", "bash": "$HOME/.config/ngterm/agent-status/ngterm-agent-status.sh active --blink", "timeoutSec": 5}
    ],
    "agentStop": [
      {"type": "command", "bash": "$HOME/.config/ngterm/agent-status/ngterm-agent-status.sh completed --auto-reset", "timeoutSec": 5}
    ],
    "notification": [
      {"matcher": "permission_prompt", "type": "command", "bash": "$HOME/.config/ngterm/agent-status/ngterm-agent-status.sh blocked", "timeoutSec": 5}
    ]
  }
}"#;

const HOOKS_FILE: &str = ".copilot/hooks/ngterm-status.json";
const COOKBOOK: &str = ".copilot/hooks/copilot-status-hooks.json";

fn merged(existing: Option<&str>, form: HookForm, script_dir: &str) -> String {
    match config::merge_copilot_hooks(existing, form, script_dir) {
        CopilotMerge::Merged(contents) => contents,
        other => panic!("expected a merge, got {other:?}"),
    }
}

fn handler<'a>(root: &'a Value, event: &str) -> &'a serde_json::Map<String, Value> {
    let handlers = root["hooks"][event].as_array().unwrap();
    assert_eq!(handlers.len(), 1, "{event}");
    handlers[0].as_object().unwrap()
}

#[test]
fn a_merge_with_no_file_writes_every_event() {
    let contents = merged(None, HookForm::Posix, SCRIPT_DIR);
    let root: Value = serde_json::from_str(&contents).unwrap();
    assert_eq!(root["version"], 1);
    let events: Vec<&String> = root["hooks"].as_object().unwrap().keys().collect();
    assert_eq!(
        events,
        [
            "agentStop",
            "notification",
            "postToolUse",
            "postToolUseFailure",
            "sessionEnd",
            "userPromptSubmitted"
        ]
    );
    let adapter = format!("'{SCRIPT_DIR}/ngterm-copilot-status.sh'");
    for (event, action) in [
        ("userPromptSubmitted", "work"),
        ("postToolUse", "work"),
        ("postToolUseFailure", "work"),
        ("notification", "ask"),
        ("agentStop", "stop"),
        ("sessionEnd", "end"),
    ] {
        let entry = handler(&root, event);
        assert_eq!(entry["bash"], format!("{adapter} {action}"), "{event}");
        assert_eq!(entry["type"], "command");
        assert_eq!(entry["timeoutSec"], 5);
        assert!(!entry.contains_key("powershell"));
        assert_eq!(
            entry.get("matcher").and_then(Value::as_str),
            (event == "notification").then_some("permission_prompt")
        );
    }
    assert!(!contents.contains("\\/"));
}

#[test]
fn the_windows_form_runs_the_powershell_adapter() {
    let dir = "C:/Users/me/.config/ngterm/agent-status";
    let contents = merged(None, HookForm::Windows, dir);
    let root: Value = serde_json::from_str(&contents).unwrap();
    let entry = handler(&root, "agentStop");
    assert_eq!(
        entry["powershell"],
        format!(
            "{} \"{dir}/ngterm-copilot-status.ps1\" stop",
            config::WINDOWS_POWERSHELL_FILE
        )
    );
    assert_eq!(entry["timeoutSec"], config::WINDOWS_STATUS_HOOK_TIMEOUT_SECONDS);
    assert!(!entry.contains_key("bash"));
    assert_eq!(
        config::merge_copilot_hooks(Some(&contents), HookForm::Windows, dir),
        CopilotMerge::Unchanged
    );
    assert!(
        matches!(
            config::merge_copilot_hooks(Some(&contents), HookForm::Posix, SCRIPT_DIR),
            CopilotMerge::Merged(_)
        ),
        "a file of the other form is still ngterm's"
    );
}

#[test]
fn a_merge_of_its_own_output_changes_nothing() {
    let contents = merged(None, HookForm::Posix, SCRIPT_DIR);
    assert_eq!(
        config::merge_copilot_hooks(Some(&contents), HookForm::Posix, SCRIPT_DIR),
        CopilotMerge::Unchanged
    );
}

#[test]
fn a_merge_treats_a_blank_file_as_absent() {
    for existing in ["", " \n"] {
        assert_eq!(
            merged(Some(existing), HookForm::Posix, SCRIPT_DIR),
            merged(None, HookForm::Posix, SCRIPT_DIR)
        );
    }
}

#[test]
fn a_merge_rewrites_its_own_file_for_another_script_directory() {
    let other = "/home/other/.config/ngterm/agent-status";
    let rewritten = merged(Some(&merged(None, HookForm::Posix, SCRIPT_DIR)), HookForm::Posix, other);
    assert!(rewritten.contains(&format!("{other}/ngterm-copilot-status.sh")));
    assert!(!rewritten.contains(SCRIPT_DIR));
}

#[test]
fn a_merge_leaves_a_foreign_file_alone() {
    for existing in [
        r#"{"version": 1, "hooks": {"agentStop": [{"type": "command", "bash": "/usr/local/bin/my-status stop"}]}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"bash": "'/x/ngterm-copilot-status.sh' stop"}, {"bash": "say done"}]}}"#,
        r#"{"version": 1, "hooks": {}}"#,
        r#"{"version": 1, "disableAllHooks": true, "hooks": {"agentStop": [{"bash": "'/x/ngterm-copilot-status.sh' stop"}]}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"bash": "'/x/ngterm-copilot-status.sh' stop", "env": {"A": "1"}}]}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"bash": "'/x/ngterm-copilot-status.sh' stop", "command": "say done"}]}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"bash": "'/x/ngterm-copilot-status.sh' stop", "powershell": "say done"}]}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"type": "http", "url": "https://x"}]}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"bash": "'/x/ngterm-copilot-status.sh' stop && say done"}]}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"bash": "/x/ngterm-copilot-status.sh finish"}]}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"bash": 7}]}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"type": "command", "timeoutSec": 5}]}}"#,
        r#"{"version": 1, "hooks": {"agentStop": "'/x/ngterm-copilot-status.sh' stop"}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"bash": "'/x/ngterm-copilot-status.sh' stop"}], "sessionEnd": []}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"bash": "'/x/agterm-copilot-status.sh' stop"}]}}"#,
        r"{}",
    ] {
        assert_eq!(
            config::merge_copilot_hooks(Some(existing), HookForm::Posix, SCRIPT_DIR),
            CopilotMerge::UserOwned,
            "{existing}"
        );
    }
}

#[test]
fn a_merge_rewrites_a_file_whose_every_hook_is_the_adapter() {
    let existing = r#"{"version": 1, "hooks": {"agentStop": [{"type": "command", "bash": "'/old dir/ngterm-copilot-status.sh' stop", "timeoutSec": 30}]}}"#;
    assert_eq!(
        merged(Some(existing), HookForm::Posix, SCRIPT_DIR),
        merged(None, HookForm::Posix, SCRIPT_DIR)
    );
}

#[test]
fn a_merge_refuses_a_file_that_is_not_a_json_object() {
    for existing in ["not json", "[1, 2]"] {
        assert_eq!(
            config::merge_copilot_hooks(Some(existing), HookForm::Posix, SCRIPT_DIR),
            CopilotMerge::Unparseable
        );
    }
}

#[test]
fn copilot_home_resolves_like_codex_home() {
    // Path equality ignores a trailing separator, so the results are compared as text.
    let cwd = std::env::current_dir().unwrap();
    let root = cwd.join("opt").join("copilot");
    let trailing = format!("{}{}", root.display(), std::path::MAIN_SEPARATOR);
    let cases: [(Option<&str>, &Path, Option<PathBuf>); 5] = [
        (None, &cwd, None),
        (Some(""), &cwd, None),
        (Some(&trailing), &cwd, Some(root.clone())),
        (Some("cfg/../copilot"), &cwd, Some(cwd.join("copilot"))),
        (Some("copilot"), Path::new("relative"), None),
    ];
    for (value, working_directory, expected) in cases {
        assert_eq!(
            config::copilot_home(value, Some(working_directory)).map(PathBuf::into_os_string),
            expected.map(PathBuf::into_os_string),
            "{value:?} in {}",
            working_directory.display()
        );
    }
}

#[test]
fn the_cookbook_recipe_file_is_recognized_and_a_changed_one_is_not() {
    assert!(config::is_copilot_cookbook_file(COOKBOOK_FILE));
    for text in [
        r#"{"version": 1, "hooks": {"agentStop": [{"bash": "$HOME/.config/ngterm/agent-status/ngterm-agent-status.sh completed --auto-reset; say done"}]}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"bash": "$HOME/.config/ngterm/agent-status/ngterm-agent-status.sh completed --sound Glass"}]}}"#,
        r#"{"version": 1, "hooks": {"agentStop": [{"bash": "/opt/ngterm-agent-status.sh completed --auto-reset"}]}}"#,
        r#"{"version": 1, "hooks": {}}"#,
        "not json",
    ] {
        assert!(!config::is_copilot_cookbook_file(text), "{text}");
    }
    for (from, to) in [
        ("\"timeoutSec\": 5", "\"timeoutSec\": 10"),
        ("\"permission_prompt\"", "\"permission_prompt|elicitation_dialog\""),
        ("\"agentStop\"", "\"subagentStop\""),
    ] {
        let adjusted = COOKBOOK_FILE.replacen(from, to, 1);
        assert_ne!(adjusted, COOKBOOK_FILE);
        assert!(!config::is_copilot_cookbook_file(&adjusted), "{to}");
    }
}

#[test]
fn copilot_hooks_need_its_config_directory() {
    let home = Home::new();
    let outcome = home.install_hooks(&no_opencode(&home), None);
    assert_eq!(outcome.copilot, CopilotResult::NoCopilot);
    assert!(!outcome.is_warning());
    assert!(!home.path(".copilot").exists());
    assert!(
        outcome.text().contains(
            "No ~/.copilot found, so Copilot CLI hooks were skipped. Start Copilot once, then run this again."
        )
    );
}

#[test]
fn copilot_home_overrides_the_default_root_without_fallback() {
    let mut home = Home::new();
    home.mkdir(".copilot");
    let custom = home.path("copilot home");
    home.env
        .vars
        .insert("COPILOT_HOME".into(), custom.to_string_lossy().into_owned());
    let shown = hooks::shell_path(&custom);

    let missing = home.install_hooks(&no_opencode(&home), None);
    assert_eq!(missing.copilot, CopilotResult::NoCopilot);
    assert!(missing.text().contains(&format!(
        "No {shown} found (your COPILOT_HOME), so Copilot CLI hooks were skipped. Create it or fix COPILOT_HOME, \
         then run this again."
    )));
    assert!(!home.path(".copilot/hooks").exists());
    assert!(!custom.exists());

    fs::create_dir_all(&custom).unwrap();
    let present = home.install_hooks(&no_opencode(&home), None);
    assert_eq!(present.copilot, CopilotResult::Installed);
    assert!(custom.join("hooks/ngterm-status.json").is_file());
    assert!(present.text().contains(&format!(
        "Copilot CLI hooks installed to {shown}/hooks/ngterm-status.json. Restart Copilot to load them."
    )));
    assert!(!present.text().contains("~/.copilot"));
    assert!(!home.path(".copilot/hooks").exists());
}

/// Upstream's `testCapturedCopilotRootControlsBothHooksFileAndAlertText`: the login shell's `COPILOT_HOME` selects the
/// root and names it in the alert, and the process's own value wins over it, an empty one too.
#[test]
fn the_login_shell_copilot_home_reaches_the_hooks_file_and_the_alert() {
    let mut home = Home::new();
    home.mkdir(".copilot");
    let custom = home.path("custom copilot");
    let probe = Probe {
        copilot_home: Some(custom.clone()),
        ..Probe::default()
    };
    for exists in [false, true] {
        if exists {
            fs::create_dir_all(&custom).unwrap();
        }
        let outcome = home.install_hooks(&no_opencode(&home), Some(&probe));
        let shown = hooks::shell_path(&custom);
        if exists {
            assert_eq!(outcome.copilot, CopilotResult::Installed);
            assert!(
                home.read("custom copilot/hooks/ngterm-status.json")
                    .contains(match HookForm::HOST {
                        HookForm::Posix => config::COPILOT_WRAPPER_NAME,
                        HookForm::Windows => config::WINDOWS_COPILOT_WRAPPER_NAME,
                    })
            );
            assert!(outcome.text().contains(&format!(
                "Copilot CLI hooks installed to {shown}/hooks/ngterm-status.json"
            )));
        } else {
            assert!(!custom.exists());
            assert!(outcome.text().contains(&format!(
                "No {shown} found (your COPILOT_HOME), so Copilot CLI hooks were skipped."
            )));
        }
        assert!(!home.path(".copilot/hooks").exists());
        assert!(!outcome.text().contains("~/.copilot"));
    }
    home.env.vars.insert("COPILOT_HOME".into(), String::new());
    assert_eq!(
        home.env.copilot_home(Some(&probe)),
        None,
        "the process value wins, an empty one too"
    );
}

#[test]
fn copilot_hooks_replace_the_cookbook_recipe_file() {
    let home = Home::new();
    home.write(COOKBOOK, COOKBOOK_FILE);

    let plan = hooks::plan(&home.env, &no_opencode(&home), None, None).unwrap();
    assert!(matches!(&plan.copilot, CopilotPlan::Write(write, _) if write.backup.is_none()));
    let outcome = hooks::apply(&plan).unwrap();
    assert_eq!(outcome.copilot, CopilotResult::ReplacedCookbook);
    assert!(!outcome.is_warning());

    let written = home.read(HOOKS_FILE);
    let adapter = config::HookForm::HOST.copilot_adapter(&hooks::shell_path(&plan.script_dir));
    assert!(written.contains(&adapter), "{written}");
    assert!(!home.path(COOKBOOK).exists());
    assert_eq!(home.read(".copilot/hooks/copilot-status-hooks.json.bak"), COOKBOOK_FILE);
    assert!(plan.script_dir.join(config::COPILOT_WRAPPER_NAME).is_file());
    assert!(plan.script_dir.join(config::WINDOWS_COPILOT_WRAPPER_NAME).is_file());
    #[cfg(unix)]
    assert_eq!(
        files::posix_mode(&plan.script_dir.join(config::COPILOT_WRAPPER_NAME)).map(|mode| mode & 0o111),
        Some(0o111)
    );
    assert!(outcome.text().contains(
        "Copilot CLI hooks are set up in ~/.copilot/hooks/ngterm-status.json, and the cookbook recipe's \
         ~/.copilot/hooks/copilot-status-hooks.json was moved to a .bak file beside it. Restart Copilot to load them."
    ));
}

#[test]
fn a_second_install_over_a_replaced_recipe_changes_nothing() {
    let home = Home::new();
    home.write(COOKBOOK, COOKBOOK_FILE);
    home.install_hooks(&no_opencode(&home), None);

    let after_first = home.snapshot();
    assert_eq!(
        home.install_hooks(&no_opencode(&home), None).copilot,
        CopilotResult::AlreadyConfigured
    );
    assert_eq!(home.snapshot(), after_first);
    assert!(
        home.install_hooks(&no_opencode(&home), None)
            .text()
            .contains("Copilot CLI hooks are already present in ~/.copilot/hooks/ngterm-status.json.")
    );
}

#[test]
fn copilot_hooks_keep_a_changed_or_unreadable_cookbook_file() {
    for (from, to) in [
        ("\"permission_prompt\"", "\"permission_prompt|elicitation_dialog\""),
        ("ngterm-agent-status.sh", "ngterm-copilot-status.sh"),
    ] {
        let home = Home::new();
        let changed = COOKBOOK_FILE.replace(from, to);
        assert_ne!(changed, COOKBOOK_FILE);
        home.write(COOKBOOK, &changed);

        let outcome = home.install_hooks(&no_opencode(&home), None);

        assert_eq!(outcome.copilot, CopilotResult::CookbookKept, "{to}");
        assert!(outcome.is_warning());
        assert_eq!(home.read(COOKBOOK), changed);
        assert!(home.path(HOOKS_FILE).is_file());
        assert!(outcome.text().contains(
            "~/.copilot/hooks/copilot-status-hooks.json was left in place because it differs from the published \
             recipe, is read-only or could not be read or moved; remove ngterm's hooks from it, then restart Copilot."
        ));
    }
    let home = Home::new();
    home.mkdir(COOKBOOK);
    assert_eq!(
        home.install_hooks(&no_opencode(&home), None).copilot,
        CopilotResult::CookbookKept
    );
    assert!(home.path(HOOKS_FILE).is_file());
}

/// A recipe that cannot be backed up stays in place, reported, while the installed hooks file stays current.
#[cfg(unix)]
#[test]
fn a_recipe_that_cannot_be_moved_is_kept() {
    let home = Home::new();
    home.mkdir(".copilot/hooks");
    assert_eq!(
        home.install_hooks(&no_opencode(&home), None).copilot,
        CopilotResult::Installed
    );
    home.write(COOKBOOK, COOKBOOK_FILE);
    fs::set_permissions(home.path(".copilot/hooks"), fs::Permissions::from_mode(0o555)).unwrap();

    let outcome = home.install_hooks(&no_opencode(&home), None);
    fs::set_permissions(home.path(".copilot/hooks"), fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(outcome.copilot, CopilotResult::CookbookKept);
    assert!(outcome.is_warning());
    assert_eq!(home.read(COOKBOOK), COOKBOOK_FILE);
    assert!(!home.path(".copilot/hooks/copilot-status-hooks.json.bak").exists());
}

#[test]
fn read_only_copilot_files_stay() {
    let home = Home::new();
    home.write(COOKBOOK, COOKBOOK_FILE);
    set_read_only(&home.path(COOKBOOK), true);
    let outcome = home.install_hooks(&no_opencode(&home), None);
    set_read_only(&home.path(COOKBOOK), false);
    assert_eq!(outcome.copilot, CopilotResult::CookbookKept);
    assert_eq!(home.read(COOKBOOK), COOKBOOK_FILE);
    assert!(!home.path(".copilot/hooks/copilot-status-hooks.json.bak").exists());

    let older = home.read(HOOKS_FILE).replace("\"timeoutSec\": ", "\"timeoutSec\": 1");
    assert_ne!(older, home.read(HOOKS_FILE));
    home.write(HOOKS_FILE, &older);
    set_read_only(&home.path(HOOKS_FILE), true);
    let outcome = home.install_hooks(&no_opencode(&home), None);
    set_read_only(&home.path(HOOKS_FILE), false);
    assert_eq!(outcome.copilot, CopilotResult::WriteFailed);
    assert_eq!(home.read(HOOKS_FILE), older);
}

/// A backup the user made under the same name stays beside the recipe's.
#[test]
fn a_moved_recipe_keeps_a_backup_of_the_user() {
    let home = Home::new();
    let backup = ".copilot/hooks/copilot-status-hooks.json.bak";
    home.write(COOKBOOK, COOKBOOK_FILE);
    home.write(backup, "mine");
    let outcome = home.install_hooks(&no_opencode(&home), None);
    assert_eq!(outcome.copilot, CopilotResult::ReplacedCookbook);
    assert_eq!(home.read(backup), "mine");
    assert_eq!(home.read(&format!("{backup}.1")), COOKBOOK_FILE);
    let text = outcome.text();
    assert!(text.contains("was moved to a .bak file beside it."), "{text}");
}

#[test]
fn copilot_hooks_ignore_a_cookbook_named_file_without_ngterm_commands() {
    let home = Home::new();
    let own = r#"{"version": 1, "hooks": {"agentStop": [{"bash": "say done"}]}}"#;
    home.write(COOKBOOK, own);
    assert_eq!(
        home.install_hooks(&no_opencode(&home), None).copilot,
        CopilotResult::Installed
    );
    assert_eq!(home.read(COOKBOOK), own);
}

#[test]
fn copilot_hooks_leave_a_foreign_unparseable_or_unreadable_file_untouched() {
    for (text, expected, line) in [
        (
            r#"{"version": 1, "hooks": {"agentStop": [{"bash": "say done"}]}}"#,
            CopilotResult::UserOwned,
            "~/.copilot/hooks/ngterm-status.json holds hooks ngterm did not write, so ngterm left it untouched.",
        ),
        (
            "not json",
            CopilotResult::Unparseable,
            "Your ~/.copilot/hooks/ngterm-status.json isn't valid JSON, so ngterm left it untouched. Fix or remove it \
             and run this again.",
        ),
    ] {
        let home = Home::new();
        home.write(HOOKS_FILE, text);
        home.write(COOKBOOK, COOKBOOK_FILE);
        let outcome = home.install_hooks(&no_opencode(&home), None);
        assert_eq!(outcome.copilot, expected);
        assert!(outcome.is_warning());
        assert!(outcome.text().contains(line), "{}", outcome.text());
        assert_eq!(home.read(HOOKS_FILE), text);
        assert_eq!(
            home.read(COOKBOOK),
            COOKBOOK_FILE,
            "the recipe stays while ngterm's hooks are not in place"
        );
    }
    let home = Home::new();
    home.mkdir(HOOKS_FILE);
    let outcome = home.install_hooks(&no_opencode(&home), None);
    assert_eq!(outcome.copilot, CopilotResult::Unreadable);
    assert!(outcome.is_warning());
}

#[test]
fn a_copilot_root_that_is_a_file_is_a_failed_write() {
    let home = Home::new();
    home.write(".copilot", "not a directory\n");

    let outcome = home.install_hooks(&no_opencode(&home), None);

    assert_eq!(outcome.copilot, CopilotResult::WriteFailed);
    assert!(outcome.is_warning());
    assert_eq!(home.read(".copilot"), "not a directory\n");
}

#[cfg(unix)]
#[test]
fn a_copilot_write_failure_leaves_the_rest_of_the_install() {
    let home = Home::new();
    home.mkdir(".copilot/hooks");
    fs::set_permissions(home.path(".copilot/hooks"), fs::Permissions::from_mode(0o555)).unwrap();
    home.mkdir(".codex");

    let outcome = home.install_hooks(&no_opencode(&home), None);
    fs::set_permissions(home.path(".copilot/hooks"), fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(outcome.copilot, CopilotResult::WriteFailed);
    assert!(outcome.is_warning());
    assert_eq!(outcome.codex, CodexResult::Merged, "the other steps still run");
    assert!(!home.path(HOOKS_FILE).exists());
    assert!(outcome.text().contains(
        "Copilot CLI hooks couldn't be written to ~/.copilot/hooks/ (check the permissions of that directory and its \
         ngterm-status.json, or its link's target), so they were skipped."
    ));
}

#[test]
fn each_copilot_result_reads_on_one_line_and_only_the_skips_warn() {
    for result in [
        CopilotResult::Installed,
        CopilotResult::AlreadyConfigured,
        CopilotResult::ReplacedCookbook,
        CopilotResult::CookbookKept,
        CopilotResult::UserOwned,
        CopilotResult::Unparseable,
        CopilotResult::Unreadable,
        CopilotResult::WriteFailed,
        CopilotResult::NoCopilot,
    ] {
        for root in [None, Some(Path::new("/custom/copilot"))] {
            let text = hooks::copilot_text(result, root);
            assert!(!text.is_empty() && !text.contains('\n'), "{result:?}");
        }
        assert_eq!(
            result.is_warning(),
            matches!(
                result,
                CopilotResult::CookbookKept
                    | CopilotResult::UserOwned
                    | CopilotResult::Unparseable
                    | CopilotResult::Unreadable
                    | CopilotResult::WriteFailed
            )
        );
    }
}

/// The whole path on Unix: the login shell exports a relative `COPILOT_HOME`, the probe resolves it against the shell's
/// working directory, and the install writes there and names it.
#[cfg(not(windows))]
#[test]
fn a_copilot_home_the_login_shell_exports_selects_the_root() {
    let mut home = Home::new();
    let custom = home.path("custom copilot");
    fs::create_dir_all(&custom).unwrap();
    let shell = home.path("shell");
    ngterm_host::fakes::write_executable(
        &shell,
        "#!/bin/sh\nexport COPILOT_HOME='./custom copilot'\ncd \"$HOME\"\nexec /bin/sh -c \"$2\"\n",
    )
    .unwrap();
    home.env
        .vars
        .insert("SHELL".into(), shell.to_string_lossy().into_owned());
    home.env
        .vars
        .insert("HOME".into(), home.env.home.to_string_lossy().into_owned());
    let probe = super::super::opencode::detect_with_timeout(
        &home.env.vars,
        &home.env.home_str(),
        crate::test_shell::CHILD_DEADLINE,
    )
    .expect("the login shell ran");
    let root = probe.copilot_home.clone().unwrap();
    assert_eq!(root.canonicalize().unwrap(), custom.canonicalize().unwrap());

    let outcome = home.install_hooks(&no_opencode(&home), Some(&probe));

    assert_eq!(outcome.copilot, CopilotResult::Installed);
    assert!(custom.join("hooks/ngterm-status.json").is_file());
    assert!(outcome.text().contains(&format!(
        "Copilot CLI hooks installed to {}/hooks/ngterm-status.json.",
        hooks::shell_path(&root)
    )));
    assert!(!home.path(".copilot").exists());
}
