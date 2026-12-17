// Two-client WebSocket test for the embedded Rust backend.
// Usage: node ws_two_clients.mjs <port>
// Opens two `/ws/notifications` sockets, subscribes both to a fresh file,
// saves a rectangle through one session via HTTP `update-file`, and checks
// that the other session receives `:file-change` (and the sender does not).

const port = process.argv[2];
if (!port) {
  console.error("usage: node ws_two_clients.mjs <port>");
  process.exit(2);
}
const base = `http://127.0.0.1:${port}`;
const wsBase = `ws://127.0.0.1:${port}/ws/notifications`;

function tdec(v) {
  if (typeof v === "string") {
    if (v.startsWith("~:")) return { kw: v.slice(2) };
    if (v.startsWith("~u")) return v.slice(2);
    if (v.startsWith("~m")) return Number(v.slice(2));
    if (v.startsWith("~~")) return v.slice(1);
    if (v.startsWith("~i")) return Number(v.slice(2));
    return v;
  }
  if (Array.isArray(v)) {
    if (v[0] === "^ ") {
      const out = {};
      for (let i = 1; i + 1 < v.length; i += 2) {
        const k = tdec(v[i]);
        const key = typeof k === "object" && k && k.kw ? k.kw : String(k);
        out[key] = tdec(v[i + 1]);
      }
      return out;
    }
    if (typeof v[0] === "string" && v[0].startsWith("~#")) {
      return { __tag: v[0], val: tdec(v[1]) };
    }
    return v.map(tdec);
  }
  if (v && typeof v === "object") {
    const out = {};
    for (const [k, x] of Object.entries(v)) out[k] = tdec(x);
    return out;
  }
  return v;
}

async function plainRpc(name, params = {}, { get = false } = {}) {
  let url = `${base}/api/main/methods/${name}`;
  const headers = { "content-type": "application/json", accept: "application/json" };
  let body;
  if (get) {
    url += "?" + new URLSearchParams(params).toString();
  } else {
    body = JSON.stringify(params);
  }
  const resp = await fetch(url, { method: get ? "GET" : "POST", headers, body });
  const text = await resp.text();
  return { status: resp.status, body: text ? JSON.parse(text) : null };
}

function fail(msg) {
  console.error("FAIL:", msg);
  process.exit(1);
}
function check(cond, msg) {
  if (!cond) fail(msg);
  console.log("ok:", msg);
}

const profile = await plainRpc("get-profile", {}, { get: true });
check(profile.status === 200, "get-profile");
const projectId = profile.body["default-project-id"];
const created = await plainRpc("create-file", { name: "WS test file", "project-id": projectId });
check(created.status === 200, "create-file");
const file = created.body;
const fileId = file.id;
const pageId = file.data.pages[0];
const zero = "00000000-0000-0000-0000-000000000000";

const sid1 = crypto.randomUUID();
const sid2 = crypto.randomUUID();

function openClient(sid, label) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(`${wsBase}?session-id=${sid}`);
    const messages = [];
    const waiters = [];
    ws.addEventListener("message", (ev) => {
      let msg;
      try {
        msg = tdec(JSON.parse(ev.data));
      } catch (e) {
        msg = { raw: ev.data };
      }
      messages.push(msg);
      for (const w of [...waiters]) {
        if (w.pred(msg)) {
          waiters.splice(waiters.indexOf(w), 1);
          clearTimeout(w.timer);
          w.resolve(msg);
        }
      }
    });
    ws.addEventListener("open", () => resolve({ ws, messages, wait: (pred, ms = 4000) => new Promise((res, rej) => {
      const existing = messages.find(pred);
      if (existing) return res(existing);
      const w = { pred, resolve: res, timer: setTimeout(() => {
        waiters.splice(waiters.indexOf(w), 1);
        rej(new Error(`${label}: timeout waiting for message`));
      }, ms) };
      waiters.push(w);
    }), send: (obj) => ws.send(JSON.stringify(obj)) }));
    ws.addEventListener("error", (e) => reject(new Error(`${label}: ws error ${e.message || e}`)));
  });
}

const c1 = await openClient(sid1, "client1");
const c2 = await openClient(sid2, "client2");
c1.send({ type: "open", "session-id": sid1 });
c2.send({ type: "open", "session-id": sid2 });
c1.send({ type: "subscribe-file", "file-id": fileId });
c2.send({ type: "subscribe-file", "file-id": fileId });
await c1.wait((m) => m && m.type && m.type.kw === "join-file" && m["session-id"] === sid2);
await c2.wait((m) => m && m.type && m.type.kw === "presence");
check(true, "clients connected and subscribed");

// Client 1 saves through HTTP.
const sid1Http = sid1;
const rectId = crypto.randomUUID();
const change = {
  type: "add-obj",
  id: rectId,
  "page-id": pageId,
  "frame-id": zero,
  "parent-id": zero,
  obj: {
    id: rectId,
    type: "rect",
    name: "WS Rect",
    x: 5,
    y: 6,
    width: 20,
    height: 10,
    "frame-id": zero,
    "parent-id": zero,
    shapes: [],
  },
};
const upd = await plainRpc("update-file", {
  id: fileId,
  revn: 0,
  vern: 0,
  "session-id": sid1Http,
  changes: [change],
});
check(upd.status === 200, "update-file saved (revn 0 -> 1)");

const got = await c2.wait((m) => m && m.type && m.type.kw === "file-change");
check(got["file-id"] === fileId, "client2 file-change has file-id");
check(got.revn === 1, "client2 file-change has revn 1");
check(got["session-id"] === sid1Http, "client2 file-change carries sender session-id");
const firstType = got.changes && got.changes[0] && got.changes[0].type;
check(Array.isArray(got.changes) && got.changes.length === 1 && (firstType === "add-obj" || firstType?.kw === "add-obj"), "client2 file-change carries the change");
check(got["profile-id"] === profile.body.id, "client2 file-change has profile-id");

// The sender must not receive its own file-change.
await new Promise((r) => setTimeout(r, 700));
const echoed = c1.messages.some((m) => m && m.type && m.type.kw === "file-change");
check(!echoed, "client1 does not receive its own file-change");

// Realtime change from client 2 reaches client 1 as well.
const sid2Http = sid2;
const upd2 = await plainRpc("update-file", {
  id: fileId,
  revn: 1,
  vern: 0,
  "session-id": sid2Http,
  changes: [{ type: "mod-obj", id: rectId, "page-id": pageId, operations: [{ type: "set", attr: "x", val: 99 }] }],
});
check(upd2.status === 200, "second update-file saved (revn 1 -> 2)");
const got1 = await c1.wait((m) => m && m.type && m.type.kw === "file-change");
check(got1.revn === 2 && got1["session-id"] === sid2Http, "client1 receives client2 file-change with revn 2");

c1.ws.close();
c2.ws.close();
console.log("ALL WS TWO-CLIENT TESTS PASSED");
process.exit(0);
