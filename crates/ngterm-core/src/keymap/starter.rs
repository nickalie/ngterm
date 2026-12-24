//! The commented starter `keymap.conf` and the editor command the Edit Keymap overlay runs (upstream's
//! `ConfigPaths.starterKeymapConf` and `ConfigPaths.editorCommand`), with the macOS-only wording made neutral and
//! `global-hotkey` documented as the Linux and Windows builds register it (an X11 key grab, else the desktop's global
//! shortcuts portal; a system hotkey on Windows), and what to do where none exists.

use std::fmt::Write as _;

use super::BuiltinAction;
use super::command::CommandContext;
use super::defaults::ShippedDefaults;
use super::keybind::{Chord, parse_keybind};

/// The file's head: the four verbs, their rules and examples.
const STARTER_HEAD: &str = r#"# ngterm keymap — a kitty-flavored config for rebinding built-in shortcuts and defining
# custom shell commands. Edit this file and run File ▸ Reload Keymap (or `ngtermctl keymap
# reload`) to apply. Blank lines and lines starting with `#` are ignored. A line that is
# rejected or skipped is reported in Settings ▸ Key Mapping and by `ngtermctl keymap list`.
#
# Four verbs:
#
#   map <chord> [--repeat] <action>
#       Rebind a built-in action. Chords use kitty syntax: mods joined by `+`, e.g.
#       `cmd+shift+l`, `ctrl+\``. Mods: ctrl, cmd, opt, shift. A Shift-typed symbol is
#       shift+<base key> (shift+/ for ?, shift+= for +, shift+5 for %). Several
#       alternatives may be joined by `|` with no spaces around it; the first single-chord
#       alternative becomes the menu shortcut and the rest fire through a key monitor, so
#       their first chord needs a modifier or a function key (f1 through f20). A line offering
#       no single chord leaves the action with no menu shortcut at all. `--repeat` keeps a
#       leader's prefix live until half a second after its key is released, so its last key
#       repeats on its own (tmux `bind -r`): `ctrl+a>ctrl+l` then `ctrl+l` fires twice. Examples:
#
#           map cmd+shift+l     toggle_split
#           map cmd+t|ctrl+a>t  toggle_scratch
#
#   command "<name>" [chord] [--repeat] <shell...>
#       Define a custom command, shown in the action palette marked `custom`. The quoted
#       name may contain spaces. An optional chord (single chord OR a leader like `ctrl+a>g`,
#       or several of either joined by `|`) binds it to a key; every alternative must start with
#       a modifier or a function key (f1 through f20). Others are dropped, and a line left with
#       none becomes palette-only. Omit the chord for a palette-only command. The rest of the
#       line is run via `/bin/sh -c`, detached with no terminal — so it suits fire-and-forget
#       launches (GUI apps, scripts), NOT a bare interactive or full-screen TUI program, which
#       has no TTY and exits at once. Launch a TUI over a session through an overlay terminal,
#       as the Lazygit example does. The line resolves binaries against the app's own `PATH`
#       plus the directory of the bundled ngtermctl, so a bare ngtermctl works; anything else
#       your shell profile adds may not, so give it an absolute path or wrap the line in
#       `$SHELL -lc '...'` — `$SHELL -ilc '...'` when that PATH comes from an interactive rc
#       file, which -lc does not read. The program an overlay or scratch terminal runs gets the
#       app's own unwidened PATH and always needs one of those.
#       Examples:
#
#           command "Open folder"  cmd+shift+e  xdg-open "$AGT_SESSION_PWD"
#           command "Lazygit"      ctrl+a>g     ngtermctl session overlay open 'sh -lc lazygit' --target "$AGT_SESSION_ID" --socket "$AGT_SOCKET"
#           command "Deploy"                    ./deploy.sh
#
#   global-hotkey <chord>
#       Bind ONE system-wide chord that summons the quick terminal while any application has
#       the keyboard — the only binding here that fires when ngterm does not. Exactly one
#       chord: no `|` alternatives, no leader sequence. A modifier is required except for
#       function keys (f1 through f20). A second global-hotkey line replaces the first.
#       ngterm registers it by physical key position, so it works on a non-Latin layout: on
#       X11 as a key grab, on Windows as a system hotkey; on Wayland through the desktop's
#       global shortcuts portal (KDE Plasma, GNOME 48 and later, Hyprland), which gets the
#       chord by key name, so whether it survives a layout switch is up to the desktop, and
#       which may ask you to confirm or change it. A Wayland compositor without that portal
#       gives an app no system-wide key at all: there, bind a custom shortcut in the
#       desktop's own settings that runs `ngtermctl quick toggle` instead. The desktop owns
#       the chord, so it takes no part in the collision rules above, and it WINS, ngterm
#       included, so a chord shared with a menu action fires this and the menu binding never
#       sees it. There is no default: registering a chord takes it from every other
#       application. Spending it on the chord the in-app binding already uses is how to get
#       ONE shortcut that works everywhere.
#       Examples:
#
#           global-hotkey ctrl+opt+space
#           global-hotkey f5  # takes F5 desktop-wide, including from local map/command bindings
#           global-hotkey ctrl+`            # same chord as the in-app quick_terminal binding
#
#   open <selectors> [--error-hud ...] <shell...>
#       Run your own command when you Ctrl-click (Cmd-click on macOS) a file ngterm would
#       show in its own viewer (an image, markdown, HTML or text file), in place of that
#       viewer. Selectors are a comma-separated list of `*.ext` (any case) and exact file
#       names (`Makefile`); a file name beats an extension, and a selector repeated on a later
#       line moves to that line.
#       The command gets the file as "$AGT_PATH", the line a clicked `path:line` names as
#       "$AGT_LINE" (empty when it names none) and the clicked pane's $AGT_* variables, and
#       runs from your home folder; in a session attached from another host it gets a private
#       copy of the file. Its text runs exactly as written, with no {AGT_X} expansion,
#       so quote "$AGT_PATH". Only a path or file:// link the terminal detected runs it: a
#       hyperlink a program printed (OSC 8) and the browser and reveal clicks keep their
#       usual behavior. The failure options are the command line's. Examples:
#
#           open *.md,*.markdown  /usr/local/bin/mdview "$AGT_PATH"
#           open *.png,*.jpg  --error-hud  xdg-open "$AGT_PATH"
#           open *.go,*.tex  code -g "$AGT_PATH:${AGT_LINE:-1}"
#
# Built-in actions (raw name → shipped default chord):
#
"#;

