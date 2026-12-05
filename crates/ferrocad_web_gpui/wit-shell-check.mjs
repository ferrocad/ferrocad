#!/usr/bin/env node
// Headless check that the browser shell boots on the WIT geometry kernel.
//
//   node crates/ferrocad_web_gpui/wit-shell-check.mjs <url> <chrome-path>
//
// The shell's page installs `globalThis.__ferrocadWit` (the jco component) and
// the wasm host installs it into `ferrocad_shell_rust`'s kernel slot. Success is
// the boot line plus the sample drawing its fillet; a fallback line or a panic
// fails the check.
import { spawn } from 'node:child_process';
import { rmSync } from 'node:fs';
import { setTimeout as sleep } from 'node:timers/promises';

const [url, chromePath] = process.argv.slice(2);
if (!url || !chromePath) {
  console.error('usage: node wit-shell-check.mjs <url> <chrome-path>');
  process.exit(2);
}

const port = 9650 + Math.floor(Math.random() * 300);
const profile = `/tmp/ferrocad-wit-shell-${process.pid}`;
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
  chrome.kill('SIGKILL');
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
  for (let attempt = 0; attempt < 300; attempt++) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/list`);
      const targets = await response.json();
      const page = targets.find(
        (target) => target.type === 'page' && target.webSocketDebuggerUrl,
      );
      if (page) return page;
    } catch {}
    if (chrome.exitCode !== null) {
      throw new Error(`Chrome exited early (code ${chrome.exitCode})`);
    }
    await sleep(100);
  }
  throw new Error('Chrome never exposed a DevTools page target');
}

function connect(wsUrl) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(wsUrl);
    const pending = new Map();
    const lines = [];
    let nextId = 1;
    socket.addEventListener('open', () => resolve({ socket, lines, send, evaluate }));
    socket.addEventListener('error', (event) =>
      reject(new Error(`websocket error: ${event?.message ?? 'unknown'}`)),
    );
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
        lines.push(text);
        console.log(`  ${text}`);
      }
      if (message.method === 'Runtime.exceptionThrown') {
        const details = message.params.exceptionDetails;
        const text = details.exception?.description ?? details.text ?? 'exception';
        lines.push(text);
        console.log(`  [exception] ${text}`);
      }
    });

    function send(method, params = {}) {
      const id = nextId++;
      return new Promise((resolveCall, rejectCall) => {
        pending.set(id, { resolve: resolveCall, reject: rejectCall });
        socket.send(JSON.stringify({ id, method, params }));
      });
    }

    function evaluate(expression) {
      return send('Runtime.evaluate', {
        expression,
        returnByValue: true,
        awaitPromise: true,
      }).then((result) => {
        if (result.exceptionDetails) {
          throw new Error(result.exceptionDetails.text);
        }
        return result.result?.value;
      });
    }
  });
}

const KERNEL = 'ferrocad: geometry kernel: OCCT in the WIT component (browser, jco)';
const DRAWS = 'ferrocad: stage draws Fillet';
const FORBIDDEN = [
  'panicked at',
  'did not tessellate',
  'the WIT component did not load',
  'geometry kernel: OCCT linked into the module',
];

try {
  const target = await findTarget();
  const { socket, lines, send, evaluate } = await connect(target.webSocketDebuggerUrl);
  await send('Runtime.enable');
  await send('Log.enable');

  const deadline = Date.now() + 240_000;
  let kernel = false;
  let draws = false;
  while (Date.now() < deadline) {
    kernel = lines.some((line) => line.includes(KERNEL));
    draws = lines.some((line) => line.includes(DRAWS));
    if (kernel && draws) break;
    await sleep(500);
  }

  const bridge = await evaluate('typeof globalThis.__ferrocadWit');
  socket.close();

  const failures = [];
  if (!kernel) failures.push(`missing boot line: ${KERNEL}`);
  if (!draws) failures.push(`missing draw line: ${DRAWS}`);
  if (bridge !== 'object') failures.push(`globalThis.__ferrocadWit is ${bridge}`);
  for (const pattern of FORBIDDEN) {
    if (lines.some((line) => line.includes(pattern))) failures.push(`forbidden: ${pattern}`);
  }

  if (failures.length > 0) {
    console.error('wit shell check: FAIL');
    for (const failure of failures) console.error(`  - ${failure}`);
    console.error('--- chrome stderr tail ---');
    console.error(stderr.split('\n').slice(-20).join('\n'));
    process.exitCode = 1;
  } else {
    console.log('wit shell check: PASS');
  }
} catch (error) {
  console.error(`wit shell check: FAIL (${error.message})`);
  console.error(stderr.split('\n').slice(-20).join('\n'));
  process.exitCode = 1;
} finally {
  shutdown();
}
