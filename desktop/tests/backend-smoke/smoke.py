import json, sys, urllib.request, urllib.error, urllib.parse, uuid, struct, zlib

PORT = int(sys.argv[1])
BASE = f"http://127.0.0.1:{PORT}"


def tdec(v):
    if isinstance(v, str):
        if v.startswith("~:"):
            return ("kw", v[2:])
        if v.startswith("~u"):
            return ("uuid", v[2:])
        if v.startswith("~m"):
            return ("inst", int(v[2:]))
        if v.startswith("~~"):
            return v[1:]
        return v
    if isinstance(v, list):
        if v and v[0] == "^ ":
            out = {}
            for k, x in zip(v[1::2], v[2::2]):
                kk = tdec(k)
                out[kk[1] if isinstance(kk, tuple) else kk] = tdec(x)
            return out
        if v and isinstance(v[0], str) and v[0].startswith("~#"):
            return {"__tag": v[0], "val": tdec(v[1])}
        return [tdec(x) for x in v]
    return v


def rpc(name, params=None, method=None):
    if method is None:
        method = "GET" if name.startswith("get-") else "POST"
    url = f"{BASE}/api/main/methods/{name}"
    data = None
    headers = {"accept": "application/transit+json"}
    if method == "GET" and params:
        url += "?" + urllib.parse.urlencode(params)
    elif method == "POST":
        data = json.dumps(params or {}, separators=(",", ":")).encode()
        headers["content-type"] = "application/transit+json; charset=utf-8"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req) as r:
            raw = r.read().decode()
            return r.status, (tdec(json.loads(raw)) if raw.strip() else None), dict(r.headers)
    except urllib.error.HTTPError as e:
        raw = e.read().decode()
        return e.code, (tdec(json.loads(raw)) if raw.strip() else None), dict(e.headers)


def uid(v):
    return v[1] if isinstance(v, tuple) else v


def check(cond, msg):
    if not cond:
        print("FAIL:", msg)
        sys.exit(1)
    print("ok:", msg)


# 1. profile
st, prof, _ = rpc("get-profile")
check(st == 200 and prof["email"] == "local@penpot.local", "get-profile returns local profile")
check("v2-info-shown" in prof["props"] and "release-notes-viewed" in prof["props"], "props include onboarding keys")
team_id = uid(prof["default-team-id"])

# 2. teams/projects
st, teams, _ = rpc("get-teams")
check(st == 200 and isinstance(teams, list) and len(teams) == 1, "get-teams returns single team")
check(teams[0]["permissions"]["is-owner"] is True, "team permissions shape")
st, stats, _ = rpc("get-team-stats", {"team-id": team_id})
check(st == 200 and "projects" in stats and "files" in stats, "get-team-stats shape")

st, proj, _ = rpc("create-project", {"~:team-id": "~u" + team_id, "~:name": "Smoke Project"})
check(st == 200 and proj["name"] == "Smoke Project" and proj["is-pinned"] is False, "create-project returns project")
new_proj = uid(proj["id"])
st, projs, _ = rpc("get-projects", {"team-id": team_id})
check(st == 200 and any(uid(p["id"]) == new_proj for p in projs), "get-projects lists new project")

# 3. create-file
st, f, _ = rpc("create-file", {"~:name": "Test file", "~:project-id": "~u" + new_proj, "~:features": ["~#set", ["layout/grid", "render-wasm/v1"]]})
check(st == 200, "create-file 200")
fid = uid(f["id"])
data = f["data"]
pages = data["pages"]
pi = data["pages-index"]
check(len(pages) == 1, "create-file has one page")
page_id = uid(pages[0]); page = pi[page_id]
root = page["objects"]["00000000-0000-0000-0000-000000000000"]
check(root["name"] == "Root Frame" and root["type"] == ("kw", "frame"), "root frame present")
check(data["options"]["components-v2"] is True, "file options components-v2")
check(f["version"] == 67 and f["revn"] == 0 and f["vern"] == 0, "file version/revn/vern")
check(isinstance(f["migrations"], dict) and f["migrations"].get("__tag") == "~#ordered-set", "migrations encoded as ordered set")
check(isinstance(f["features"], dict) and f["features"].get("__tag") == "~#set", "features encoded as set")

