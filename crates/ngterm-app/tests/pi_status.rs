//! Runs the installed Pi extension under Node's TypeScript loader, without an agent or a live ngterm instance.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const NODE_FLAGS: [&str; 2] = ["--experimental-strip-types", "--disable-warning=ExperimentalWarning"];

const HARNESS: &str = r"import assert from 'node:assert/strict';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
const { default: extension } = await import(pathToFileURL(process.env.EXTENSION).href);

// mode: 'ok', 'reject' (the call fails), 'throw' (exec throws before it returns a promise) or 'hold' (each call
// ends only when the test calls finish(), as a slow wrapper does).
function setup(mode = 'ok') {
  const handlers = new Map();
  const calls = [];
  const held = [];
  extension({
    on(event, handler) { handlers.set(event, handler); },
    exec(program, args, options) {
      calls.push({ program, args, options });
      if (mode === 'throw') throw new Error('no such program');
      if (mode === 'reject') return Promise.reject(new Error('wrapper unavailable'));
      const result = { stdout: '', stderr: '', code: 0, killed: false };
      if (mode === 'hold') return new Promise(resolve => held.push(() => resolve(result)));
      return Promise.resolve(result);
    },
  });
  return {
    calls,
    finish() { held.shift()(); },
    emit(type) {
      const handler = handlers.get(type);
      const ctx = { mode: piMode, isIdle: () => idle };
      return handler ? Promise.resolve(handler({ type, reason }, ctx)) : Promise.resolve();
    },
  };
}

let idle = false;
let piMode = 'tui';
let reason = 'quit';

// Lets the calls that the handlers did not wait for (on Windows) run.
const drained = () => new Promise(resolve => setTimeout(resolve, 10));

// True when the promise settles within a short time.
function settles(promise) {
  return Promise.race([promise.then(() => true), new Promise(resolve => setTimeout(() => resolve(false), 100))]);
}

for (const platform of ['linux', 'darwin', 'win32']) {
  Object.defineProperty(process, 'platform', { value: platform, configurable: true });
  process.env.NGTERM_SESSION_ID = 'private-test-session';
  const wrapper = join(homedir(), '.config', 'ngterm', 'agent-status', 'ngterm-agent-status.sh');
  const prefix = platform === 'win32'
    ? ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', wrapper.replace(/\.sh$/, '.ps1')]
    : [];
  const statuses = calls => calls.map(call => call.args.slice(prefix.length));

  const run = setup();
  await run.emit('agent_start');
  await run.emit('agent_settled');
  await drained();
  assert.deepEqual(run.calls, [['active', '--blink'], ['completed', '--auto-reset']].map(args => ({
    program: platform === 'win32' ? 'powershell.exe' : wrapper,
    args: [...prefix, ...args], options: { timeout: platform === 'win32' ? 10000 : 1000 },
  })));

  for (const mode of ['reject', 'throw']) {
    const failing = setup(mode);
    await failing.emit('agent_start');
    await failing.emit('agent_settled');
    await drained();
    assert.deepEqual(statuses(failing.calls), [['active', '--blink'], ['completed', '--auto-reset']], mode);
  }

  // An extension's dialog blocks the turn it came up in; one the user opened between turns, or one that the end of its
  // turn closed, changes nothing.
  const asked = setup();
  await asked.emit('ui_prompt_start');
  await asked.emit('ui_prompt_end');
  await asked.emit('ui_prompt_start');
  idle = true;
  await asked.emit('agent_settled');
  await asked.emit('ui_prompt_end');
  await asked.emit('ui_prompt_start');
  await asked.emit('ui_prompt_end');
  idle = false;
  await drained();
  assert.deepEqual(statuses(asked.calls), [['blocked'], ['active', '--blink'], ['blocked'], ['completed', '--auto-reset']]);

  // Only the end of the interactive Pi clears its status: not a new session, and not the end of a print run.
  const ended = setup();
  reason = 'new';
  await ended.emit('session_shutdown');
  reason = 'quit';
  piMode = 'print';
  await ended.emit('session_shutdown');
  piMode = 'tui';
  await ended.emit('session_shutdown');
  await drained();
  assert.deepEqual(statuses(ended.calls), [['idle']]);

  // A slow wrapper call: on Windows a cold powershell.exe takes seconds, so the handler does not wait for it and
  // the turn goes on at once; elsewhere the handler waits. On each system a call starts only after the call before
  // it ends, so an old status cannot land over a new one.
  const slow = setup('hold');
  const start = slow.emit('agent_start');
  assert.equal(await settles(start), platform === 'win32', 'agent_start waits on the wrapper call');
  const settled = slow.emit('agent_settled');
  assert.equal(await settles(settled), platform === 'win32', 'agent_settled waits on the wrapper call');
  assert.deepEqual(statuses(slow.calls), [['active', '--blink']]);
  slow.finish();
  assert.equal(await settles(start), true);
  assert.deepEqual(statuses(slow.calls), [['active', '--blink'], ['completed', '--auto-reset']]);
  slow.finish();
  assert.equal(await settles(settled), true);

  delete process.env.NGTERM_SESSION_ID;
  const outside = setup();
  await outside.emit('agent_start');
  await outside.emit('agent_settled');
  await drained();
  assert.deepEqual(outside.calls, []);
}
console.log('Pi lifecycle: active, completed, failures, slow calls, outside ngterm; POSIX and Windows commands');
";

