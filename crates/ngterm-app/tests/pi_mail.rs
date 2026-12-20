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
const answer = (stopReason = 'stop') => ({ message: { role: 'assistant', content: [], stopReason } });
const user = text => ({ message: { role: 'user', content: [{ type: 'text', text }] } });

// One Pi in a pane. `exec` fakes the adapters: a mail waiter holds until the test answers it or its signal aborts it,
// an acknowledgement exits with the next code of `ackCodes` (0 when none is left).
function setup({ mode = 'tui', owner, pane = 'pane-1', session = 'session-1', throws = false, ackCodes = [], carry = false, branch = [] } = {}) {
  timers.clear();
  if (!carry) delete globalThis[Symbol.for('ngterm-agent-mail.unacked')];
  delete process.env.NGTERM_PI_MAIL_PID;
  if (owner !== undefined) process.env.NGTERM_PI_MAIL_PID = owner;
  if (pane) process.env.NGTERM_PANE_ID = pane; else delete process.env.NGTERM_PANE_ID;
  if (session) process.env.NGTERM_SESSION_ID = session; else delete process.env.NGTERM_SESSION_ID;
  const handlers = new Map();
  const pi = { calls: [], waits: [], acks: [], held: [], sent: [], idle: true, editor: '', refuse: false, holdAcks: false };
  extension({
    on(event, handler) { handlers.set(event, [...(handlers.get(event) ?? []), handler]); },
    exec(program, args, options) {
      if (!args.includes('pi')) return Promise.resolve({ stdout: '', stderr: '', code: 0, killed: false });
      pi.calls.push({ program, args, options });
      if (throws) throw new Error('no such program');
      const tail = args.slice(args.indexOf('pi'));
      if (tail[1] === '--ack') {
        pi.acks.push(tail.slice(2));
        const done = () => ({ stdout: '', stderr: '', code: ackCodes.shift() ?? 0, killed: false });
        if (pi.holdAcks) return new Promise(resolve => pi.held.push(() => resolve(done())));
        return Promise.resolve(done());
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
  const ctx = { mode, isIdle: () => pi.idle, ui: { getEditorText: () => pi.editor }, sessionManager: { getBranch: () => branch, getSessionFile: () => undefined } };
  pi.emit = (type, event = {}) => Promise.all((handlers.get(type) ?? []).map(handler => Promise.resolve(handler({ type, ...event }, ctx))));
  // Pi adds a message to the session after its message_end handlers, which can replace it.
  pi.record = async event => {
    await pi.emit('message_start', event);
    const results = await pi.emit('message_end', event);
    branch.push({ type: 'message', message: results.find(result => result?.message)?.message ?? event.message });
  };
  pi.start = async (reason = 'new') => { await pi.emit('session_start', { reason }); await flush(); };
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

  // Point 1: in a turn the mail goes in as a steer; it is removed only after a model answers it.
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
  await fire(10000);
  assert.deepEqual(turn.acks, [], 'a busy Pi keeps its steer queued');
  assert.deepEqual(delays(), [3000], 'the check repeats while Pi is busy');
  await turn.record(user('a prompt of the user'));
  await turn.record({ message: { role: 'assistant', content: [{ type: 'text', text: 'ngterm mail: 2 messages' }] } });
  assert.deepEqual(delays(), [3000]);
  await turn.record(user('ngterm mail: 2 messages'));
  await turn.record(answer());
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
  assert.deepEqual(delays(), [10000], 'Pi stays idle while it checks the auth of the steer');
  await wake.record(user('ngterm mail: wake'));
  await wake.record(answer());
  await fire(0);
  assert.deepEqual(wake.acks, [['m3']]);

  // Point 3: refused text (no run starts), a steer that the run drops, and a stop keep the mail in the mailbox.
  const refused = setup();
  await refused.start();
  await fire(0);
  refused.waits[0].answer(letter(['m4'], 'ngterm mail: refused'));
  await flush();
  await fire(10000);
  assert.deepEqual(delays(), [1000]);
  await fire(1000);
  assert.equal(refused.waits.length, 2, 'the mail goes again after a refusal');
  refused.waits[1].answer(letter(['m4'], 'ngterm mail: refused'));
  await flush();
  await fire(10000);
  assert.deepEqual(delays(), [2000], 'each refusal of the same mail waits longer');
  await fire(2000);
  refused.waits[2].answer(letter(['m4'], 'ngterm mail: refused'));
  await flush();
  assert.equal(refused.sent.length, 3);
  await refused.emit('agent_settled', { aborted: false });
  await fire(10000);
  assert.deepEqual(refused.acks, [], 'a dropped steer is not acknowledged');
  assert.deepEqual(delays(), [4000]);
  await fire(4000);
  refused.waits[3].answer(letter(['m4'], 'ngterm mail: refused'));
  await flush();
  await refused.record(user('ngterm mail: refused'));
  await refused.record(answer());
  await fire(0);
  assert.deepEqual(refused.acks, [['m4']], 'the mail is acknowledged one time');
  await fire(0);
  refused.waits[4].answer(letter(['m9'], 'ngterm mail: next'));
  await flush();
  await fire(10000);
  assert.deepEqual(delays(), [1000], 'a recorded message resets the delay');

  // Pi refuses a prompt while it compacts and is not idle then: the check repeats until the compaction ends.
  const compacting = setup();
  await compacting.start();
  await fire(0);
  compacting.idle = false;
  compacting.waits[0].answer(letter(['c1'], 'ngterm mail: compact'));
  await flush();
  await fire(10000);
  await fire(3000);
  assert.deepEqual(delays(), [3000], 'the check repeats while Pi compacts');
  compacting.idle = true;
  await fire(3000);
  assert.deepEqual(delays(), [1000], 'the refused mail goes again after the compaction');

  // Esc puts the queued steer in the editor: the mail does not go again, and the user sends it from there.
  const escaped = setup();
  await escaped.start();
  await fire(0);
  escaped.idle = false;
  escaped.waits[0].answer(letter(['e1'], 'ngterm mail: esc'));
  await flush();
  await escaped.emit('agent_settled', { aborted: true });
  escaped.idle = true;
  assert.deepEqual(delays(), [30000], 'after Esc the mail does not go again at once');
  await escaped.record(user('ngterm mail: esc\n\nand the words of the user'));
  await escaped.record(answer());
  await fire(0);
  assert.deepEqual(escaped.acks, [['e1']], 'the user sent the mail from the editor');
  assert.equal(escaped.sent.length, 1);
  const parked = setup();
  await parked.start();
  await fire(0);
  parked.idle = false;
  parked.waits[0].answer(letter(['p1'], 'ngterm mail: parked'));
  await flush();
  await parked.emit('agent_settled', { aborted: true });
  parked.editor = 'ngterm mail: parked\n\na draft of the user';
  await fire(30000);
  assert.deepEqual(delays(), [3000], 'the mail stays in the editor while Pi is busy');
  parked.idle = true;
  await fire(3000);
  assert.deepEqual(delays(), [3000], 'the mail stays while the editor holds it');
  parked.editor = 'a draft of the user';
  await fire(3000);
  assert.deepEqual(delays(), [1000], 'an idle Pi without the parked mail gives it back');
  await fire(1000);
  parked.waits[1].answer(letter(['p1', 'p2'], 'ngterm mail: parked and new'));
  await flush();
  assert.deepEqual(parked.sent.at(-1), { text: 'ngterm mail: parked and new', options: { deliverAs: 'steer' } }, 'an idle Pi is woken with the mail');
  const deleted = setup();
  await deleted.start();
  await fire(0);
  deleted.idle = false;
  deleted.waits[0].answer(letter(['e2'], 'ngterm mail: deleted'));
  await flush();
  await deleted.emit('agent_settled', { aborted: true });
  await deleted.record(user('other words'));
  deleted.idle = true;
  await deleted.emit('agent_settled', { aborted: false });
  await fire(30000);
  assert.deepEqual(delays(), [1000], 'a run without the mail gives it back');

  // Pi records the queued steer after an abort, so no model gets it. The mail waits for the session that comes next.
  const recordUnanswered = async (pi, id, stopReason = 'aborted') => {
    await pi.start();
    await fire(0);
    pi.idle = false;
    pi.waits[0].answer(letter([id], `ngterm mail: ${id}`));
    await flush();
    await pi.record(user(`ngterm mail: ${id}`));
    assert.deepEqual(delays(), [3000]);
    await fire(3000);
    assert.equal(pi.waits.length, 1, 'no waiter runs between the record and the answer');
    await pi.record(answer(stopReason));
    pi.idle = true;
    await pi.emit('agent_settled', { aborted: stopReason === 'aborted' });
    assert.deepEqual(pi.acks, [], 'mail that no model answered stays in the mailbox');
  };
  const oldBranch = [];
  const replaced = setup({ branch: oldBranch });
  await recordUnanswered(replaced, 'n1');
  await replaced.emit('session_shutdown', { reason: 'new' });
  assert.deepEqual(replaced.acks, [], 'a new session does not remove the mail of the old one');
  assert.deepEqual(delays(), []);
  const fresh = setup({ owner: String(process.pid), carry: true });
  await fresh.start('new');
  await fire(0);
  assert.equal(fresh.waits[0].args.includes('--except'), false, 'the new session gets the mail');
  fresh.waits[0].answer(letter(['n1'], 'ngterm mail: n1'));
  await flush();
  assert.equal(fresh.sent.length, 1);
  await fresh.record(user('ngterm mail: n1'));
  await fresh.record(answer('toolUse'));
  await fire(0);
  assert.deepEqual(fresh.acks, [['n1']]);

  // A branch or a copy of the old session that ends at the mail, or at the reply without an answer, has the mail too.
  for (const length of [1, 2]) {
    const copied = setup({ branch: oldBranch.slice(0, length) });
    await copied.start('fork');
    await fire(0);
    assert.deepEqual(copied.waits[0].args.slice(-2), ['--except', 'n1']);
  }

  // The old session has the mail: a Pi that continues it does not get a second copy.
  const resumed = setup({ branch: oldBranch });
  await resumed.start('startup');
  await fire(5000);
  assert.deepEqual(resumed.waits[0].args.slice(-2), ['--except', 'n1']);
  await resumed.record(answer());
  assert.equal(resumed.waits[0].options.signal.aborted, true);
  await fire(0);
  assert.deepEqual(resumed.acks, [['n1']]);
  const answered = setup({ branch: oldBranch });
  await answered.start('resume');
  await fire(0);
  assert.equal(answered.waits[0].args.includes('--except'), false, 'a session does not hold the mail that a model answered');

  // After Esc or a model error, the session stays: new mail wakes Pi, and the next answer removes both.
  for (const stopReason of ['aborted', 'error']) {
    const kept = setup();
    await recordUnanswered(kept, 'k1', stopReason);
    await fire(0);
    assert.deepEqual(kept.waits[1].args.slice(-2), ['--except', 'k1']);
    kept.waits[1].answer(letter(['k2'], 'ngterm mail: k2'));
    await flush();
    assert.equal(kept.sent.length, 2);
    await kept.record(answer());
    assert.deepEqual(delays(), [10000], 'an answer does not disturb the mail in flight');
    await kept.record(user('ngterm mail: k2'));
    await kept.record(answer());
    await fire(0);
    assert.deepEqual(kept.acks, [['k1', 'k2']]);
  }

  // /tree goes to a branch without the mail.
  const treeBranch = [];
  const moved = setup({ branch: treeBranch });
  await recordUnanswered(moved, 'b1');
  await fire(0);
  treeBranch.length = 0;
  await moved.emit('session_tree');
  assert.equal(moved.waits[1].options.signal.aborted, true);
  await fire(0);
  assert.equal(moved.waits[2].args.includes('--except'), false, 'the branch without the mail gets it');

  // /tree to the mail itself puts its text in the editor: the mail does not start a run while the user can send it.
  for (const submits of [true, false]) {
    const selectedBranch = [];
    const selected = setup({ branch: selectedBranch });
    await recordUnanswered(selected, 's1');
    await fire(0);
    selectedBranch.length = 0;
    await selected.emit('session_tree');
    await fire(0);
    selected.editor = 'ngterm mail: s1';
    selected.waits[2].answer(letter(['s1'], 'ngterm mail: s1'));
    await flush();
    assert.equal(selected.sent.length, 1, 'the mail in the editor does not go again');
    await fire(3000);
    assert.deepEqual(delays(), [3000], 'the mail waits while the editor holds it');
    selected.editor = '';
    if (submits) {
      await selected.record(user('ngterm mail: s1'));
      await selected.record(answer());
      await fire(0);
      assert.deepEqual(selected.acks, [['s1']], 'the user sent the mail');
      assert.equal(selected.sent.length, 1);
    } else {
      await fire(3000);
      await fire(1000);
      selected.waits[3].answer(letter(['s1'], 'ngterm mail: s1'));
      await flush();
      assert.equal(selected.sent.length, 2, 'mail that the user deleted goes again');
    }
  }

  // Another extension adds a prefix to the input: the recorded text holds the mail.
  const transformed = setup();
  await transformed.start();
  await fire(0);
  transformed.waits[0].answer(letter(['t1'], 'ngterm mail: t'));
  await flush();
  await transformed.record(user('[12:00] ngterm mail: t'));
  await transformed.record(answer());
  await fire(0);
  assert.deepEqual(transformed.acks, [['t1']]);

  // At startup the mail waits for the prompt of the command line, then goes into its run.
  const startup = setup();
  await startup.start('startup');
  assert.deepEqual(delays(), [5000], 'the prompt of the command line goes first');
  await startup.emit('agent_start');
  assert.deepEqual(delays(), [0], 'the mail goes into the first run as a steer');
  await fire(0);
  assert.equal(startup.waits.length, 1);
  await startup.emit('agent_start');
  assert.deepEqual(delays(), []);
  const bare = setup();
  await bare.start('startup');
  await fire(5000);
  assert.equal(bare.waits.length, 1, 'a Pi without a prompt reads the mail after the delay');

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
  await failedAck.record(user('ngterm mail: ack'));
  await failedAck.record(answer());
  await fire(0);
  assert.equal(failedAck.waits.length, 1, 'no waiter reads the mail again while its ack is open');
  await fire(1000);
  assert.deepEqual(failedAck.acks, [['m6'], ['m6']]);
  await fire(0);
  assert.equal(failedAck.waits.length, 2);

  const stopped = setup({ ackCodes: [1, 1] });
  await stopped.start();
  await fire(0);
  stopped.waits[0].answer(letter(['m7'], 'ngterm mail: one'));
  await flush();
  await stopped.record(user('ngterm mail: one'));
  await stopped.record(answer());
  await fire(0);
  stopped.holdAcks = true;
  const stopping = stopped.emit('session_shutdown', { reason: 'reload' });
  assert.equal(await settles(stopping), false, 'Pi waits for the ack before it stops');
  assert.deepEqual(stopped.acks, [['m7'], ['m7']], 'a stop sends the open ack one more time');
  stopped.held[0]();
  assert.equal(await settles(stopping), true);
  assert.deepEqual(delays(), []);
  const next = setup({ owner: String(process.pid), carry: true });
  await next.start();
  await fire(0);
  assert.deepEqual(next.acks, [['m7']], 'the next session of the Pi removes the mail that the last one recorded');
  assert.equal(next.waits.length, 0, 'no waiter reads the mailbox before that ack');
  await fire(0);
  assert.equal(next.waits.length, 1);

  const queued = setup();
  await queued.start();
  await fire(0);
  queued.idle = false;
  queued.waits[0].answer(letter(['m8'], 'ngterm mail: queued'));
  await flush();
  await queued.emit('session_shutdown', { reason: 'quit' });
  await queued.record(user('ngterm mail: queued'));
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
  for (const type of ['session_start', 'agent_start', 'message_start', 'message_end', 'agent_settled', 'session_tree', 'session_shutdown']) {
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
