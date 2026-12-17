"""Capture reference responses from the JVM Penpot backend (oracle).

Run against a live JVM backend (default http://127.0.0.1:6060). Writes
`fixtures.json` next to this script: one entry per RPC call with method,
params, status and decoded response. Ids/timestamps are left as-is; tests
that replay fixtures should normalise them.

Usage: python capture_oracle.py [base_url]
"""

import http.cookiejar
import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request
import uuid

BASE = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:6060"
HERE = os.path.dirname(os.path.abspath(__file__))

jar = http.cookiejar.CookieJar()
opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar))


def kw(name):
    return "~:" + name


def uid(value):
    return "~u" + str(value)


def obj(*pairs):
    out = ["^ "]
    for k, v in pairs:
        out.extend([k, v])
    return out


def tdec(v, cache=None):
    if cache is None:
        cache = []
    return _tdec(v, cache)


CACHEABLE_PREFIXES = ("~:", "~$", "~#")


def _dec_string(s, cache, as_map_key=False):
    if isinstance(s, str) and len(s) >= 2 and s[0] == "^" and s != "^ ":
        if len(s) == 2:
            idx = ord(s[1]) - 48
        else:
            idx = (ord(s[1]) - 48) * 44 + (ord(s[2]) - 48)
        return cache[idx]
    if not isinstance(s, str):
        return s
    if s.startswith("~:"):
        out = ("kw", s[2:])
    elif s.startswith("~u"):
        out = ("uuid", s[2:])
    elif s.startswith("~m"):
        out = ("inst", int(s[2:]))
    elif s.startswith("~~"):
        out = s[1:]
    elif s.startswith("~$"):
        out = ("sym", s[2:])
    elif s.startswith("~#"):
        out = ("tag", s[2:])
    else:
        out = s
    if len(s) >= 4 and (as_map_key or s.startswith(CACHEABLE_PREFIXES)):
        cache.append(out)
    return out


def _tdec(v, cache):
    if isinstance(v, str):
        return _dec_string(v, cache, False)
    if isinstance(v, list):
        if v and v[0] == "^ ":
            out = {}
            for k, x in zip(v[1::2], v[2::2]):
                kk = _dec_string(k, cache, True) if isinstance(k, str) else _tdec(k, cache)
                key = kk[1] if isinstance(kk, tuple) else kk
                out[key] = _tdec(x, cache)
            return out
        if v and isinstance(v[0], str):
            head = _dec_string(v[0], cache, False)
            if isinstance(head, tuple) and head[0] == "tag":
                tag = head[1]
                if tag == "set":
                    return {"__tag": "~#set", "val": [_tdec(x, cache) for x in v[1]]}
                if tag == "ordered-map":
                    pairs = []
                    for x in v[1]:
                        kk = _tdec(x[0], cache)
                        pairs.append((kk[1] if isinstance(kk, tuple) else kk, _tdec(x[1], cache)))
                    return {"__tag": "~#ordered-map", "val": pairs}
                return {"__tag": "~#" + tag, "val": _tdec(v[1], cache) if len(v) > 1 else None}
            out = [head]
            for x in v[1:]:
                out.append(_tdec(x, cache))
            return out
        return [_tdec(x, cache) for x in v]
    return v


def raw_rpc(name, params=None, method=None):
    if method is None:
        method = "GET" if name.startswith("get-") or name.startswith("has-") else "POST"
    url = f"{BASE}/api/main/methods/{name}"
    data = None
    headers = {"accept": "application/transit+json"}
    if method == "GET" and params:
        url += "?" + urllib.parse.urlencode(params)
    elif method == "POST":
        data = json.dumps(params if params is not None else {}, separators=(",", ":")).encode()
        headers["content-type"] = "application/transit+json; charset=utf-8"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with opener.open(req) as r:
            text = r.read().decode()
            return r.status, text
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()


calls = []


