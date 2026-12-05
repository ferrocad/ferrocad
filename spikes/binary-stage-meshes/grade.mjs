// Drive the browser shell in headless Chrome over CDP and print the
// `window.__ferrocadStageTiming` samples.
//
//   PAGE_URL='http://127.0.0.1:8099/?js=1&addons=wasm&stage-timing&keys=...' \
//   CDP_PORT=9223 EXPECT=6 node grade.mjs
//
// The URL carries the `?keys=` palette harness, which runs the commands **through the
// host** (a direct `__ferrocadJs.runCommand` bypasses the shell's stage rebuild). The
// script only waits and reads the slot. Node's standard library only.

import http from "node:http";

const port = Number(process.env.CDP_PORT ?? 9223);
const expect = Number(process.env.EXPECT ?? 1);
const url = process.env.PAGE_URL;
if (!url) {
  console.error("PAGE_URL is required");
  process.exit(2);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function getJson(path) {
  return new Promise((resolve, reject) => {
    http
      .get(`http://127.0.0.1:${port}${path}`, (response) => {
        let body = "";
        response.on("data", (chunk) => (body += chunk));
        response.on("end", () => {
          try {
            resolve(JSON.parse(body));
          } catch (error) {
            reject(error);
          }
        });
      })
      .on("error", reject);
  });
}

async function pageTarget() {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    try {
      const targets = await getJson("/json/list");
      const page = targets.find((target) => target.type === "page");
      if (page) return page;
    } catch {
      // Chrome is still starting.
    }
    await sleep(200);
  }
  throw new Error("no CDP page target");
}

const target = await pageTarget();
const socket = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((resolve, reject) => {
  socket.onopen = resolve;
  socket.onerror = reject;
});

let nextId = 0;
const pending = new Map();
socket.onmessage = (event) => {
  const message = JSON.parse(event.data);
  if (message.method === "Runtime.consoleAPICalled") {
    const text = message.params.args
      .map((arg) => arg.value ?? arg.description ?? "")
      .join(" ");
    console.error(`console.${message.params.type}: ${text}`);
  }
  if (message.id && pending.has(message.id)) {
    const { resolve, reject } = pending.get(message.id);
    pending.delete(message.id);
    if (message.error) reject(new Error(JSON.stringify(message.error)));
    else resolve(message.result);
  }
};

function send(method, params = {}) {
  const id = (nextId += 1);
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    socket.send(JSON.stringify({ id, method, params }));
  });
}

async function evaluate(expression) {
  const result = await send("Runtime.evaluate", {
    expression,
    returnByValue: true,
    awaitPromise: true,
  });
  if (result.exceptionDetails) {
    throw new Error(JSON.stringify(result.exceptionDetails));
  }
  return result.result.value;
}

await send("Page.enable");
await send("Runtime.enable");
await send("Page.navigate", { url });

// The palette harness runs after boot; wait for samples to accumulate. One sync per
// command, so `EXPECT` is the number of commands (insert + tightens).
let samples = [];
for (let attempt = 0; attempt < 250; attempt += 1) {
  try {
    samples = JSON.parse(
      await evaluate("JSON.stringify(window.__ferrocadStageTiming || [])"),
    );
  } catch {
    samples = [];
  }
  if (samples.length >= expect) break;
  await sleep(200);
}
// Let the last sync land, then take the final array.
await sleep(1500);
samples = JSON.parse(await evaluate("JSON.stringify(window.__ferrocadStageTiming || [])"));

console.log(JSON.stringify({ url, samples }));
socket.close();