# 4. get-file
st, gf, _ = rpc("get-file", {"id": fid})
check(st == 200 and gf["permissions"]["can-edit"] is True and gf["permissions"]["is-logged"] is True, "get-file has permissions")
check("data" in gf and len(gf["data"]["pages-index"][page_id]["objects"]) == 1, "get-file returns data")

# 5. update-file add-obj
rect_id = str(uuid.uuid4())
shape = {
    "~:id": "~u" + rect_id, "~:type": "~:rect", "~:name": "Rect", "~:x": 10, "~:y": 20,
    "~:width": 100, "~:height": 50, "~:frame-id": "~u00000000-0000-0000-0000-000000000000",
    "~:parent-id": "~u00000000-0000-0000-0000-000000000000", "~:shapes": [],
    "~:fills": ["^ ", "~:fill-color", "#FF0000", "~:fill-opacity", 1], "~:strokes": [], "~:rotation": 0,
}
changes = [{"~:type": "~:add-obj", "~:id": "~u" + rect_id, "~:page-id": "~u" + page_id,
            "~:frame-id": "~u00000000-0000-0000-0000-000000000000",
            "~:parent-id": "~u00000000-0000-0000-0000-000000000000", "~:obj": shape}]
sid = str(uuid.uuid4())
st, res, _ = rpc("update-file", {"~:id": "~u" + fid, "~:revn": 0, "~:vern": 0, "~:session-id": "~u" + sid, "~:changes": changes})
check(st == 200 and isinstance(res, list) and len(res) == 1 and res[0]["revn"] == 1, "update-file add-obj returns revn 1")

st, gf, _ = rpc("get-file", {"id": fid})
check(gf["revn"] == 1, "stored revn incremented")
objs = gf["data"]["pages-index"][page_id]["objects"]
check(rect_id in objs, "rect stored in objects")
check(uid(objs[rect_id]["parent-id"]) == "00000000-0000-0000-0000-000000000000", "rect parent-id")
root_shapes = [x[1] if isinstance(x, tuple) else x for x in objs["00000000-0000-0000-0000-000000000000"]["shapes"]]
check(rect_id in root_shapes, "rect added to root shapes")

mod = [{"~:type": "~:mod-obj", "~:id": "~u" + rect_id, "~:page-id": "~u" + page_id, "~:operations": [
    {"~:type": "~:set", "~:attr": "~:x", "~:val": 42},
    {"~:type": "~:assign", "~:value": ["^ ", "~:name", "Renamed", "~:fills", ["~#set", []]]},
    {"~:type": "~:set-touched", "~:touched": ["~#set", ["geometry-group"]]},
]}]
st, res, _ = rpc("update-file", {"~:id": "~u" + fid, "~:revn": 1, "~:vern": 0, "~:session-id": "~u" + sid, "~:changes": mod})
check(st == 200 and res[0]["revn"] == 2, "update-file mod-obj returns revn 2")
st, gf, _ = rpc("get-file", {"id": fid})
o = gf["data"]["pages-index"][page_id]["objects"][rect_id]
check(o["x"] == 42 and o["name"] == "Renamed", "mod-obj set and assign applied")

# conflicts
st, err, _ = rpc("update-file", {"~:id": "~u" + fid, "~:revn": 99, "~:vern": 0, "~:session-id": "~u" + sid, "~:changes": []})
check(st == 400 and err["type"] == ("kw", "validation") and err["code"] == ("kw", "revn-conflict") and err["context"]["stored-revn"] == 2, "revn-conflict error shape")
st, err, _ = rpc("update-file", {"~:id": "~u" + fid, "~:revn": 2, "~:vern": 5, "~:session-id": "~u" + sid, "~:changes": []})
check(st == 409 and err["code"] == ("kw", "vern-conflict") and err["type"] == ("kw", "validation"), "vern-conflict error shape")

