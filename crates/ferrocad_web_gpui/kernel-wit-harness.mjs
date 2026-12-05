#!/usr/bin/env node
// Drive the browser WIT geometry harness over the DevTools protocol.
//
// `--virtual-time-budget` dumps the DOM before a worker round-trip completes
// (virtual time does not wait on a `MessageEvent`), so this connects to Chrome,
// forwards `console.*` lines, and polls `window.__ferrocadKernel.status` in real
// time. It exits 0 only when the harness reports `pass`.
//
//   node kernel-wit-harness.mjs <url> <chrome-path>
import { spawn } from 'node:child_process';
import { rmSync } from 'node:fs';
import { setTimeout as sleep } from 'node:timers/promises';

const [url, chromePath] = process.argv.slice(2);
if (!url || !chromePath) {
  console.error('usage: node kernel-wit-harness.mjs <url> <chrome-path>');
  process.exit(2);
}

const port = 9300 + Math.floor(Math.random() * 400);
const profile = `/tmp/ferrocad-kernel-wit-profile-${process.pid}`;
const chrome = spawn(
  chromePath,
  [
    '--headless=new',
    '--no-sandbox',
    '--disable-dev-shm-usage',
    '--use-angle=swiftshader',
    '--enable-unsafe-swiftshader',
    '--window-size=1280,800',
    `--remote-debugging-port=${port}`,
    '--remote-allow-origins=*',
    `--user-data-dir=${profile}`,
    url,
  ],
  { stdio: ['ignore', 'ignore', 'pipe'] },
);

let closed = false;
const shutdown = () => {
  if (closed) return;
  closed = true;
  chrome.kill('SIGTERM');
  try {
    rmSync(profile, { recursive: true, force: true });
  } catch {}
};
process.on('exit', shutdown);
process.on('SIGINT', () => {
  shutdown();
  process.exit(130);
});

let stderr = '';
chrome.stderr.on('data', (chunk) => {
  stderr += chunk.toString();
});

async function findTarget() {
  let fallback = null;
  for (let attempt = 0; attempt < 200; attempt++) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/list`);
      const targets = await response.json();
      const pages = targets.filter((target) => target.type === 'page' && target.webSocketDebuggerUrl);
      const matching = pages.find((target) => target.url.includes('harness.html'));
      if (matching) return { target: matching, navigate: false };
      if (!fallback && pages.length > 0) fallback = pages[0];
      // The initial tab may still be about:blank; once it is the only page
      // target we can navigate it ourselves, so wait a moment for the URL arg.
      if (fallback && attempt > 10) return { target: fallback, navigate: true };
    } catch {}
    if (chrome.exitCode !== null) {
      throw new Error(`Chrome exited early (code ${chrome.exitCode})`);
    }
    await sleep(100);
  }
  if (fallback) return { target: fallback, navigate: true };
  throw new Error('Chrome never exposed a DevTools page target');
}

function connect(wsUrl) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(wsUrl);
    const pending = new Map();
    let nextId = 1;
    const consoleLines = [];
    socket.addEventListener('open', () => resolve({ socket, pending, consoleLines, send }));
    socket.addEventListener('error', (event) => reject(new Error(`websocket error: ${event?.message ?? 'unknown'}`)));
    socket.addEventListener('message', (event) => {
      const message = JSON.parse(event.data);
      if (message.id !== undefined) {
        const entry = pending.get(message.id);
        if (entry) {
          pending.delete(message.id);
          if (message.error) entry.reject(new Error(message.error.message));
          else entry.resolve(message.result);
        }
        return;
      }
      if (message.method === 'Runtime.consoleAPICalled') {
        const text = message.params.args
          .map((arg) => (arg.value !== undefined ? String(arg.value) : arg.description ?? arg.type))
          .join(' ');
        const level = message.params.type;
        consoleLines.push(text);
        const prefix = level === 'error' ? '  [error] ' : level === 'warning' ? '  [warn]  ' : '  ';
        console.log(prefix + text);
      }
      if (message.method === 'Runtime.exceptionThrown') {
        const details = message.params.exceptionDetails;
        consoleLines.push(details.text ?? 'exception');
        console.log('  [exception] ' + (details.exception?.description ?? details.text));
      }
    });

    function send(method, params = {}) {
      const id = nextId++;
      return new Promise((resolveCall, rejectCall) => {
        pending.set(id, { resolve: resolveCall, reject: rejectCall });
        socket.send(JSON.stringify({ id, method, params }));
      });
    }
  });
}

async function evaluate(send, expression) {
  const result = await send('Runtime.evaluate', {
    expression,
    returnByValue: true,
    awaitPromise: true,
  });
  if (result.exceptionDetails) {
    const description = result.exceptionDetails.exception?.description ?? result.exceptionDetails.text;
    throw new Error(description);
  }
  return result.result?.value;
}

try {
  const { target, navigate } = await findTarget();
  const { send, socket } = await connect(target.webSocketDebuggerUrl);
  await send('Runtime.enable');
  await send('Log.enable');
  await send('Page.enable');
  if (navigate) {
    await send('Page.navigate', { url });
    await sleep(500);
  }

  const deadline = Date.now() + 240_000;
  let snapshot = null;
  while (Date.now() < deadline) {
    snapshot = await evaluate(
      send,
      `window.__ferrocadKernel ? JSON.stringify({ status: window.__ferrocadKernel.status, state: window.__ferrocadKernel }) : null`,
    );
    if (snapshot) {
      const parsed = JSON.parse(snapshot);
      if (parsed.status !== 'running') {
        console.log('result JSON:');
        console.log(JSON.stringify(parsed.state, null, 2));
        socket.close();
        process.exitCode = parsed.status === 'pass' ? 0 : 1;
        if (parsed.status !== 'pass') console.error(`kernel-wit: FAIL (${parsed.state?.error ?? 'see checks'})`);
        else console.log('kernel-wit: PASS');
        break;
      }
    }
    await sleep(400);
  }
  if (process.exitCode === undefined) {
    console.error('kernel-wit: FAIL (timed out waiting for window.__ferrocadKernel)');
    console.error('--- chrome stderr tail ---');
    console.error(stderr.split('\n').slice(-30).join('\n'));
    process.exitCode = 1;
  }
} catch (error) {
  console.error(`kernel-wit: FAIL (${error.message})`);
  console.error('--- chrome stderr tail ---');
  console.error(stderr.split('\n').slice(-30).join('\n'));
  process.exitCode = 1;
} finally {
  shutdown();
}
