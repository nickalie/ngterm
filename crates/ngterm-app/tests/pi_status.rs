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
  // turn closed, changes nothing. During a manual /compact, which is no turn, Pi is not idle either.
  const asked = setup();
  await asked.emit('ui_prompt_start');
  await asked.emit('ui_prompt_end');
  await asked.emit('before_agent_start');
  await asked.emit('ui_prompt_start');
  await asked.emit('ui_prompt_end');
  await asked.emit('ui_prompt_start');
  idle = true;
  await asked.emit('agent_settled');
  await asked.emit('ui_prompt_end');
  await asked.emit('ui_prompt_start');
  await asked.emit('ui_prompt_end');
  idle = false;
  await asked.emit('ui_prompt_start');
  await asked.emit('ui_prompt_end');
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

  // Pi exits once its shutdown handlers return, so the last status must be out by then on each system.
  const quitting = setup('hold');
  void quitting.emit('agent_settled');
  const quit = quitting.emit('session_shutdown');
  assert.equal(await settles(quit), false, 'Pi can exit before its idle status is out');
  quitting.finish();
  assert.equal(await settles(quit), false, 'Pi can exit while its idle status is on its way');
  assert.deepEqual(statuses(quitting.calls), [['completed', '--auto-reset'], ['idle']]);
  quitting.finish();
  assert.equal(await settles(quit), true);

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
import { readFileSync, rmSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, relative } from 'node:path';
import { pathToFileURL } from 'node:url';
const { default: extension } = await import(pathToFileURL(process.env.EXTENSION).href);
const log = join(homedir(), 'log');
const argv = process.argv.slice(0, 2);
// where the stand-in for Windows' powershell.exe is
process.env.PATH = `${homedir()}:${process.env.PATH}`;
delete process.env.PI_OFFLINE;
delete process.env.PI_CODING_AGENT_DIR;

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
const fresh = { ...payload(), source: 'startup' };
const whole = async emit => {
  await emit('session_start', { reason: 'startup' });
  await emit('agent_start');
  await emit('session_shutdown', { reason: 'quit' });
};
const listeners = () => ['SIGTERM', 'SIGHUP'].map(signal => process.listenerCount(signal));
const before = listeners();

assert.deepEqual(await run({}, whole), [['pi start', fresh], ['pi prompt', fresh], ['pi end', payload('quit')]]);
assert.deepEqual(listeners(), before, 'a session that ended leaves no signal listener');

// A session is new until its first prompt when Pi starts with it and its file is not there.
const saved = join(homedir(), 'saved.jsonl');
writeFileSync(saved, '{}\n');
for (const [file, reasons, sources] of [
  ['/h/s.jsonl', ['startup'], ['startup', 'startup', undefined]],
  ['/h/s.jsonl', [undefined], ['startup', 'startup', undefined]],
  ['/h/s.jsonl', ['startup', 'reload'], ['startup', 'startup', 'startup', undefined]],
  ['/h/s.jsonl', ['startup', 'new'], ['startup', undefined, undefined, undefined]],
  ['/h/s.jsonl', ['fork'], [undefined, undefined, undefined]],
  [saved, ['startup'], [undefined, undefined, undefined]],
]) {
  const calls = await run({ file }, async emit => {
    for (const reason of reasons) await emit('session_start', { reason });
    await emit('agent_start');
    await emit('agent_start');
    await emit('session_shutdown', { reason: 'new' });
  });
  assert.deepEqual(calls.slice(0, -1).map(([, { source }]) => source), sources, `${file} ${reasons}`);
}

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
assert.equal(await started(['--offline', '--agent-dir', 'a', '--verbose', '--use-theme', 'dark', '-c']), '');
// An extension's flags, with their values as Pi reads them.
assert.equal(
  await started(['--preset', 'plan', '--ssh=u@h', '--careful', '--no-mcp', '--deep', '@file', 'go']),
  `--preset 'plan' '--ssh=u@h' --careful --no-mcp --deep`);
assert.equal(await started(['--preset', `it's`]), undefined);
for (const value of [`it's`, 'a\u2019b', 'a\x22b', 'a\\b', 'a\nb']) {
  assert.equal(await started(['--system-prompt', value]), undefined, JSON.stringify(value));
}

// Pi sets these variables for --offline and --agent-dir, and the user can set them for one Pi alone.
const named = async (name, value) => {
  process.env[name] = value;
  const flags = await started(['-ne']);
  delete process.env[name];
  return flags;
};
assert.equal(await named('PI_OFFLINE', '1'), '-ne --offline');
assert.equal(await named('PI_OFFLINE', 'Yes'), '-ne --offline');
assert.equal(await named('PI_OFFLINE', '0'), '-ne');
const DIR = 'PI_CODING_AGENT_DIR';
assert.equal(await named(DIR, '/other/agent'), `-ne --agent-dir '/other/agent'`);
assert.equal(await named(DIR, '~/work pi'), `-ne --agent-dir '${homedir()}/work pi'`);
assert.equal(await named(DIR, relative('.', '/other')), `-ne --agent-dir '/other'`);
assert.equal(await named(DIR, '~/.pi/agent'), `-ne --agent-dir '${homedir()}/.pi/agent'`);
assert.equal(await named(DIR, ''), '-ne');

// Windows: double quotes, which Command Prompt takes too, unless the word has a character they expand or end at.
const system = process.platform;
Object.defineProperty(process, 'platform', { value: 'win32', configurable: true });
for (const [value, quoted] of [
  ['C:\\my exts\\a.ts', `\x22C:\\my exts\\a.ts\x22`],
  [`it's`, `\x22it's\x22`],
  ['a\u2019b', '\x22a\u2019b\x22'],
  ['100%', `'100%'`],
  ['$x', `'$x'`],
  ['a`b', `'a\`b'`],
  ['go!', `'go!'`],
  ['a\u201cb', `'a\u201cb'`],
  ['\\\\host\\a.ts', `'\\\\host\\a.ts'`],
  ['C:\\', `'C:\\'`],
]) {
  assert.equal(await started(['-e', value]), `-e ${quoted}`, value);
}
for (const value of ['a\x22b', 'a\nb', `it's 100%`]) {
  assert.equal(await started(['-e', value]), undefined, JSON.stringify(value));
}
Object.defineProperty(process, 'platform', { value: system, configurable: true });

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
  }), [['pi start', fresh], ['pi end', payload('killed')]], name);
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
    // runs the script after `-File`, as the real one does
    ngterm_host::fakes::write_executable(
        &home.path().join("powershell.exe"),
        "#!/bin/sh\nwhile [ \"$1\" != -File ]; do shift; done\nscript=${2%.ps1}.sh\nshift 2\nexec \"$script\" \"$@\"\n",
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