bad = [{"~:type": "~:totally-unknown", "~:id": "~u" + rect_id}]
st, err, _ = rpc("update-file", {"~:id": "~u" + fid, "~:revn": 2, "~:vern": 0, "~:session-id": "~u" + sid, "~:changes": bad})
check(st == 400 and err["code"] == ("kw", "change-not-applied"), "unknown change rejected")
st, gf, _ = rpc("get-file", {"id": fid})
check(gf["revn"] == 2 and rect_id in gf["data"]["pages-index"][page_id]["objects"], "failed batch did not change revn/data")

# 6. media upload (multipart)
def png_bytes(w, h):
    raw = b"".join(b"\x00" + bytes([255, 0, 0]) * w for _ in range(h))

    def chunk(t, d):
        c = struct.pack(">I", len(d)) + t + d
        return c + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)

    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


boundary = "----smokeboundary"
png = png_bytes(4, 3)
parts = []
for k, v in [("file-id", fid), ("name", "dot.png"), ("is-local", "true")]:
    parts.append(f'--{boundary}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'.encode())
parts.append(f'--{boundary}\r\nContent-Disposition: form-data; name="content"; filename="dot.png"\r\nContent-Type: image/png\r\n\r\n'.encode() + png + b"\r\n")
parts.append(f'--{boundary}--\r\n'.encode())
body = b"".join(parts)
req = urllib.request.Request(f"{BASE}/api/main/methods/upload-file-media-object", data=body, method="POST",
                             headers={"content-type": f"multipart/form-data; boundary={boundary}", "accept": "application/transit+json"})
try:
    with urllib.request.urlopen(req) as r:
        mobj = tdec(json.loads(r.read().decode()))
        mst = r.status
except urllib.error.HTTPError as e:
    print("media upload failed", e.code, e.read().decode())
    sys.exit(1)
check(mst == 200 and mobj["name"] == "dot.png" and mobj["width"] == 4 and mobj["height"] == 3 and mobj["mtype"] == "image/png", "media upload returns dimensions/mtype")
media_storage = uid(mobj["media-id"])
with urllib.request.urlopen(f"{BASE}/assets/by-id/{media_storage}") as r:
    check(r.status == 200 and r.read() == png and r.headers.get("content-type") == "image/png", "asset served by-id")

# 7. comments lifecycle
st, th, _ = rpc("create-comment-thread", {"~:file-id": "~u" + fid, "~:page-id": "~u" + page_id,
                                      "~:frame-id": "~u00000000-0000-0000-0000-000000000000",
                                      "~:position": ["~#point", ["^ ", "~:x", 10.0, "~:y", 20.0]],
                                      "~:content": "Smoke thread"})
