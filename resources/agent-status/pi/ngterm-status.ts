// ngterm-pi-status-extension
//
// Pi lifecycle extension installed by ngterm's Help ▸ Install Agent Status Hooks… command. It reports the status of
// Pi, it keeps the pane's restore pin and agent record on the session Pi is in (ngterm-agent-restore), and it gives the
// mail of the pane to Pi (ngterm-agent-mail). It uses the installed ngterm wrappers for session, pane, socket, and CLI
// resolution, so it is a harmless no-op outside ngterm.

import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

export default function (pi: ExtensionAPI) {
  const wrapper = join(homedir(), ".config", "ngterm", "agent-status", "ngterm-agent-status.sh");
  const windows = process.platform === "win32";
  // Windows has no POSIX shell to run a wrapper: Windows PowerShell runs the package's PowerShell form beside it
  function adapter(script: string): [string, string[]] {
    return windows
      ? [
          "powershell.exe",
          ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", script.replace(/\.sh$/, ".ps1")],
        ]
      : [script, []];
  }

  // Each call starts after the call before it ends, so a slow call cannot put an old status over a new one. On
  // Windows a cold powershell.exe needs 3 to 4 s while the GUI and the agent run, so the call gets 10 s and the
  // handler does not wait for it: the turn continues at once. On other systems the handler waits, as before.
  const [program, prefix] = adapter(wrapper);
  let last: Promise<void> = Promise.resolve();
  function report(args: string[]): Promise<void> {
    if (!process.env.NGTERM_SESSION_ID) return Promise.resolve();
    // Status reporting is advisory and must never interrupt Pi's agent loop or stop the calls after it.
    last = last
      .then(() => pi.exec(program, [...prefix, ...args], { timeout: windows ? 10_000 : 1_000 }))
      .then(
        () => {},
        () => {},
      );
    return windows ? Promise.resolve() : last;
  }

  // `ctx.isIdle()` is also false during a manual /compact, which is no turn and ends with no `agent_settled`.
  let running = false;
  let prompting = false;
  const inTurn = (ctx: ExtensionContext) => running && !ctx.isIdle();

  pi.on("before_agent_start", () => {
    running = true;
  });

  pi.on("agent_start", async () => {
    running = true;
    prompting = false;
    await report(["active", "--blink"]);
  });

  // An extension's dialog holds the turn until the user answers it. One that the user opened between turns does not.
  pi.on("ui_prompt_start", async (_event, ctx) => {
    if (!inTurn(ctx)) return;
    prompting = true;
    await report(["blocked"]);
  });

  pi.on("ui_prompt_end", async (_event, ctx) => {
    if (!prompting) return;
    prompting = false;
    if (inTurn(ctx)) await report(["active", "--blink"]);
  });

  // `agent_settled` waits for automatic retries, compaction retries, and queued continuations.
  pi.on("agent_settled", async () => {
    running = false;
    prompting = false;
    await report(["completed", "--auto-reset"]);
  });

  // A `pi -p` keeps its `completed`, which says that the run ended. Pi exits after this handler, so it waits for the
  // calls on Windows too.
  pi.on("session_shutdown", async (event, ctx) => {
    if (event.reason !== "quit" || ctx.mode !== "tui") return;
    void report(["idle"]);
    await last;
  });

  const owns = ownsPane();
  if (owns) session(pi, adapter(join(dirname(wrapper), "ngterm-agent-restore.sh")), windows);
  if (owns) mail(pi, adapter(join(dirname(wrapper), "ngterm-agent-mail.sh")), windows);
}

// The Pi that a Pi of the pane starts inherits this marker, and takes neither the mail nor the session of the pane.
const OWNER = "NGTERM_PI_MAIL_PID";

function ownsPane(): boolean {
  if (!process.env.NGTERM_SESSION_ID || !process.env.NGTERM_PANE_ID) return false;
  const owner = process.env[OWNER];
  if (owner !== undefined && owner !== String(process.pid)) return false;
  process.env[OWNER] = String(process.pid);
  return true;
}