def rpc(name, params=None, method=None, save=True):
    st, text = raw_rpc(name, params, method)
    if len(text) > 2000 or name in ('get-profile','get-teams'):
        os.makedirs(os.path.join(HERE, "raw"), exist_ok=True)
        with open(os.path.join(HERE, "raw", name + ".json"), "w", encoding="utf-8") as fh:
            fh.write(text)
    if not text.strip():
        decoded = None
    else:
        try:
            decoded = tdec(json.loads(text))
        except Exception:
            decoded = text
    if save:
        calls.append({"command": name, "method": method or ("GET" if name.startswith("get-") else "POST"), "params": params, "status": st, "response": decoded})
    return st, decoded


def must(st, decoded, label):
    ok = st in (200, 204)
    if not ok:
        print(f"FAIL {label}: status={st} body={decoded}")
    else:
        print(f"ok   {label}")
    return ok


def main():
    email = f"oracle-{uuid.uuid4().hex[:10]}@local.test"
    st, prep = rpc("prepare-register-profile", obj((kw("fullname"), "Oracle User"), (kw("email"), email), (kw("password"), "Oracle-Pass-123!")))
    if st != 200:
        print("prepare-register failed", st, prep)
        return 1
    st, prof = rpc("register-profile", obj((kw("token"), prep["token"])))
    if not must(st, prof, "register-profile"):
        return 1
    st, prof = rpc("login-with-password", obj((kw("email"), email), (kw("password"), "Oracle-Pass-123!")))
    if not must(st, prof, "login-with-password"):
        return 1
    st, prof = rpc("get-profile")
    must(st, prof, "get-profile")
    team_id = prof["default-team-id"][1]
    project_id = prof["default-project-id"][1]

    st, teams = rpc("get-teams")
    must(st, teams, "get-teams")

    # create-team
    st, team = rpc("create-team", obj((kw("name"), "Oracle Team")))
    must(st, team, "create-team")
    st, teams2 = rpc("get-teams")
    must(st, teams2, "get-teams after create-team")

    st, proj = rpc("create-project", obj((kw("team-id"), uid(team_id)), (kw("name"), "Oracle Project")))
    must(st, proj, "create-project")
    project_id = proj["id"][1]

    # create-file
    st, f = rpc("create-file", obj((kw("name"), "Oracle file"), (kw("project-id"), uid(project_id)), (kw("features"), ["~#set", ["fdata/shape-data-type", "fdata/path-data", "styles/v2", "layout/grid", "components/v2", "plugins/runtime", "design-tokens/v1", "tokens/numeric-input", "variants/v1"]])))
    must(st, f, "create-file")
    file_id = f["id"][1]
    page_id = f["data"]["pages"][0][1]
    data_keys = sorted(f["data"].keys())
    print("file data keys:", data_keys)

    st, gf = rpc("get-file", {"id": file_id})
    must(st, gf, "get-file")

    # update-file: add a rect
    rect_id = str(uuid.uuid4())
    shape = obj(
        (kw("id"), uid(rect_id)), (kw("type"), kw("rect")), (kw("name"), "Oracle Rect"),
        (kw("x"), 10), (kw("y"), 20), (kw("width"), 100), (kw("height"), 50),
        (kw("rotation"), 0),
        (kw("selrect"), obj((kw("x"), 10), (kw("y"), 20), (kw("width"), 100), (kw("height"), 50),
                            (kw("x1"), 10), (kw("y1"), 20), (kw("x2"), 110), (kw("y2"), 70))),
        (kw("points"), [obj((kw("x"), 10), (kw("y"), 20)), obj((kw("x"), 110), (kw("y"), 20)),
                        obj((kw("x"), 110), (kw("y"), 70)), obj((kw("x"), 10), (kw("y"), 70))]),
        (kw("transform"), obj((kw("a"), 1), (kw("b"), 0), (kw("c"), 0), (kw("d"), 1), (kw("e"), 0), (kw("f"), 0))),
        (kw("transform-inverse"), obj((kw("a"), 1), (kw("b"), 0), (kw("c"), 0), (kw("d"), 1), (kw("e"), 0), (kw("f"), 0))),
        (kw("frame-id"), uid("00000000-0000-0000-0000-000000000000")),
        (kw("parent-id"), uid("00000000-0000-0000-0000-000000000000")),
        (kw("shapes"), []), (kw("proportion"), 1), (kw("proportion-lock"), False),
        (kw("r1"), 0), (kw("r2"), 0), (kw("r3"), 0), (kw("r4"), 0),
        (kw("fills"), [obj((kw("fill-color"), "#FF0000"), (kw("fill-opacity"), 1))]),
        (kw("strokes"), []),
        (kw("hide-in-viewer"), False), (kw("grow-type"), kw("fixed")),
    )
    changes = [obj(
        (kw("type"), kw("add-obj")), (kw("id"), uid(rect_id)), (kw("page-id"), uid(page_id)),
        (kw("frame-id"), uid("00000000-0000-0000-0000-000000000000")),
        (kw("parent-id"), uid("00000000-0000-0000-0000-000000000000")),
        (kw("obj"), shape),
    )]
    sid = str(uuid.uuid4())
    st, res = rpc("update-file", obj((kw("id"), uid(file_id)), (kw("revn"), 0), (kw("vern"), 0), (kw("session-id"), uid(sid)), (kw("changes"), changes)))
    must(st, res, "update-file add-obj")

    st, err = rpc("update-file", obj((kw("id"), uid(file_id)), (kw("revn"), 99), (kw("vern"), 0), (kw("session-id"), uid(sid)), (kw("changes"), [])))
    print("ok   update-file revn conflict" if st == 400 else f"FAIL revn conflict {st} {err}")

    st, err = rpc("update-file", obj((kw("id"), uid(file_id)), (kw("revn"), 1), (kw("vern"), 5), (kw("session-id"), uid(sid)), (kw("changes"), [])))
    print("ok   update-file vern conflict" if st == 400 else f"FAIL vern conflict {st} {err}")

    # tokens: start with set-tokens-lib, then set-token / set-token-set / set-token-theme
    def tagged(tag, mapv):
        return ["~#" + tag, mapv]

    token_id = str(uuid.uuid4())
    set_id = str(uuid.uuid4())
    theme_id = str(uuid.uuid4())
    hidden_theme = tagged("penpot/token-theme", obj(
        (kw("id"), uid("00000000-0000-0000-0000-000000000000")),
        (kw("name"), "__PENPOT__HIDDEN__TOKEN__THEME__"), (kw("group"), ""),
        (kw("description"), ""), (kw("is-source"), False), (kw("external-id"), ""),
        (kw("modified-at"), "~m1797450000000"),
        (kw("sets"), ["~#set", []]),
    ))
    def omap(pairs):
        return ["~#ordered-map", [[k, v] for k, v in pairs]]

    token_set = tagged("penpot/token-set", obj(
        (kw("id"), uid(set_id)), (kw("name"), "Set 1"), (kw("description"), ""),
        (kw("tokens"), omap([])),
    ))
    tokens_lib = tagged("penpot/tokens-lib", obj(
        (kw("sets"), omap([("S-Set 1", token_set)])),
        (kw("themes"), omap([("", omap([("__PENPOT__HIDDEN__TOKEN__THEME__", hidden_theme)]))])),
        (kw("active-themes"), ["~#set", []]),
    ))
    st, gf_t = rpc("get-file", {"id": file_id})
    revn = gf_t["revn"]
    st, res = rpc("update-file", obj((kw("id"), uid(file_id)), (kw("revn"), revn), (kw("vern"), 0), (kw("session-id"), uid(sid)), (kw("changes"), [obj((kw("type"), kw("set-tokens-lib")), (kw("tokens-lib"), tokens_lib))])))
    must(st, res, "update-file set-tokens-lib")
    st, gf2 = rpc("get-file", {"id": file_id})
    must(st, gf2, "get-file after set-tokens-lib")
    print("tokens-lib after set-tokens-lib:", json.dumps(gf2["data"].get("tokens-lib"))[:500])

    attrs = obj((kw("id"), uid(token_id)), (kw("name"), "brand"), (kw("type"), kw("color")), (kw("value"), "#3366FF"), (kw("description"), ""))
    set_token_change = obj((kw("type"), kw("set-token")), (kw("set-id"), uid(set_id)), (kw("token-id"), uid(token_id)), (kw("attrs"), attrs))
    st, res = rpc("update-file", obj((kw("id"), uid(file_id)), (kw("revn"), gf2["revn"]), (kw("vern"), 0), (kw("session-id"), uid(sid)), (kw("changes"), [set_token_change])))
    must(st, res, "update-file set-token")
    st, gf3 = rpc("get-file", {"id": file_id})
    print("tokens-lib after set-token:", json.dumps(gf3["data"].get("tokens-lib"))[:900])

    # components: create main component shape, add component, then del-component
    comp_id = str(uuid.uuid4())
    comp_shape_id = str(uuid.uuid4())
    cshape = obj(
        (kw("id"), uid(comp_shape_id)), (kw("type"), kw("rect")), (kw("name"), "Comp Rect"),
        (kw("x"), 200), (kw("y"), 20), (kw("width"), 80), (kw("height"), 40), (kw("rotation"), 0),
        (kw("selrect"), obj((kw("x"), 200), (kw("y"), 20), (kw("width"), 80), (kw("height"), 40),
                            (kw("x1"), 200), (kw("y1"), 20), (kw("x2"), 280), (kw("y2"), 60))),
        (kw("points"), [obj((kw("x"), 200), (kw("y"), 20)), obj((kw("x"), 280), (kw("y"), 20)),
                        obj((kw("x"), 280), (kw("y"), 60)), obj((kw("x"), 200), (kw("y"), 60))]),
        (kw("transform"), obj((kw("a"), 1), (kw("b"), 0), (kw("c"), 0), (kw("d"), 1), (kw("e"), 0), (kw("f"), 0))),
        (kw("transform-inverse"), obj((kw("a"), 1), (kw("b"), 0), (kw("c"), 0), (kw("d"), 1), (kw("e"), 0), (kw("f"), 0))),
        (kw("frame-id"), uid("00000000-0000-0000-0000-000000000000")),
        (kw("parent-id"), uid("00000000-0000-0000-0000-000000000000")),
        (kw("shapes"), []), (kw("proportion"), 1), (kw("proportion-lock"), False),
        (kw("r1"), 0), (kw("r2"), 0), (kw("r3"), 0), (kw("r4"), 0),
        (kw("fills"), [obj((kw("fill-color"), "#00FF00"), (kw("fill-opacity"), 1))]),
        (kw("strokes"), []), (kw("hide-in-viewer"), False), (kw("grow-type"), kw("fixed")),
        (kw("component-id"), uid(comp_id)), (kw("component-root"), True),
    )
    revn = gf3["revn"]
    changes = [
        obj((kw("type"), kw("add-obj")), (kw("id"), uid(comp_shape_id)), (kw("page-id"), uid(page_id)),
            (kw("frame-id"), uid("00000000-0000-0000-0000-000000000000")),
            (kw("parent-id"), uid("00000000-0000-0000-0000-000000000000")), (kw("obj"), cshape)),
        obj((kw("type"), kw("add-component")), (kw("id"), uid(comp_id)), (kw("name"), "Comp"), (kw("path"), ""),
            (kw("main-instance-id"), uid(comp_shape_id)), (kw("main-instance-page"), uid(page_id))),
    ]
    st, res = rpc("update-file", obj((kw("id"), uid(file_id)), (kw("revn"), revn), (kw("vern"), 0), (kw("session-id"), uid(sid)), (kw("changes"), changes)))
    must(st, res, "update-file add-component")
    st, gf_r = rpc("get-file", {"id": file_id})
    revn = gf_r["revn"]
    st, gf4 = rpc("get-file", {"id": file_id})
    print("component:", json.dumps(gf4["data"].get("components", {}).get(comp_id))[:500])

    st, res = rpc("update-file", obj((kw("id"), uid(file_id)), (kw("revn"), revn), (kw("vern"), 0), (kw("session-id"), uid(sid)), (kw("changes"), [obj((kw("type"), kw("del-component")), (kw("id"), uid(comp_id)))])))
    must(st, res, "update-file del-component")
    st, gf_r = rpc("get-file", {"id": file_id})
    revn = gf_r["revn"]
    st, gf5 = rpc("get-file", {"id": file_id})
    print("component after del:", json.dumps(gf5["data"].get("components", {}).get(comp_id))[:500])
    print("shape after del:", json.dumps(gf5["data"]["pages-index"][page_id]["objects"].get(comp_shape_id))[:500])
    print("root shapes after del:", json.dumps(gf5["data"]["pages-index"][page_id]["objects"]["00000000-0000-0000-0000-000000000000"].get("shapes"))[:500])

    # comments: create thread anchored to the rect
    st, thread = rpc("create-comment-thread", obj(
        (kw("file-id"), uid(file_id)), (kw("page-id"), uid(page_id)), (kw("position"), obj((kw("x"), 10), (kw("y"), 20))),
        (kw("content"), "Oracle thread"), (kw("frame-id"), uid("00000000-0000-0000-0000-000000000000")),
        (kw("href"), "http://localhost:9001/#/workspace/" + project_id + "/" + file_id),
    ))
    must(st, thread, "create-comment-thread")
    thread_id = None
    if st == 200 and isinstance(thread, dict):
        thread_id = thread.get("id")[1] if isinstance(thread.get("id"), tuple) else None
        print("thread:", json.dumps(thread)[:500])
    st, threads = rpc("get-comment-threads", {"file-id": file_id})
    must(st, threads, "get-comment-threads")
    print("threads:", json.dumps(threads)[:700])
    st, unread = rpc("get-unread-comment-threads", {"file-id": file_id, "team-id": team_id})
    must(st, unread, "get-unread-comment-threads")
    if thread_id:
        st, comment = rpc("create-comment", obj((kw("thread-id"), uid(thread_id)), (kw("content"), "Oracle comment")))
        must(st, comment, "create-comment")
        comment_id = comment.get("id")[1] if isinstance(comment, dict) and isinstance(comment.get("id"), tuple) else None
        st, threads2 = rpc("get-comment-threads", {"file-id": file_id})
        print("threads after comment:", json.dumps(threads2)[:900])
        st, users = rpc("get-profiles-for-file-comments", {"file-id": file_id})
        must(st, users, "get-profiles-for-file-comments")
        if comment_id:
            st, upd = rpc("update-comment", obj((kw("id"), uid(comment_id)), (kw("content"), "Oracle comment edited")))
            must(st, upd, "update-comment")
        st, upd = rpc("update-comment-thread", obj((kw("id"), uid(thread_id)), (kw("is-resolved"), True)))
        must(st, upd, "update-comment-thread")
        st, threads3 = rpc("get-comment-threads", {"file-id": file_id})
        print("threads after resolve:", json.dumps(threads3)[:900])

    # fonts
    st, fonts = rpc("get-fonts")
    print("get-fonts status", st, "count", len(fonts) if isinstance(fonts, list) else fonts)
    if st == 200 and isinstance(fonts, list) and fonts:
        print("first font:", json.dumps(fonts[0])[:400])

    with open(os.path.join(HERE, "fixtures.json"), "w", encoding="utf-8") as fh:
        json.dump({"base": BASE, "calls": calls}, fh, indent=1)
    print(f"wrote {len(calls)} calls to fixtures.json")
    return 0


if __name__ == "__main__":
    sys.exit(main())
