// ngterm-pi-status-extension
//
// Pi lifecycle extension installed by ngterm's Help ▸ Install Agent Status Hooks… command. It reports the status of
// Pi, and it gives the mail of the pane to Pi (ngterm-agent-mail). It uses the installed ngterm wrappers for session,
// pane, socket, and CLI resolution, so it is a harmless no-op outside ngterm.

import { homedir } from "node:os";
import { dirname, join } from "node:path";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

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

  pi.on("agent_start", async () => {
    await report(["active", "--blink"]);
  });

  // `agent_settled` waits for automatic retries, compaction retries, and queued continuations.
  pi.on("agent_settled", async () => {
    await report(["completed", "--auto-reset"]);
  });

  mail(pi, adapter(join(dirname(wrapper), "ngterm-agent-mail.sh")), windows);
}

// The mail of the pane (`ngtermctl msg send`) goes to the interactive Pi of the pane as a user message. A waiter
// (`ngterm-agent-mail pi --wait`) reads the mailbox and removes nothing. The text goes to Pi as a steer: in a turn Pi
// adds it after the tool calls, and an idle Pi starts a turn with it. When Pi records the message, `--ack` removes it.
// Thus mail that Pi refuses, or drops when it stops, stays in the mailbox. No handler waits for the mail.
const OWNER = "NGTERM_PI_MAIL_PID";
const RETRY_MS = 1_000;
const MAX_RETRY_MS = 30_000;
const REFUSAL_MS = 3_000;

type Delivery = { ids: string[]; text: string };

function mail(pi: ExtensionAPI, [program, prefix]: [string, string[]], windows: boolean) {
  const inPane = Boolean(process.env.NGTERM_SESSION_ID && process.env.NGTERM_PANE_ID);
  // A Pi that the Pi of the pane starts inherits this marker and takes no mail.
  const owner = process.env[OWNER];
  if (!inPane || (owner !== undefined && owner !== String(process.pid))) return;
  process.env[OWNER] = String(process.pid);

  let active = false;
  let idle: () => boolean = () => false;
  let waiter: AbortController | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let refusal: ReturnType<typeof setTimeout> | undefined;
  let inFlight: Delivery | undefined;
  let unacked: string[] = [];
  let retry = 0;

  function later(delay: number) {
    clearTimeout(timer);
    if (active) timer = setTimeout(() => void next(), delay);
  }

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

  async function next() {
    timer = undefined;
    if (!active || waiter) return;
    if (unacked.length > 0) {
      const ids = [...unacked];
      const result = await run(["--ack", ...ids], { timeout: windows ? 10_000 : 5_000 });
      if (result?.code !== 0) return backOff();
      unacked = unacked.filter((id) => !ids.includes(id));
      return later(0);
    }
    const controller = new AbortController();
    waiter = controller;
    const result = await run(["--wait", "--agent-pid", String(process.pid)], { signal: controller.signal });
    if (waiter !== controller) return;
    waiter = undefined;
    const found = result?.code === 0 ? parse(result.stdout) : undefined;
    if (!found) return backOff();
    retry = 0;
    deliver(found);
  }

  function deliver(found: Delivery) {
    if (!active) return;
    inFlight = found;
    try {
      pi.sendUserMessage(found.text, { deliverAs: "steer" });
    } catch {
      inFlight = undefined;
      return backOff();
    }
    // An idle Pi that refuses the text starts no turn, so no `message_start` or `agent_settled` comes.
    clearTimeout(refusal);
    refusal = setTimeout(() => {
      if (inFlight === found && idle()) dropped();
    }, REFUSAL_MS);
  }

  function dropped() {
    inFlight = undefined;
    backOff();
  }

  pi.on("session_start", (_event, ctx) => {
    if (ctx.mode !== "tui") return;
    active = true;
    idle = () => ctx.isIdle();
    later(0);
  });

  pi.on("message_start", (event) => {
    if (!inFlight || event.message.role !== "user" || textOf(event.message.content) !== inFlight.text) return;
    unacked.push(...inFlight.ids);
    inFlight = undefined;
    clearTimeout(refusal);
    later(0);
  });

  // A steer that the run did not take (Esc puts it back in the editor) goes again later.
  pi.on("agent_settled", () => {
    if (inFlight) dropped();
  });

  pi.on("session_shutdown", () => {
    active = false;
    waiter?.abort();
    waiter = undefined;
    clearTimeout(timer);
    clearTimeout(refusal);
    inFlight = undefined;
    if (unacked.length > 0) void run(["--ack", ...unacked], { timeout: 5_000 });
    unacked = [];
  });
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
