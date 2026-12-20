//! Pi's session file (`<agent dir>/sessions/<project>/<time>_<session-id>.jsonl`, read as Pi 1.10.0 writes it; its
//! `docs/session-format.md` describes it): one JSON object per line, `type` naming it.
//!
//! - `session`, the first line, names the conversation and its working directory; `model_change` its model, and an
//!   `assistant` message does while none is known.
//! - `message` lines hold a message by its `role`: a `user` prompt (a `/skill:name` one shows as that command, not as
//!   the skill's text Pi puts in its place); an `assistant` reply with `text`, `thinking` and `toolCall` blocks; a
//!   `toolResult`, which completes its call; a `bashExecution`, a command the user ran with `!`. A reply that was
//!   aborted or failed ends with a notice, and its calls, which Pi does not run, as errors.
//! - `compaction` and `branch_summary` are notices; a `custom_message` an extension shows the user is one too.
//!
//! The entries form a tree (`id`, `parentId`), and `/tree` goes on from an older entry in the same file. The chat shows
//! the lines as they were written, the branch left included.

use std::collections::HashMap;

use serde_json::Value;

use super::event::{CONVERSATION_ID, DIFF_CAP, OUTPUT_CAP};
use super::{
    AgentKind, ChatEvent, EventBody, Line, NoticeKind, Out, Tool, ToolKind, ToolStatus, TranscriptParser, cap,
    compaction, decode_line, finish, non_empty, notice, question, str_at, title_line, unified, untitled_tool,
};

/// Line types the chat has no use for.
const IGNORED: &[&str] = &[
    "context_edit",
    "custom",
    "label",
    "session_info",
    "thinking_level_change",
    "usage",
];

/// Message roles the chat has no use for: the prompt and tools, and what other line types already show.
const IGNORED_ROLES: &[&str] = &["branchSummary", "compactionSummary", "custom", "system"];

/// The question tool Pi's extensions offer under this name, its input Claude's `AskUserQuestion`'s.
const ASK_USER_QUESTION: &str = "ask_user_question";

/// Reads a Pi session file, one line at a time.
#[derive(Debug, Default)]
pub struct PiParser {
    conversation: Option<Conversation>,
    /// Calls with no result yet, by id.
    pending: HashMap<String, EventBody>,
}

#[derive(Debug)]
struct Conversation {
    id: String,
    cwd: Option<String>,
    model: Option<String>,
}

impl PiParser {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl TranscriptParser for PiParser {
    fn parse_line(&mut self, line: &[u8], cursor: u64) -> Vec<ChatEvent> {
        let mut out = Out::new(cursor, None, None);
        match decode_line(line, cursor) {
            Line::Blank => {}
            Line::Unknown(event) => out.push(event.id, event.body),
            Line::Entry(entry) => self.entry(&entry, &mut out),
        }
        out.events
    }
}

impl PiParser {
    fn entry(&mut self, entry: &Value, out: &mut Out) {
        let id = str_at(entry, "/id").map_or_else(|| out.line_id(), str::to_owned);
        match str_at(entry, "/type").unwrap_or_default() {
            "session" => self.session(entry, id, out),
            "model_change" => self.model(str_at(entry, "/modelId"), out),
            "message" => self.message(entry, id, out),
            "compaction" => out.push(id, compaction(non_empty(entry, "/summary").map(str::to_owned))),
            "branch_summary" => {
                let summary = non_empty(entry, "/summary").map(str::to_owned);
                out.push(id, notice(NoticeKind::Summary, "Branch summarized", summary));
            }
            "custom_message" => custom_message(entry, id, out),
            kind if IGNORED.contains(&kind) => {}
            kind => out.push(id, EventBody::Unknown { entry: kind.to_owned() }),
        }
    }

    fn session(&mut self, entry: &Value, id: String, out: &mut Out) {
        self.conversation = Some(Conversation {
            id,
            cwd: str_at(entry, "/cwd").map(str::to_owned),
            model: None,
        });
        self.announce(out);
    }

    fn model(&mut self, model: Option<&str>, out: &mut Out) {
        let Some(conversation) = &mut self.conversation else {
            return;
        };
        if model.is_some() && conversation.model.as_deref() != model {
            conversation.model = model.map(str::to_owned);
            self.announce(out);
        }
    }