// The session of the interactive Pi goes to the restore adapter, as the hooks of Claude Code do it: the payload is JSON
// on stdin, which pi.exec cannot write. Each call starts after the call before it ends. The turn never waits; only the
// end of a session does, because Pi can exit after it.
function session(pi: ExtensionAPI, [program, prefix]: [string, string[]], windows: boolean) {
  const timeout = windows ? 10_000 : 5_000;
  const flags = launchFlags(process.argv.slice(2), windows);
  let last: Promise<void> = Promise.resolve();

  // A Pi that starts with a new session leaves the pin of another one until its first prompt: the pin can have started it,
  // after a signal or a crash ended the session that it names. Pi writes the file of a session at its first message.
  let fresh = false;

  function tell(event: string, ctx: ExtensionContext, reason?: string): Promise<void> {
    const file = ctx.mode === "tui" ? ctx.sessionManager.getSessionFile() : undefined;
    if (!file) return Promise.resolve();
    if (event === "start") fresh = (!reason || reason === "startup" || reason === "reload") && !existsSync(file);
    const source = fresh && event !== "end" ? "startup" : undefined;
    if (event !== "start") fresh = false;
    const payload = JSON.stringify({
      session_id: ctx.sessionManager.getSessionId(),
      transcript_path: file,
      cwd: ctx.cwd,
      flags,
      source,
      reason: event === "end" ? reason : undefined,
    });
    last = last.then(() => feed(program, [...prefix, "pi", event], payload, timeout));
    return last;
  }

  // Pi says `quit` also when a signal or a lost terminal ends it, as when ngterm closes the pane. The pin must survive
  // that, so only the user's own quit is told as one. Pi waits for the abort of the turn before it ends the session, so
  // these listeners run first.
  let killed = false;
  const kill = () => {
    killed = true;
  };
  const signals = windows ? ["SIGTERM", "SIGHUP", "SIGBREAK"] : ["SIGTERM", "SIGHUP"];
  const streams = [process.stdin, process.stdout, process.stderr];

  pi.on("session_start", (event, ctx) => {
    if (ctx.mode !== "tui") return;
    for (const signal of signals) process.on(signal, kill);
    for (const stream of streams) stream.on("error", kill);
    void tell("start", ctx, event.reason);
  });
  // ngterm can restart under a running Pi, and learns the session again here.
  pi.on("agent_start", (_event, ctx) => void tell("prompt", ctx));
  pi.on("session_shutdown", async (event, ctx) => {
    await tell("end", ctx, killed ? "killed" : event.reason);
    if (killed) return;
    for (const signal of signals) process.off(signal, kill);
    for (const stream of streams) stream.off("error", kill);
  });
}

// The flags of the command line that a resumed Pi must have too: without them it has other tools, resources or
// instructions, possibly more access, or looks in another directory. This is Pi's own list for its resume command, with
// the session directory that command also names. The flag of an extension can limit Pi too, so each flag that is in none
// of these lists is repeated. `--offline` and `--agent-dir` come from the variables that Pi sets for them, which the user
// can also set for one Pi alone.
const words = (list: string) => new Set(list.split(" "));
const FLAGS = words(
  "--no-tools -nt --no-builtin-tools -nbt --no-extensions -ne --no-mcp --no-skills -ns --no-prompt-templates -np " +
    "--no-themes --no-context-files -nc --approve -a --no-approve -na",
);
const VALUE_FLAGS = words(
  "--tools -t --exclude-tools -xt --extension -e --skill --prompt-template --theme --system-prompt " +
    "--append-system-prompt --models --session-dir",
);
const DROPPED = words("--help --version --continue --resume --no-session --print --verbose --list-models --offline");
const DROPPED_WITH_VALUE = words(
  "--mode --provider --model --api-key --name -n --session --session-id --fork --thinking --export --tui-mode " +
    "--use-theme --agent-dir",
);

// The flags as text for the shell of the pane, or undefined when no quotes hold one of them.
function launchFlags(args: string[], windows: boolean): string | undefined {
  const kept: string[] = [];
  for (let at = 0; at < args.length && args[at] !== "--"; at++) {
    const flag = args[at];
    const value = args[at + 1];
    if (DROPPED_WITH_VALUE.has(flag)) {
      at++;
    } else if (FLAGS.has(flag)) {
      kept.push(flag);
    } else if (VALUE_FLAGS.has(flag) && value !== undefined) {
      kept.push(flag, value);
      at++;
    } else if (flag.startsWith("--") && !DROPPED.has(flag)) {
      kept.push(flag);
      // Pi reads the value of an extension's flag so
      if (flag.includes("=") || value === undefined || /^[-@]/.test(value)) continue;
      kept.push(value);
      at++;
    }
  }
  if (/^(1|true|yes)$/i.test(process.env.PI_OFFLINE ?? "")) kept.push("--offline");
  const directory = agentDirectory();
  if (directory) kept.push("--agent-dir", directory);
  const quoted = kept.map((word) => (/^--?[\w-]+$/.test(word) ? word : quote(word, windows)));
  return quoted.includes(undefined) ? undefined : quoted.join(" ");
}