/// Between the action table and the token list.
const STARTER_TOKENS_HEAD: &str = "#
# Custom-command tokens (expanded in the shell line and exported as $AGT_X env vars):
#
";

/// The file's tail: the raw-substitution warning and the commented first lines.
const STARTER_TAIL: &str = r#"#
# NOTE: a {AGT_X} token is substituted RAW into the /bin/sh line — convenient, but unsafe for
# content you don't control. {AGT_SELECTION} is the obvious case, but a remote host can also set
# the session title (OSC) and the working directory (OSC 7), so {AGT_SESSION_NAME} and
# {AGT_SESSION_PWD} are equally unsafe raw. For any such content prefer the matching $AGT_X
# environment variable, QUOTED, e.g. "$AGT_SELECTION".
#
# Uncomment and edit a line below to start.
# map cmd+shift+l toggle_split
"#;

/// The commented starter `keymap.conf`: the three-verb syntax, every built-in's name with its default chord from
/// `defaults` (`(no default)` for a keyless one, `(not expressible)` for one the grammar cannot spell back), and
/// the `{AGT_X}` tokens. Every line is a comment, so a fresh file rebinds nothing.
#[must_use]
pub fn starter_keymap_conf(defaults: &ShippedDefaults) -> String {
    // pad to the longest name plus a two-space gutter, so a longer future action never truncates.
    let width = BuiltinAction::all()
        .map(|action| action.name().len())
        .max()
        .unwrap_or(0)
        + 2;
    let mut text = STARTER_HEAD.to_owned();
    for action in BuiltinAction::all() {
        let chord = defaults
            .chord(action)
            .map_or_else(|| "(no default)".to_owned(), starter_chord_syntax);
        let _ = writeln!(text, "#   {:<width$}{chord}", action.name());
    }
    text.push_str(STARTER_TOKENS_HEAD);
    for token in CommandContext::token_names() {
        let _ = writeln!(text, "#   {{{token}}}");
    }
    text.push_str(STARTER_TAIL);
    for_this_shell(text)
}

/// The prose a starter file says differently where a line runs through `cmd.exe` (Windows, `ngterm_host::command_line`):
/// the shell's name, the variables' spelling and the example that needs a default. The other examples stay POSIX lines.
const CMD_WORDING: [(&str, &str); 9] = [
    ("`/bin/sh -c`", "`cmd.exe /D /S /C`"),
    (
        "as \"$AGT_PATH\", the line a clicked",
        "as \"%AGT_PATH%\", the line a clicked",
    ),
    (
        "\"$AGT_LINE\" (empty when it names none) and the clicked pane's $AGT_* variables",
        "\"%AGT_LINE%\" (not defined when it names none) and the clicked pane's %AGT_X% variables",
    ),
    (
        "code -g \"$AGT_PATH:${AGT_LINE:-1}\"",
        "if defined AGT_LINE (code -g \"%AGT_PATH%:%AGT_LINE%\") else (code \"%AGT_PATH%\")",
    ),
    ("so quote \"$AGT_PATH\".", "so quote \"%AGT_PATH%\"."),
    ("the /bin/sh line", "the cmd.exe line"),
    ("as $AGT_X env vars", "as %AGT_X% env vars"),
    ("`--socket \"$AGT_SOCKET\"`", "`--socket \"%AGT_SOCKET%\"`"),
    ("e.g. \"$AGT_SELECTION\"", "e.g. \"%AGT_SELECTION%\""),
];

