//! Runs the mail part of the installed Pi extension (`resources/agent-status/pi/ngterm-status.ts`) under Node's
//! TypeScript loader, with a fake Pi API, a fake `ngterm-agent-mail` adapter and a fake clock, without an agent or a
//! live ngterm instance. `crates/ngterm-ctl/src/agent/mail/pi.rs` tests the CLI side (`agent mail pi`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const NODE_FLAGS: [&str; 2] = ["--experimental-strip-types", "--disable-warning=ExperimentalWarning"];

const HARNESS: &str = r"import assert from 'node:assert/strict';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
const { default: extension } = await import(pathToFileURL(process.env.EXTENSION).href);

// A fake clock: the test fires the timers that the extension sets.
const timers = new Map();
let nextTimer = 1;
globalThis.setTimeout = (fn, delay = 0) => { const id = nextTimer++; timers.set(id, { fn, delay }); return id; };
globalThis.clearTimeout = id => { timers.delete(id); };
const delays = () => [...timers.values()].map(timer => timer.delay).sort((a, b) => a - b);
const flush = async () => { for (let i = 0; i < 20; i++) await new Promise(resolve => setImmediate(resolve)); };
async function fire(delay) {
  const due = [...timers].filter(([, timer]) => timer.delay === delay);
  assert.ok(due.length > 0, `no timer of ${delay} ms, only ${JSON.stringify(delays())}`);
  for (const [id, timer] of due) { timers.delete(id); timer.fn(); }
  await flush();
}

const letter = (ids, text) => JSON.stringify({ ids, text }) + '\n';
const user = text => ({ message: { role: 'user', content: [{ type: 'text', text }] } });

// One Pi in a pane. `exec` fakes the adapters: a mail waiter holds until the test answers it or its signal aborts it,
// an acknowledgement exits with the next code of `ackCodes` (0 when none is left).
function setup({ mode = 'tui', owner, pane = 'pane-1', session = 'session-1', throws = false, ackCodes = [] } = {}) {
  timers.clear();
  delete process.env.NGTERM_PI_MAIL_PID;
  if (owner !== undefined) process.env.NGTERM_PI_MAIL_PID = owner;
  if (pane) process.env.NGTERM_PANE_ID = pane; else delete process.env.NGTERM_PANE_ID;
  if (session) process.env.NGTERM_SESSION_ID = session; else delete process.env.NGTERM_SESSION_ID;
  const handlers = new Map();
  const pi = { calls: [], waits: [], acks: [], sent: [], idle: true, refuse: false };
  extension({
    on(event, handler) { handlers.set(event, [...(handlers.get(event) ?? []), handler]); },
    exec(program, args, options) {
      if (!args.includes('pi')) return Promise.resolve({ stdout: '', stderr: '', code: 0, killed: false });
      pi.calls.push({ program, args, options });
      if (throws) throw new Error('no such program');
      const tail = args.slice(args.indexOf('pi'));
      if (tail[1] === '--ack') {
        pi.acks.push(tail.slice(2));
        return Promise.resolve({ stdout: '', stderr: '', code: ackCodes.shift() ?? 0, killed: false });
      }
      return new Promise(resolve => {
        const wait = { args: tail, options, answer: (stdout, code = 0) => resolve({ stdout, stderr: '', code, killed: false }) };
        options.signal?.addEventListener('abort', () => resolve({ stdout: '', stderr: '', code: 143, killed: true }));
        pi.waits.push(wait);
      });
    },
    sendUserMessage(text, options) {
      if (pi.refuse) throw new Error('refused');
      pi.sent.push({ text, options });
    },
  });
  const ctx = { mode, isIdle: () => pi.idle };
  pi.emit = (type, event = {}) => Promise.all((handlers.get(type) ?? []).map(handler => Promise.resolve(handler({ type, ...event }, ctx))));
  pi.start = async () => { await pi.emit('session_start', { reason: 'startup' }); await flush(); };
  return pi;
}

// True when the promise settles within a short time.
function settles(promise) {
  return Promise.race([promise.then(() => true), new Promise(resolve => setImmediate(() => setImmediate(() => resolve(false))))]);
}