    fn announce(&self, out: &mut Out) {
        if let Some(conversation) = &self.conversation {
            let body = EventBody::Conversation {
                agent: AgentKind::Pi,
                conversation_id: conversation.id.clone(),
                cwd: conversation.cwd.clone(),
                model: conversation.model.clone(),
            };
            out.push(CONVERSATION_ID, body);
        }
    }

    fn message(&mut self, entry: &Value, id: String, out: &mut Out) {
        let message = entry.get("message").unwrap_or(&Value::Null);
        match str_at(message, "/role").unwrap_or_default() {
            "user" => user(message, id, out),
            "assistant" => self.assistant(message, &id, out),
            "toolResult" => self.tool_result(message, out),
            "bashExecution" => bash_execution(message, id, out),
            role if IGNORED_ROLES.contains(&role) => {}
            role => out.push(
                id,
                EventBody::Unknown {
                    entry: format!("message:{role}"),
                },
            ),
        }
    }

    fn assistant(&mut self, message: &Value, id: &str, out: &mut Out) {
        // The selected model can be a virtual one, whose replies name the model that answered.
        if self.conversation.as_ref().is_some_and(|known| known.model.is_none()) {
            self.model(non_empty(message, "/model"), out);
        }
        let stopped = match str_at(message, "/stopReason") {
            Some("aborted") => Some((NoticeKind::Interrupt, "Operation aborted")),
            Some("error") => Some((NoticeKind::ApiError, "API error")),
            _ => None,
        };
        for (index, block) in blocks(message).iter().enumerate() {
            let id = format!("{id}#{index}");
            match str_at(block, "/type").unwrap_or_default() {
                "text" => {
                    let text = str_at(block, "/text").unwrap_or_default().to_owned();
                    out.push(id, EventBody::Assistant { text });
                }
                "thinking" => {
                    let text = str_at(block, "/thinking").unwrap_or_default().to_owned();
                    out.push(id, EventBody::Thinking { text });
                }
                "toolCall" => self.tool_call(block, stopped.is_some(), out),
                kind => out.push(
                    id,
                    EventBody::Unknown {
                        entry: format!("assistant:{kind}"),
                    },
                ),
            }
        }
        if let Some((kind, text)) = stopped {
            let text = non_empty(message, "/errorMessage").unwrap_or(text);
            out.push(id, notice(kind, text, None));
        }
    }

    fn tool_call(&mut self, block: &Value, stopped: bool, out: &mut Out) {
        let Some(id) = str_at(block, "/id") else { return };
        let name = str_at(block, "/name").unwrap_or_default();
        let input = block.get("arguments").unwrap_or(&Value::Null);
        let status = if stopped {
            ToolStatus::Error
        } else {
            ToolStatus::Running
        };
        let body = if name == ASK_USER_QUESTION {
            let mut question = question(input);
            question.status = status;
            EventBody::Question(question)
        } else {
            EventBody::Tool(called(name, input, status))
        };
        self.pending.insert(id.to_owned(), body.clone());
        out.push(id, body);
    }