/// The restore adapter's calls, which a script in its place records with their stdin.
#[cfg(unix)]
const SESSION_HARNESS: &str = r"import assert from 'node:assert/strict';
import { readFileSync, rmSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
const { default: extension } = await import(pathToFileURL(process.env.EXTENSION).href);
const log = join(homedir(), 'log');
const argv = process.argv.slice(0, 2);

// One Pi process; each `emit` runs the handlers as Pi does. Returns what reached the adapter.
async function run({ mode = 'tui', file = '/h/s.jsonl', owner, pane = 'P', args = [] }, steps) {
  process.argv = [...argv, ...args];
  rmSync(log, { force: true });
  delete process.env.NGTERM_PI_MAIL_PID;
  if (owner) process.env.NGTERM_PI_MAIL_PID = owner;
  process.env.NGTERM_SESSION_ID = 'S';
  if (pane) process.env.NGTERM_PANE_ID = pane; else delete process.env.NGTERM_PANE_ID;
  const handlers = [];
  extension({
    on(event, handler) { handlers.push([event, handler]); },
    exec: () => Promise.resolve({ stdout: '', stderr: '', code: 0, killed: false }),
    sendUserMessage() {},
  });
  const ctx = {
    mode, cwd: '/p', isIdle: () => true, ui: { getEditorText: () => '' },
    sessionManager: { getSessionId: () => 'ID', getSessionFile: () => file, getBranch: () => [] },
  };
  const emit = (type, event) => Promise.all(
    handlers.filter(([name]) => name === type).map(([, handler]) => handler({ type, ...event }, ctx)));
  await steps(emit);
  try {
    return readFileSync(log, 'utf8').trim().split('\n').map(line => {
      const [event, payload] = line.split('\t');
      return [event, JSON.parse(payload)];
    });
  } catch { return []; }
}

const payload = (reason, flags = '') => ({
  session_id: 'ID', transcript_path: '/h/s.jsonl', cwd: '/p', flags, ...(reason && { reason }),
});
const whole = async emit => {
  await emit('session_start', { reason: 'startup' });
  await emit('agent_start');
  await emit('session_shutdown', { reason: 'quit' });
};
const listeners = () => ['SIGTERM', 'SIGHUP'].map(signal => process.listenerCount(signal));
const before = listeners();

assert.deepEqual(await run({}, whole), [['pi start', payload()], ['pi prompt', payload()], ['pi end', payload('quit')]]);
assert.deepEqual(listeners(), before, 'a session that ended leaves no signal listener');

for (const [name, setup] of Object.entries({
  'a print run': { mode: 'print' },
  'an ephemeral session': { file: undefined, mode: 'tui' },
  'a Pi that the Pi of the pane started': { owner: '1' },
  'outside a pane': { pane: '' },
})) {
  const options = name === 'an ephemeral session' ? { ...setup, file: null } : setup;
  assert.deepEqual(await run(options, whole), [], name);
}

// What limits Pi goes into the pin, quoted; the session, the model, a key and the prompt do not.
const started = async args => {
  const calls = await run({ args }, async emit => {
    await emit('session_start', { reason: 'startup' });
    await emit('session_shutdown', { reason: 'new' });
  });
  return calls[0][1].flags;
};
assert.equal(
  await started(['--no-tools', '-e', './my ext.ts', '--model', '--no-mcp', '--api-key', 'k', '--session-dir', '/s', 'say -nt']),
  `--no-tools -e './my ext.ts' --session-dir '/s'`);
assert.equal(await started(['-t', 'read,$(x)', '--', '--no-mcp']), `-t 'read,$(x)'`);
assert.equal(await started(['--offline', '--verbose', '--use-theme', 'dark', '-c']), '--offline');
// An extension's flags, with their values as Pi reads them.
assert.equal(
  await started(['--preset', 'plan', '--ssh=u@h', '--careful', '--no-mcp', '--deep', '@file', 'go']),
  `--preset 'plan' '--ssh=u@h' --careful --no-mcp --deep`);
assert.equal(await started(['--preset', `it's`]), undefined);
for (const value of [`it's`, 'a\u2019b', 'a\x22b', 'a\\b', 'a\nb']) {
  assert.equal(await started(['--system-prompt', value]), undefined, JSON.stringify(value));
}

// A killed Pi keeps its listeners until it exits. Pi's own listeners take the errors of its terminal's streams.
for (const stream of [process.stdin, process.stdout, process.stderr]) stream.on('error', () => {});
const lost = () => Object.assign(new Error('EIO'), { code: 'EIO' });
for (const [name, end] of Object.entries({
  signal: () => process.emit('SIGHUP'),
  stdin: () => process.stdin.emit('error', lost()),
  stdout: () => process.stdout.emit('error', lost()),
  stderr: () => process.stderr.emit('error', lost()),
})) {
  assert.deepEqual(await run({}, async emit => {
    await emit('session_start', { reason: 'startup' });
    end();
    await emit('session_shutdown', { reason: 'quit' });
  }), [['pi start', payload()], ['pi end', payload('killed')]], name);
}
process.exit(0);
";

#[cfg(unix)]
#[test]
fn pi_tells_the_restore_adapter_its_session_and_how_it_ended() -> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let adapters = home.path().join(".config/ngterm/agent-status");
    fs::create_dir_all(&adapters)?;
    ngterm_host::fakes::write_executable(
        &adapters.join("ngterm-agent-restore.sh"),
        "#!/bin/sh\nprintf '%s\\t%s\\n' \"$*\" \"$(cat)\" >> \"$HOME/log\"\n",
    )?;
    run(SESSION_HARNESS, home.path())
}

#[test]
fn pi_status_follows_turns_and_never_holds_the_turn() -> Result<(), Box<dyn std::error::Error>> {
    run(HARNESS, tempfile::tempdir()?.path())
}

/// Runs `harness` under Node with `home` as the home directory and no `NGTERM_*` of a live instance.
fn run(harness: &str, home: &Path) -> Result<(), Box<dyn std::error::Error>> {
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
    let script = home.join("harness.mjs");
    fs::write(&script, harness)?;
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
        .env("HOME", home)
        .env("USERPROFILE", home)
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