check(st == 200 and th["seqn"] == 1 and th["is-resolved"] is False and th["comment-id"] is not None, "create-comment-thread shape")
check(th["position"]["__tag"] == "~#point" and th["position"]["val"]["x"] == 10.0, "thread position point")
check("content" not in th and "count-comments" not in th, "create-comment-thread omits content/counts")
thread_id = uid(th["id"])
st, ths, _ = rpc("get-comment-threads", {"file-id": fid})
check(st == 200 and len(ths) == 1 and ths[0]["content"] == "Smoke thread" and ths[0]["count-comments"] == 1, "get-comment-threads item shape")
check(ths[0]["file-name"] == "Test file" and ths[0]["team-id"][1] == team_id and ths[0]["project-id"][1] == new_proj, "get-comment-threads file/project/team fields")
st, cm, _ = rpc("create-comment", {"~:thread-id": "~u" + thread_id, "~:content": "Second comment"})
check(st == 200 and cm["content"] == "Second comment" and cm["file-id"][1] == fid and cm["thread-id"][1] == thread_id, "create-comment shape")
check(cm["mentions"]["__tag"] == "~#set" and cm["owner-id"][1] == uid(prof["id"]), "create-comment mentions/owner")
comment_id = uid(cm["id"])
st, ths, _ = rpc("get-comment-threads", {"file-id": fid})
check(st == 200 and ths[0]["count-comments"] == 2 and ths[0]["count-unread-comments"] == 0, "comment counts updated")
st, _, _ = rpc("update-comment", {"~:id": "~u" + comment_id, "~:content": "Edited comment"})
check(st == 204, "update-comment -> 204")
st, cms, _ = rpc("get-comments", {"thread-id": thread_id})
check(st == 200 and len(cms) == 2 and any(c["content"] == "Edited comment" for c in cms), "get-comments returns edited comment")
st, _, _ = rpc("update-comment-thread", {"~:id": "~u" + thread_id, "~:is-resolved": True})
check(st == 204, "update-comment-thread -> 204")
st, ths, _ = rpc("get-comment-threads", {"file-id": fid})
check(st == 200 and ths[0]["is-resolved"] is True, "thread resolved")
st, one, _ = rpc("get-comment-thread", {"file-id": fid, "id": thread_id})
check(st == 200 and one["id"][1] == thread_id and one["count-comments"] == 2, "get-comment-thread item")
st, pf, _ = rpc("get-profiles-for-file-comments", {"file-id": fid})
check(st == 200 and len(pf) == 1 and pf[0]["id"][1] == uid(prof["id"]) and pf[0]["fullname"] == "Local User", "get-profiles-for-file-comments shape")
st, unread, _ = rpc("get-unread-comment-threads", {"team-id": team_id})
check(st == 200 and isinstance(unread, list), "get-unread-comment-threads by team")
st, _, _ = rpc("delete-comment", {"~:id": "~u" + comment_id})
check(st == 204, "delete-comment -> 204")
st, _, _ = rpc("delete-comment-thread", {"~:id": "~u" + thread_id})
check(st == 204, "delete-comment-thread -> 204")
st, ths, _ = rpc("get-comment-threads", {"file-id": fid})
check(st == 200 and ths == [], "threads deleted")

# 7b. multi-team
st, nt, _ = rpc("create-team", {"~:name": "Smoke Team"})
check(st == 200 and nt["name"] == "Smoke Team" and nt["is-default"] is False and nt["default-project-id"] is not None, "create-team shape")
new_team = uid(nt["id"])
new_team_proj = uid(nt["default-project-id"])
st, teams, _ = rpc("get-teams")
check(st == 200 and len(teams) == 2 and teams[0]["id"][1] == team_id, "get-teams lists new team after default")
st, t2, _ = rpc("get-team", {"id": new_team})
check(st == 200 and uid(t2["id"]) == new_team, "get-team by id")
st, p2, _ = rpc("create-project", {"~:team-id": "~u" + new_team, "~:name": "Team2 Project"})
check(st == 200 and p2["team-id"][1] == new_team, "create-project in new team")
st, projs, _ = rpc("get-projects", {"team-id": new_team})
check(st == 200 and len(projs) == 2 and all(uid(p["team-id"]) == new_team for p in projs), "get-projects scoped to team")
st, allp, _ = rpc("get-all-projects", {})
check(st == 200 and sum(1 for p in allp if uid(p["team-id"]) == new_team) == 2 and any(p.get("team-name") == "Smoke Team" for p in allp), "get-all-projects has team names")
st, files2, _ = rpc("get-project-files", {"project-id": new_team_proj})
check(st == 200 and files2 == [], "new team default project has no files")