    /// Completes a call, or shows its result alone when the call is not in the window.
    fn tool_result(&mut self, message: &Value, out: &mut Out) {
        let Some(id) = str_at(message, "/toolCallId") else {
            return;
        };
        let status = if message.get("isError").and_then(Value::as_bool) == Some(true) {
            ToolStatus::Error
        } else {
            ToolStatus::Ok
        };
        let output = text_of(message);
        let name = str_at(message, "/toolName").unwrap_or_default();
        let mut tool = match self.pending.remove(id) {
            Some(EventBody::Question(mut question)) => {
                question.status = status;
                question.output = Some(cap(&output, OUTPUT_CAP).0);
                out.push(id, EventBody::Question(question));
                return;
            }
            Some(EventBody::Tool(tool)) => tool,
            _ => Tool {
                name: name.to_owned(),
                ..untitled_tool(tool_kind(name), status)
            },
        };
        finish(&mut tool, status, &output);
        // The patch `edit` made has the file's own line numbers, which its input does not.
        if let Some(patch) = non_empty(message, "/details/patch") {
            set_diff(&mut tool, patch);
        }
        out.push(id, EventBody::Tool(tool));
    }
}

fn user(message: &Value, id: String, out: &mut Out) {
    let images = blocks(message)
        .iter()
        .filter(|block| str_at(block, "/type") == Some("image"))
        .count();
    let text = text_of(message);
    if text.is_empty() && images == 0 {
        return;
    }
    let body = EventBody::User {
        text: skill_command(&text).unwrap_or(text),
        images: u32::try_from(images).ok().filter(|images| *images > 0),
    };
    out.push(id, body);
}

/// The `/skill:name args` whose skill Pi put in the prompt: `<skill name="…" location="…">`, its text, `</skill>` and,
/// after a blank line, the arguments.
fn skill_command(text: &str) -> Option<String> {
    let (name, rest) = text.strip_prefix("<skill name=\"")?.split_once("\" location=\"")?;
    let (_, after) = rest.split_once("\">\n")?.1.split_once("\n</skill>")?;
    let args = after.trim();
    match args {
        "" => Some(format!("/skill:{name}")),
        _ => after.starts_with("\n\n").then(|| format!("/skill:{name} {args}")),
    }
}

fn bash_execution(message: &Value, id: String, out: &mut Out) {
    let command = str_at(message, "/command").unwrap_or_default();
    let cancelled = message.get("cancelled").and_then(Value::as_bool) == Some(true);
    let failed = message
        .get("exitCode")
        .and_then(Value::as_i64)
        .is_some_and(|code| code != 0);
    let status = if cancelled || failed {
        ToolStatus::Error
    } else {
        ToolStatus::Ok
    };
    let mut tool = Tool {
        name: "bash".to_owned(),
        title: title_line(command),
        ..untitled_tool(ToolKind::Shell, status)
    };
    finish(&mut tool, status, str_at(message, "/output").unwrap_or_default());
    out.push(id, EventBody::Tool(tool));
}

fn custom_message(entry: &Value, id: String, out: &mut Out) {
    let text = text_of(entry);
    if entry.get("display").and_then(Value::as_bool) != Some(true) || text.trim().is_empty() {
        return;
    }
    let title = title_line(text.trim());
    let detail = (title != text.trim()).then_some(text);
    out.push(id, notice(NoticeKind::Summary, &title, detail));
}

fn called(name: &str, input: &Value, status: ToolStatus) -> Tool {
    let kind = tool_kind(name);
    let fields: &[&str] = match kind {
        ToolKind::Shell => &["command"],
        ToolKind::Edit | ToolKind::Read => &["path"],
        ToolKind::Search => &["pattern", "path"],
        ToolKind::Web => &["url", "query"],
        ToolKind::Task | ToolKind::Other => &[],
    };
    let subject = fields
        .iter()
        .find_map(|field| input.get(*field).and_then(Value::as_str));
    let mut tool = Tool {
        name: name.to_owned(),
        title: title_line(subject.unwrap_or(name)),
        ..untitled_tool(kind, status)
    };
    if let Some(diff) = edit_diff(name, input) {
        set_diff(&mut tool, &diff);
    }
    tool
}

/// Pi's built-in tools, and the web and background ones its common extensions add.
fn tool_kind(name: &str) -> ToolKind {
    match name {
        "bash" | "powershell" | "bg_run" => ToolKind::Shell,
        "edit" | "write" => ToolKind::Edit,
        "read" => ToolKind::Read,
        "grep" | "find" | "ls" => ToolKind::Search,
        "web_search" | "web_fetch" => ToolKind::Web,
        _ => ToolKind::Other,
    }
}

fn set_diff(tool: &mut Tool, diff: &str) {
    let (diff, cut) = cap(diff, DIFF_CAP);
    tool.diff = Some(diff);
    if cut {
        tool.truncated = Some(true);
    }
}

/// The unified diff an edit tool's input describes, its line numbers counted from the edited text.
fn edit_diff(name: &str, input: &Value) -> Option<String> {
    let path = str_at(input, "/path").unwrap_or_default();
    match name {
        "write" => Some(unified(path, "", str_at(input, "/content")?)),
        "edit" => {
            let hunks = input.get("edits")?.as_array()?.iter().filter_map(|edit| {
                let (old, new) = (str_at(edit, "/oldText")?, str_at(edit, "/newText")?);
                Some(unified(path, old, new))
            });
            Some(hunks.collect())
        }
        _ => None,
    }
}

fn blocks(message: &Value) -> &[Value] {
    message
        .get("content")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// A message's text: the string, or its text blocks joined.
fn text_of(message: &Value) -> String {
    if let Some(text) = str_at(message, "/content") {
        return text.to_owned();
    }
    let texts: Vec<&str> = blocks(message)
        .iter()
        .filter_map(|block| str_at(block, "/text"))
        .collect();
    texts.join("\n")
}
