// Drive the real Penpot workspace in headless Chrome via CDP:
// open a file, draw a rectangle with the mouse, wait for auto-save.
import { spawn } from "node:child_process";
import { setTimeout as sleep } from "node:timers/promises";
import os from "node:os";

const [url, chromePath, port] = process.argv.slice(2);
const dbgPort = 9333;
const profileDir = `${os.tmpdir()}/penpot-cdp-profile-${Date.now()}`;

const chrome = spawn(chromePath, [
  "--headless=new",
  "--disable-gpu",
  "--no-sandbox",
  `--remote-debugging-port=${dbgPort}`,
  `--user-data-dir=${profileDir}`,
  "--window-size=1400,900",
  "about:blank",
], { stdio: "ignore" });

async function getTarget() {
  for (let i = 0; i < 40; i++) {
    try {
      const res = await fetch(`http://127.0.0.1:${dbgPort}/json/list`);
      const list = await res.json();
      const page = list.find((t) => t.type === "page");
      if (page) return page.webSocketDebuggerUrl;
    } catch {}
    await sleep(250);
  }
  throw new Error("no CDP target");
}

const wsUrl = await getTarget();
const ws = new WebSocket(wsUrl);
await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
let nextId = 1;
const pending = new Map();
ws.onmessage = (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) {
    const { resolve, reject } = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.error) reject(new Error(JSON.stringify(msg.error)));
    else resolve(msg.result);
  }
};
function send(method, params = {}) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params }));
  });
}
async function evaluate(expr) {
  const r = await send("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true });
  return r.result?.value;
}

await send("Page.enable");
await send("Runtime.enable");
await send("Emulation.setDeviceMetricsOverride", { width: 1400, height: 900, deviceScaleFactor: 1, mobile: false });
await send("Page.navigate", { url });
await sleep(7000);

console.log("title:", await evaluate("document.title"));
console.log("layers before:", await evaluate("document.querySelectorAll('[data-testid=\"layer-item\"]').length"));
const rect = await evaluate(`(() => { const el = document.querySelector('[data-testid="viewport"]'); if (!el) return null; const r = el.getBoundingClientRect(); return {x: r.x, y: r.y, w: r.width, h: r.height}; })()`);
console.log("viewport:", JSON.stringify(rect));
if (!rect) { chrome.kill(); process.exit(2); }

const cx = Math.round(rect.x + rect.w / 2);
const cy = Math.round(rect.y + rect.h / 2);

// Focus the canvas with a click.
await send("Input.dispatchMouseEvent", { type: "mousePressed", x: cx, y: cy, button: "left", clickCount: 1 });
await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: cx, y: cy, button: "left", clickCount: 1 });
await sleep(300);

// Select the rectangle tool with the keyboard shortcut.
await send("Input.dispatchKeyEvent", { type: "keyDown", key: "r", code: "KeyR", text: "r", windowsVirtualKeyCode: 82 });
await send("Input.dispatchKeyEvent", { type: "keyUp", key: "r", code: "KeyR", windowsVirtualKeyCode: 82 });
await sleep(500);

// Drag to draw a rectangle.
const x1 = cx - 120, y1 = cy - 80, x2 = cx + 40, y2 = cy + 30;
await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: x1, y: y1 });
await send("Input.dispatchMouseEvent", { type: "mousePressed", x: x1, y: y1, button: "left", clickCount: 1 });
for (let i = 1; i <= 6; i++) {
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: x1 + ((x2 - x1) * i) / 6, y: y1 + ((y2 - y1) * i) / 6, button: "left", buttons: 1 });
  await sleep(40);
}
await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: x2, y: y2, button: "left", clickCount: 1 });
await sleep(5000);

console.log("layers after:", await evaluate("document.querySelectorAll('[data-testid=\"layer-item\"]').length"));
console.log("layer names:", await evaluate(`Array.from(document.querySelectorAll('[data-testid="layer-row"]')).map(e => e.textContent.trim()).join(' | ')`));
ws.close();
chrome.kill();
process.exit(0);