for (const platform of ['linux', 'darwin', 'win32']) {
  Object.defineProperty(process, 'platform', { value: platform, configurable: true });
  const adapter = join(homedir(), '.config', 'ngterm', 'agent-status', 'ngterm-agent-mail.sh');
  const [program, prefix] = platform === 'win32'
    ? ['powershell.exe', ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', adapter.replace(/\.sh$/, '.ps1')]]
    : [adapter, []];

  // Point 1: in a turn the mail goes in as a steer; it is removed only after Pi records it.
  const turn = setup();
  assert.equal(process.env.NGTERM_PI_MAIL_PID, String(process.pid), 'the Pi of the pane marks its children');
  await turn.start();
  await fire(0);
  assert.equal(turn.waits.length, 1);
  assert.equal(turn.calls[0].program, program);
  assert.deepEqual(turn.calls[0].args, [...prefix, 'pi', '--wait', '--agent-pid', String(process.pid)]);
  turn.idle = false;
  turn.waits[0].answer(letter(['m1', 'm2'], 'ngterm mail: 2 messages'));
  await flush();
  assert.deepEqual(turn.sent, [{ text: 'ngterm mail: 2 messages', options: { deliverAs: 'steer' } }]);
  assert.equal(turn.waits.length, 1, 'no second waiter while mail is in flight');
  await fire(3000);
  assert.deepEqual(turn.acks, [], 'a busy Pi keeps its steer queued');
  await turn.emit('message_start', user('a prompt of the user'));
  await turn.emit('message_start', { message: { role: 'assistant', content: [{ type: 'text', text: 'ngterm mail: 2 messages' }] } });
  assert.deepEqual(delays(), []);
  await turn.emit('message_start', user('ngterm mail: 2 messages'));
  await fire(0);
  assert.deepEqual(turn.acks, [['m1', 'm2']]);
  assert.equal(turn.calls.at(-1).program, program);
  await fire(0);
  assert.equal(turn.waits.length, 2, 'the next waiter starts after the ack');

  // Point 2: an idle Pi gets the same steer, which starts a turn.
  const wake = setup();
  await wake.start();
  await fire(0);
  wake.waits[0].answer(letter(['m3'], 'ngterm mail: wake'));
  await flush();
  assert.deepEqual(wake.sent, [{ text: 'ngterm mail: wake', options: { deliverAs: 'steer' } }]);
  await wake.emit('message_start', user('ngterm mail: wake'));
  await fire(0);
  assert.deepEqual(wake.acks, [['m3']]);

  // Point 3: refused text (no run starts), a steer that the run drops, and a stop keep the mail in the mailbox.
  const refused = setup();
  await refused.start();
  await fire(0);
  refused.waits[0].answer(letter(['m4'], 'ngterm mail: refused'));
  await flush();
  await fire(3000);
  await fire(1000);
  assert.equal(refused.waits.length, 2, 'the mail goes again after a refusal');
  refused.waits[1].answer(letter(['m4'], 'ngterm mail: refused'));
  await flush();
  assert.equal(refused.sent.length, 2);
  refused.idle = false;
  await refused.emit('agent_settled');
  assert.deepEqual(refused.acks, [], 'a dropped steer is not acknowledged');
  await fire(1000);
  refused.waits[2].answer(letter(['m4'], 'ngterm mail: refused'));
  await flush();
  await refused.emit('message_start', user('ngterm mail: refused'));
  await fire(0);
  assert.deepEqual(refused.acks, [['m4']], 'the mail is acknowledged one time');

  const thrown = setup();
  await thrown.start();
  await fire(0);
  thrown.refuse = true;
  thrown.waits[0].answer(letter(['m5'], 'ngterm mail: thrown'));
  await flush();
  thrown.refuse = false;
  await fire(1000);
  thrown.waits[1].answer(letter(['m5'], 'ngterm mail: thrown'));
  await flush();
  assert.deepEqual(thrown.sent, [{ text: 'ngterm mail: thrown', options: { deliverAs: 'steer' } }]);

  const failedAck = setup({ ackCodes: [1] });
  await failedAck.start();
  await fire(0);
  failedAck.waits[0].answer(letter(['m6'], 'ngterm mail: ack'));
  await flush();
  await failedAck.emit('message_start', user('ngterm mail: ack'));
  await fire(0);
  assert.equal(failedAck.waits.length, 1, 'no waiter reads the mail again while its ack is open');
  await fire(1000);
  assert.deepEqual(failedAck.acks, [['m6'], ['m6']]);
  await fire(0);
  assert.equal(failedAck.waits.length, 2);

  const stopped = setup({ ackCodes: [1] });
  await stopped.start();
  await fire(0);
  stopped.waits[0].answer(letter(['m7'], 'ngterm mail: one'));
  await flush();
  await stopped.emit('message_start', user('ngterm mail: one'));
  await fire(0);
  await stopped.emit('session_shutdown', { reason: 'reload' });
  assert.deepEqual(stopped.acks, [['m7'], ['m7']], 'a stop sends the open ack one more time');
  assert.deepEqual(delays(), []);

  const queued = setup();
  await queued.start();
  await fire(0);
  queued.idle = false;
  queued.waits[0].answer(letter(['m8'], 'ngterm mail: queued'));
  await flush();
  await queued.emit('session_shutdown', { reason: 'quit' });
  await queued.emit('message_start', user('ngterm mail: queued'));
  await flush();
  assert.deepEqual(queued.acks, [], 'mail that Pi did not record before it stopped stays');
  assert.deepEqual(delays(), []);

  // Point 7: a stop ends the waiter.
  const waiting = setup();
  await waiting.start();
  await fire(0);
  await waiting.emit('session_shutdown', { reason: 'new' });
  await flush();
  assert.equal(waiting.waits[0].options.signal.aborted, true);
  assert.deepEqual(delays(), []);
  assert.equal(waiting.calls.length, 1);

  // Point 5: only the interactive Pi of the pane takes mail.
  for (const mode of ['print', 'json', 'rpc']) {
    const headless = setup({ mode });
    await headless.start();
    assert.deepEqual(delays(), [], mode);
    assert.deepEqual(headless.calls, [], mode);
  }
  const child = setup({ owner: '1' });
  await child.start();
  assert.deepEqual(delays(), []);
  assert.equal(process.env.NGTERM_PI_MAIL_PID, '1');
  const reloaded = setup({ owner: String(process.pid) });
  await reloaded.start();
  assert.deepEqual(delays(), [0], 'a reload of the same Pi takes mail');

  // Point 6: outside ngterm nothing runs; a fault of the mail backs off and never holds a handler.
  for (const [session, pane] of [[null, 'pane-1'], ['session-1', null]]) {
    const outside = setup({ session, pane });
    await outside.start();
    assert.deepEqual(delays(), []);
    assert.deepEqual(outside.calls, []);
  }
  const throwing = setup({ throws: true });
  await throwing.start();
  await fire(0);
  assert.deepEqual(delays(), [1000]);
  await fire(1000);
  assert.deepEqual(delays(), [2000]);
  const garbled = setup();
  await garbled.start();
  await fire(0);
  garbled.waits[0].answer('not json');
  await flush();
  await fire(1000);
  garbled.waits[1].answer('', 1);
  await flush();
  assert.deepEqual(delays(), [2000]);
  for (let delay = 2000; delay < 30000; delay *= 2) {
    await fire(delay);
    garbled.waits.at(-1).answer('');
    await flush();
  }
  assert.deepEqual(delays(), [30000]);
  assert.deepEqual(garbled.sent, []);
  const held = setup();
  await held.start();
  await fire(0);
  for (const type of ['session_start', 'agent_start', 'message_start', 'agent_settled', 'session_shutdown']) {
    assert.equal(await settles(held.emit(type, user('x'))), true, `${type} waits on the mail`);
  }
}
console.log('Pi mail: steer in a turn, wake, one delivery, interactive Pi only, faults, stops; POSIX and Windows');
";

#[test]
fn pi_takes_the_mail_of_its_pane_one_time() -> Result<(), Box<dyn std::error::Error>> {
    let resolved = Command::new("node")
        .args(NODE_FLAGS)
        .args(["-p", "process.execPath"])
        .output();
    let node = match resolved {
        Ok(output) if output.status.success() => PathBuf::from(String::from_utf8(output.stdout)?.trim()),
        result => {
            assert!(
                std::env::var_os("NGTERM_REQUIRE_NODE_TESTS").is_none(),
                "Pi extension tests need Node.js with TypeScript support: {result:?}"
            );
            eprintln!("SKIPPED: Pi extension tests need Node.js with TypeScript support: {result:?}");
            return Ok(());
        }
    };
    let dir = tempfile::tempdir()?;
    let script = dir.path().join("pi-mail.mjs");
    fs::write(&script, HARNESS)?;
    let extension = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/agent-status/pi/ngterm-status.ts");
    let mut command = Command::new(node);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("NGTERM_") {
            command.env_remove(key);
        }
    }
    let output = command
        .args(NODE_FLAGS)
        .arg(script)
        .env("HOME", dir.path())
        .env("USERPROFILE", dir.path())
        .env("EXTENSION", extension)
        .output()?;
    assert!(
        output.status.success(),
        "Pi extension failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    );
    Ok(())
}
