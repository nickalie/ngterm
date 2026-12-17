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
// The ids that Pi recorded and the mailbox still holds. They stay in the process, so the next session of the same Pi
// removes them before it reads the mailbox again.
const UNACKED = Symbol.for("ngterm-agent-mail.unacked");
const RETRY_MS = 1_000;
const MAX_RETRY_MS = 30_000;
const REFUSAL_MS = 3_000;
const STARTUP_MS = 5_000;
const PARKED_MS = 30_000;

type Delivery = { ids: string[]; text: string };

function mail(pi: ExtensionAPI, [program, prefix]: [string, string[]], windows: boolean) {
  const inPane = Boolean(process.env.NGTERM_SESSION_ID && process.env.NGTERM_PANE_ID);
  // A Pi that the Pi of the pane starts inherits this marker and takes no mail.
  const owner = process.env[OWNER];
  if (!inPane || (owner !== undefined && owner !== String(process.pid))) return;
  process.env[OWNER] = String(process.pid);

  const store = globalThis as { [UNACKED]?: string[] };
  const ackTimeout = windows ? 10_000 : 5_000;
  let active = false;
  let starting = false;
  let idle: () => boolean = () => false;
  let waiter: AbortController | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let refusal: ReturnType<typeof setTimeout> | undefined;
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

  async function next() {
    timer = undefined;
    starting = false;
    if (!active || waiter) return;
    if (unacked().length > 0) return (await acknowledge()) ? later(0) : backOff();
    const controller = new AbortController();
    waiter = controller;
    const result = await run(["--wait", "--agent-pid", String(process.pid)], { signal: controller.signal });
    if (waiter !== controller) return;
    waiter = undefined;
    const found = result?.code === 0 ? parse(result.stdout) : undefined;
    if (found) deliver(found);
    else backOff();
  }

  function deliver(delivery: Delivery) {
    if (!active) return;
    inFlight = delivery;
    try {
      pi.sendUserMessage(delivery.text, { deliverAs: "steer" });
    } catch {
      inFlight = undefined;
      return backOff();
    }
    check(delivery);
  }

  // An idle Pi that refuses the text (no model, a compaction) starts no run, so no event tells it. Pi is not idle
  // while it compacts, thus the check repeats until Pi records the text or is idle without it.
  function check(delivery: Delivery, delay = REFUSAL_MS) {
    clearTimeout(refusal);
    refusal = setTimeout(() => {
      if (inFlight !== delivery) return;
      if (idle()) dropped();
      else check(delivery, delay);
    }, delay);
  }

  function dropped() {
    inFlight = undefined;
    clearTimeout(refusal);
    backOff();
  }

  // At startup Pi sends the prompt of its command line after this event, and mail that starts a run first makes Pi
  // refuse that prompt. Thus the first read waits for that run or for STARTUP_MS.
  pi.on("session_start", (event, ctx) => {
    if (ctx.mode !== "tui") return;
    active = true;
    idle = () => ctx.isIdle();
    starting = event.reason === "startup";
    later(starting ? STARTUP_MS : 0);
  });

  pi.on("agent_start", () => {
    if (starting) later(0);
  });

  // Another extension can change the text of the input, for example add a prefix. The recorded text then holds it.
  pi.on("message_start", (event) => {
    if (!inFlight || event.message.role !== "user" || !textOf(event.message.content).includes(inFlight.text)) return;
    store[UNACKED] = [...unacked(), ...inFlight.ids];
    inFlight = undefined;
    clearTimeout(refusal);
    retry = 0;
    later(0);
  });

  // Esc puts a queued steer in the editor, and the user sends it or deletes it: it does not go again at once. A run
  // that ends without the steer, or a Pi idle for PARKED_MS without it, gives it back, and it goes again.
  pi.on("agent_settled", (event) => {
    if (!inFlight) return;
    if (event.aborted) check(inFlight, PARKED_MS);
    else dropped();
  });

  // Pi waits for this handler, so it quits or starts its next session only after the ack.
  pi.on("session_shutdown", async () => {
    active = false;
    starting = false;
    waiter?.abort();
    waiter = undefined;
    clearTimeout(timer);
    clearTimeout(refusal);
    inFlight = undefined;
    if (unacked().length > 0) await acknowledge();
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