// The directory of Pi's settings and credentials when one is named, also the default one: the shell of the restored pane
// can export another.
function agentDirectory(): string | undefined {
  const named = process.env.PI_CODING_AGENT_DIR;
  if (!named) return undefined;
  return resolve(named.replace(/^~(?=$|[\\/])/, homedir()));
}

// On Windows the pane can run PowerShell, Git Bash or Command Prompt. Only double quotes hold a word in each of them, so
// single quotes, which Command Prompt does not know, are for a word with a character that double quotes expand or end
// at. PowerShell takes typographic quotes as quotes too.
function quote(word: string, windows: boolean): string | undefined {
  if (/["\p{Cc}]/u.test(word)) return undefined;
  if (windows && !/[$`%!\u201c-\u201e]|\\\\|\\$/.test(word)) return `"${word}"`;
  return (windows ? /['\u2018-\u201b]/ : /['\u2018-\u201b\\]/).test(word) ? undefined : `'${word}'`;
}

function feed(program: string, args: string[], input: string, timeout: number): Promise<void> {
  return new Promise((resolve) => {
    try {
      const child = spawn(program, args, { stdio: ["pipe", "ignore", "ignore"], timeout, windowsHide: true });
      child.on("error", () => resolve());
      child.on("close", () => resolve());
      child.stdin.on("error", () => {});
      child.stdin.end(input);
    } catch {
      resolve();
    }
  });
}

// The mail of the pane (`ngtermctl msg send`) goes to the interactive Pi of the pane as a user message. A waiter
// (`ngterm-agent-mail pi --wait`) reads the mailbox and removes nothing. The text goes to Pi as a steer: in a turn Pi
// adds it after the tool calls, and an idle Pi starts a turn with it. When a model answers the message, `--ack` removes
// it. Thus mail that Pi refuses, or drops when it stops, or records in a session that the user leaves before an answer,
// stays in the mailbox for the next session. The recorded message holds the ids of its mail, so each branch and each copy
// of the session shows which mail it has and if a model answered it. No handler waits for the mail.

// The ids that a model answered and the mailbox still holds. They stay in the process, so the next session of the same Pi
// removes them before it reads the mailbox again.
const UNACKED = Symbol.for("ngterm-agent-mail.unacked");
const RETRY_MS = 1_000;
const MAX_RETRY_MS = 30_000;
const CHECK_MS = 3_000;
// Pi stays idle while it runs the input handlers and checks the auth of a sent prompt.
const SENT_MS = 10_000;
const STARTUP_MS = 5_000;
const PARKED_MS = 30_000;

type Delivery = { ids: string[]; text: string };
type RecordedMessage = { role: string; stopReason?: string; ngtermMail?: string[] };

function mail(pi: ExtensionAPI, [program, prefix]: [string, string[]], windows: boolean) {
  const store = globalThis as { [UNACKED]?: string[] };
  const ackTimeout = windows ? 10_000 : 5_000;
  let active = false;
  let starting = false;
  let idle: () => boolean = () => false;
  let editorText: () => string = () => "";
  let held: () => string[] = () => [];
  let waiter: AbortController | undefined;
  // The one timer: the next read, or the check of the delivery in flight.
  let timer: ReturnType<typeof setTimeout> | undefined;
  let inFlight: Delivery | undefined;
  let retry = 0;

  const unacked = () => store[UNACKED] ?? [];

  function later(delay: number) {
    clearTimeout(timer);
    if (active) timer = setTimeout(() => void next(), delay);
  }

  // The delay grows until Pi records a message, so mail that Pi refuses again and again goes less often.
  function backOff() {
    retry = Math.min(Math.max(retry * 2, RETRY_MS), MAX_RETRY_MS);
    later(retry);
  }

  async function run(args: string[], options: { signal?: AbortSignal; timeout?: number }) {
    try {
      return await pi.exec(program, [...prefix, "pi", ...args], options);
    } catch {
      return undefined;
    }
  }

  async function acknowledge(): Promise<boolean> {
    const ids = [...unacked()];
    const result = await run(["--ack", ...ids], { timeout: ackTimeout });
    if (result?.code !== 0) return false;
    store[UNACKED] = unacked().filter((id) => !ids.includes(id));
    return true;
  }

  function giveBack() {
    inFlight = undefined;
    backOff();
  }

  // Esc puts a queued steer in the editor, and /tree and /fork put the selected message there.
  const inEditor = (delivery: Delivery) => editorText().includes(delivery.text);
  // Pi holds a delivery while it runs or compacts, and while its editor holds the text.
  const holds = (delivery: Delivery) => !idle() || inEditor(delivery);

  function stopWaiter() {
    waiter?.abort();
    waiter = undefined;
  }

  // A delivery is in flight until Pi records it or gives it back. An idle Pi that refuses the text (no model) starts
  // no run, so no event tells it. Thus the check repeats until Pi no longer holds it.
  async function next() {
    timer = undefined;
    starting = false;
    if (!active || waiter) return;
    if (inFlight) return holds(inFlight) ? later(CHECK_MS) : giveBack();
    if (unacked().length > 0) return (await acknowledge()) ? later(0) : backOff();
    const ids = held();
    if (ids.length > 0 && !idle()) return later(CHECK_MS);
    const controller = new AbortController();
    waiter = controller;
    const except = ids.length > 0 ? ["--except", ...ids] : [];
    const result = await run(["--wait", "--agent-pid", String(process.pid), ...except], { signal: controller.signal });
    if (waiter !== controller) return;
    waiter = undefined;
    inFlight = result?.code === 0 ? parse(result.stdout) : undefined;
    if (!inFlight) return backOff();
    if (inEditor(inFlight)) return later(CHECK_MS);
    try {
      pi.sendUserMessage(inFlight.text, { deliverAs: "steer" });
    } catch {
      return giveBack();
    }
    later(SENT_MS);
  }

  // At startup Pi sends the prompt of its command line after this event, and mail that starts a run first makes Pi
  // refuse that prompt. Thus the first read waits for that run or for STARTUP_MS.
  pi.on("session_start", (event, ctx) => {
    if (ctx.mode !== "tui") return;
    active = true;
    idle = () => ctx.isIdle();
    editorText = () => ctx.ui.getEditorText();
    held = () => unansweredIn(ctx);
    starting = event.reason === "startup";
    later(starting ? STARTUP_MS : 0);
  });

  pi.on("agent_start", () => {
    if (starting) later(0);
  });

  // Another extension can change the text of the input, for example add a prefix. The recorded text then holds it.
  pi.on("message_end", ({ message }) => {
    if (!inFlight || message.role !== "user" || !textOf(message.content).includes(inFlight.text)) return;
    const { ids } = inFlight;
    inFlight = undefined;
    retry = 0;
    later(CHECK_MS);
    return { message: { ...message, ngtermMail: ids } };
  });

  // Pi adds the message to the session after this event, so the session does not have the answer yet.
  pi.on("message_end", ({ message }) => {
    if (!active || !isAnswer(message)) return;
    const ids = held();
    if (ids.length === 0) return;
    store[UNACKED] = [...unacked(), ...ids];
    if (inFlight) return;
    stopWaiter();
    later(0);
  });

  // After Esc the user sends the steer from the editor or deletes it: a deleted steer goes again after PARKED_MS.
  pi.on("agent_settled", (event) => {
    if (inFlight && event.aborted) later(PARKED_MS);
    if (active && !inFlight && held().length > 0) later(0);
  });

  // The user can go to a branch of the session that does not have the mail.
  pi.on("session_tree", () => {
    if (!active || inFlight) return;
    stopWaiter();
    later(0);
  });

  // Pi waits for this handler, so it quits or starts its next session only after the ack.
  pi.on("session_shutdown", async () => {
    active = false;
    starting = false;
    stopWaiter();
    clearTimeout(timer);
    inFlight = undefined;
    if (unacked().length > 0) await acknowledge();
  });
}

function isAnswer(message: RecordedMessage): boolean {
  return message.role === "assistant" && message.stopReason !== "aborted" && message.stopReason !== "error";
}

// The ids of the mail that the branch of the session has and no model answered.
function unansweredIn(ctx: ExtensionContext): string[] {
  let ids: string[] = [];
  for (const entry of ctx.sessionManager.getBranch()) {
    if (entry.type !== "message") continue;
    const message = entry.message as RecordedMessage;
    if (isAnswer(message)) ids = [];
    else ids.push(...(message.ngtermMail ?? []));
  }
  return ids;
}

function parse(stdout: string): Delivery | undefined {
  try {
    const value = JSON.parse(stdout.trim());
    if (Array.isArray(value?.ids) && value.ids.length > 0 && typeof value.text === "string") return value;
  } catch {}
  return undefined;
}

function textOf(content: unknown): string {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content
    .filter((part) => part?.type === "text")
    .map((part) => part.text)
    .join("");
}