# 7c. token changes through update-file
set_id = str(uuid.uuid4())
tok_id = str(uuid.uuid4())
tok_changes = [
    {"~:type": "~:set-token-set", "~:id": "~u" + set_id,
     "~:attrs": ["^ ", "~:name", "Smoke", "~:tokens", ["~#ordered-map", []]]},
    {"~:type": "~:set-token", "~:set-id": "~u" + set_id, "~:token-id": "~u" + tok_id,
     "~:attrs": ["^ ", "~:id", "~u" + tok_id, "~:name", "color.primary", "~:type", "~:color", "~:value", "#112233"]},
]
st, res, _ = rpc("update-file", {"~:id": "~u" + fid, "~:revn": 2, "~:vern": 0, "~:session-id": "~u" + sid, "~:changes": tok_changes})
check(st == 200 and res[0]["revn"] == 3, "token changes accepted (revn 3)")
st, gf, _ = rpc("get-file", {"id": fid})
lib = gf["data"]["tokens-lib"]
check(lib["__tag"] == "~#penpot/tokens-lib", "tokens-lib is tagged")
sets_om = dict((k, v) for k, v in lib["val"]["sets"]["val"])
check("S-Smoke" in sets_om, "tokens set stored under S-Smoke")
tset = sets_om["S-Smoke"]
check(tset["__tag"] == "~#penpot/token-set" and uid(tset["val"]["id"]) == set_id, "token-set tagged and has id")
toks_om = dict((k, v) for k, v in tset["val"]["tokens"]["val"])
check("color.primary" in toks_om and toks_om["color.primary"]["__tag"] == "~#penpot/token", "token stored with name key")

# 7d. URL media import (local HTTP server)
import http.server, threading
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/img.png":
            self.send_response(200); self.send_header("content-type", "image/png"); self.send_header("content-length", str(len(png))); self.end_headers(); self.wfile.write(png)
        else:
            self.send_response(404); self.end_headers()
    def log_message(self, *a):
        pass
srv = http.server.HTTPServer(("127.0.0.1", 0), Handler)
port = srv.server_address[1]
threading.Thread(target=srv.serve_forever, daemon=True).start()
st, mobj, _ = rpc("create-file-media-object-from-url", {"~:file-id": "~u" + fid, "~:is-local": True, "~:url": f"http://127.0.0.1:{port}/img.png", "~:name": "remote.png"})
check(st == 200 and mobj["name"] == "remote.png" and mobj["width"] == 4 and mobj["height"] == 3 and mobj["mtype"] == "image/png", "url media import returns dimensions")
with urllib.request.urlopen(f"{BASE}/assets/by-id/{uid(mobj['media-id'])}") as r:
    check(r.status == 200 and r.read() == png, "url-imported asset served")
st, err, _ = rpc("create-file-media-object-from-url", {"~:file-id": "~u" + fid, "~:is-local": True, "~:url": f"http://127.0.0.1:{port}/missing.png"})
check(st == 400 and err["type"] == ("kw", "validation"), "url media import 404 -> validation error")
st, err, _ = rpc("create-file-media-object-from-url", {"~:file-id": "~u" + fid, "~:is-local": True, "~:url": "file:///etc/passwd"})
check(st == 400 and err["type"] == ("kw", "validation"), "url media import rejects non-http schemes")
srv.shutdown()

# 8. stubs
st, v, _ = rpc("get-file-libraries", {"file-id": fid})
check(st == 200 and v == [], "get-file-libraries -> []")
st, v, _ = rpc("push-audit-events", {"~:events": []})
check(st == 200 and v is None, "push-audit-events -> nil")

# 8. rename / duplicate / delete file
st, r, _ = rpc("rename-file", {"~:id": "~u" + fid, "~:name": "Renamed file"})
check(st == 200 and r["name"] == "Renamed file", "rename-file")
st, dup, _ = rpc("duplicate-file", {"~:file-id": "~u" + fid})
check(st == 200 and uid(dup["id"]) != fid and dup["name"] == "Renamed file (copy)", "duplicate-file")
st, _, _ = rpc("delete-file", {"~:id": "~u" + uid(dup["id"])})
st, files, _ = rpc("get-project-files", {"project-id": new_proj})
check(st == 200 and len(files) == 1, "delete-file removes duplicate from listing")

# 9. frontend static + config
with urllib.request.urlopen(f"{BASE}/") as r:
    html = r.read().decode()
    check(r.status == 200 and "penpot" in html.lower(), "index.html served")
with urllib.request.urlopen(f"{BASE}/js/config.js") as r:
    cfg = r.read().decode()
    check(f'penpotPublicURI = "http://127.0.0.1:{PORT}"' in cfg, "config.js has dynamic port")
print("ALL SMOKE TESTS PASSED")