/// A starter file's `text` for this OS's shell ([`CMD_WORDING`] on Windows).
pub(crate) fn for_this_shell(text: String) -> String {
    if cfg!(windows) { cmd_wording(text) } else { text }
}

/// `text` with [`CMD_WORDING`] applied.
pub(crate) fn cmd_wording(text: String) -> String {
    CMD_WORDING
        .iter()
        .fold(text, |text, (posix, cmd)| text.replace(posix, cmd))
}

/// A default chord as the file spells it, or `(not expressible)` when that spelling does not parse back to it
/// (`cmd++`: `+` is the chord joiner).
fn starter_chord_syntax(chord: &Chord) -> String {
    let rendered = chord.display_string();
    if parse_keybind(&rendered).is_some_and(|keybind| keybind == [chord.clone()]) {
        rendered
    } else {
        "(not expressible)".to_owned()
    }
}

/// The command line that opens `path` in the user's editor, run by the Edit Keymap/Hooks overlay through this OS's
/// shell (`ngterm_host::command_line`): [`posix_editor_command`] on Unix, [`windows_editor_command`] with the app's
/// `VISUAL` and `EDITOR` on Windows.
#[must_use]
pub fn editor_command(path: &str) -> String {
    if cfg!(windows) {
        let var = |name| std::env::var(name).ok();
        windows_editor_command(path, var("VISUAL").as_deref(), var("EDITOR").as_deref())
    } else {
        posix_editor_command(path)
    }
}

/// The shell command that opens `path` in the user's editor (`$VISUAL`, else `$EDITOR`, else `vi`), run under
/// `/bin/sh -c` by the overlay.
///
/// The user's interactive login shell (`$SHELL -ilc`) runs first so it sources its rc and exports
/// `$EDITOR`/`$VISUAL` (the overlay's own `/bin/sh` reads no user config); it then `exec`s a POSIX `/bin/sh` that
/// resolves `${VISUAL:-${EDITOR:-vi}}`, which fish could not parse itself. The POSIX text and the path ride in
/// single quotes both POSIX shells and fish pass verbatim, the path as the inner shell's `$1`, so spaces and quotes
/// survive. `$SHELL` must accept `-ilc` (sh, bash, zsh and fish do; csh and tcsh do not), and a non-exported editor
/// variable falls back to `vi`.
#[must_use]
pub fn posix_editor_command(path: &str) -> String {
    let inner = r#"${VISUAL:-${EDITOR:-vi}} "$1""#;
    let via_posix = format!(
        "exec /bin/sh -c {} ngterm-config-edit {}",
        single_quoted(inner),
        single_quoted(path)
    );
    format!("${{SHELL:-/bin/sh}} -ilc {}", single_quoted(&via_posix))
}

/// The `cmd` line that opens `path` in the user's editor on Windows: `visual`, else `editor` (an empty value counts as
/// unset), the value a command line as written (`code --wait`, a quoted program path) followed by the quoted path, as
/// `${VISUAL:-${EDITOR:-vi}} "$1"` runs it on Unix; else Notepad, waited for (`start "" /wait`), so the overlay
/// closes, and the file reloads, only once Notepad does.
///
/// - No login shell runs first: Windows has no `$SHELL`, and a user's `VISUAL` and `EDITOR` come from the registry's
///   user and system environment, which the app inherits, not from a shell's rc file. They are read from the app's
///   environment, the one the overlay's program inherits, so `cmd` never parses a conditional around them.
/// - Notepad, not the file's default handler: a `.conf` file has none by default (Windows asks which program should
///   open it), and only a program the overlay waits for lets the editor's exit reload the file. A console editor
///   (`vim`, `nvim`, `hx`, `micro`) set in `VISUAL` or `EDITOR` runs in the overlay's terminal as on Unix.
/// - A Windows path holds no `"`, so the quoted path survives `cmd` as written.
#[must_use]
pub fn windows_editor_command(path: &str, visual: Option<&str>, editor: Option<&str>) -> String {
    let chosen = [visual, editor]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| !value.is_empty());
    match chosen {
        Some(editor) => format!("{editor} \"{path}\""),
        None => format!("start \"\" /wait notepad.exe \"{path}\""),
    }
}

/// POSIX single quoting: wrapped in `'…'`, each embedded `'` written `'\''` (fish reads it the same way).
fn single_quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}
