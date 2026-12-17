"""Replay the captured JVM oracle calls against the Rust backend and compare.

Usage: python parity.py <port>

Needs a running Rust backend (`penpot_backend`) with a fresh data directory.
The script skips registration calls (the Rust backend is single-user), maps
the UUIDs from the oracle capture to the new Rust objects as it goes, and
compares HTTP status plus the shape (keys, tagged wrappers, scalar kinds) of
every response.
"""
import copy
import json
import sys
import urllib.error
import urllib.parse
import urllib.request
import uuid

PORT = int(sys.argv[1])
BASE = f"http://127.0.0.1:{PORT}"
ORACLE = json.load(open("fixtures.json", encoding="utf-8"))
ZERO = "00000000-0000-0000-0000-000000000000"


def tdec(v):
    if isinstance(v, str):
        if v.startswith("~:"):
            return ["kw", v[2:]]
        if v.startswith("~u"):
            return ["uuid", v[2:]]
        if v.startswith("~m"):
            return ["inst", int(v[2:])]
        if v.startswith("~t"):
            return ["inst", int(v[2:])]
        if v.startswith("~~"):
            return v[1:]
        if v.startswith("~i"):
            return int(v[2:])
        return v
    if isinstance(v, list):
        if v and v[0] == "^ ":
            out = {}
            for k, x in zip(v[1::2], v[2::2]):
                kk = tdec(k)
                ok = kk[1] if isinstance(kk, list) and kk and kk[0] == "kw" else (kk[1] if isinstance(kk, list) and kk and kk[0] == "uuid" else kk)
                if not isinstance(ok, str):
                    ok = json.dumps(tdec(k))
                out[ok] = tdec(x)
            return out
        if len(v) == 2 and isinstance(v[0], str) and v[0] in ("~#set", "~#ordered-map", "~#point"):
            return {"__tag": v[0], "val": tdec(v[1])}
        if v and isinstance(v[0], str) and v[0].startswith("~#"):
            return {"__tag": v[0], "val": tdec(v[1])}
        return [tdec(x) for x in v]
    if isinstance(v, dict):
        return {k: tdec(x) for k, x in v.items()}
    return v


def rpc(name, params=None, method=None, raw_params=None):
    if method is None:
        method = "GET" if name.startswith("get-") else "POST"
    url = f"{BASE}/api/main/methods/{name}"
    data = None
    headers = {"accept": "application/transit+json"}
    if method == "GET":
        if params:
            url += "?" + urllib.parse.urlencode(params)
    else:
        if raw_params is not None:
            data = json.dumps(raw_params, separators=(",", ":")).encode()
        else:
            data = json.dumps(params or {}, separators=(",", ":")).encode()
        headers["content-type"] = "application/transit+json; charset=utf-8"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req) as r:
            raw = r.read().decode()
            return r.status, (tdec(json.loads(raw)) if raw.strip() else None)
    except urllib.error.HTTPError as e:
        raw = e.read().decode()
        return e.code, (tdec(json.loads(raw)) if raw.strip() else None)


def shape(v):
    if v is None:
        return "null"
    if isinstance(v, bool):
        return "bool"
    if isinstance(v, (int, float)):
        return "num"
    if isinstance(v, str):
        return "str"
    if isinstance(v, dict):
        if set(v.keys()) == {"__tag", "val"} and isinstance(v["__tag"], str) and v["__tag"].startswith("~#"):
            return {"__tag": v["__tag"], "val": shape(v["val"])}
        import re
        uuid_re = re.compile(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")
        return {(("<uuid>" if uuid_re.match(k) else k)): shape(v[k]) for k in sorted(v.keys())}
    if isinstance(v, list):
        if len(v) == 2 and isinstance(v[0], str):
            if v[0] in ("uuid", "inst", "kw"):
                return [v[0], "V"]
            if v[0] in ("set", "ordered-map"):
                items = v[1] if isinstance(v[1], list) else []
                first = shape(items[0]) if items else None
                if v[0] == "ordered-map" and items:
                    first = ["pair", shape(items[0][0]) if items[0] else None, shape(items[0][1]) if items[0] and len(items[0]) > 1 else None]
                return [v[0], first]
            if v[0] == "list":
                return ["list", shape(v[1][0]) if len(v) > 1 and v[1] else None]
        return ["list", shape(v[0]) if v else None]
    return "other"


def diff(a, b, path="$", out=None):
    if out is None:
        out = []
    if len(out) > 25:
        return out
    if type(a) != type(b):
        # "num" vs "num" are both str; only mismatched structure lands here
        out.append(f"{path}: oracle={a!r} rust={b!r}")
        return out
    if isinstance(a, dict):
        for k in sorted(set(a) | set(b)):
            if k not in a:
                out.append(f"{path}.{k}: only in rust ({b[k]!r})")
            elif k not in b:
                out.append(f"{path}.{k}: missing in rust (oracle {a[k]!r})")
            else:
                diff(a[k], b[k], f"{path}.{k}", out)
    elif isinstance(a, list):
        if len(a) != len(b):
            out.append(f"{path}: len oracle={len(a)} rust={len(b)}")
        for i in range(min(len(a), len(b))):
            diff(a[i], b[i], f"{path}[{i}]", out)
    elif a != b:
        out.append(f"{path}: oracle={a!r} rust={b!r}")
    return out


def collect_uuids(v, out):
    if isinstance(v, list):
        if len(v) == 2 and v[0] == "uuid" and isinstance(v[1], str):
            out.add(v[1])
        else:
            for x in v:
                collect_uuids(x, out)
    elif isinstance(v, dict):
        for k, x in v.items():
            collect_uuids(x, out)


def rewrite(v, idmap):
    """Rewrite transit strings (or decoded values) replacing mapped UUIDs."""
    if isinstance(v, str):
        out = v
        for old, new in idmap.items():
            out = out.replace(old, new)
        return out
    if isinstance(v, list):
        return [rewrite(x, idmap) for x in v]
    if isinstance(v, dict):
        return {rewrite(k, idmap): rewrite(x, idmap) for k, x in v.items()}
    return v


def values(v, out):
    if isinstance(v, dict):
        for x in v.values():
            values(x, out)
    elif isinstance(v, list):
        for x in v:
            values(x, out)
    else:
        out.append(v)


def uuids_in(v):
    out = set()
    collect_uuids(v, out)
    return out


def main():
    calls = ORACLE["calls"]
    idmap = {}
    # Fake session id for update-file (oracle session id is not a DB id).
    for i, call in enumerate(calls):
        name = call["command"]
        if name in ("prepare-register-profile", "register-profile", "login-with-password"):
            continue
        params = call.get("params")
        method = call.get("method", "GET")
        oracle_status = call["status"]
        oracle_resp = call["response"]

        raw = copy.deepcopy(params)
        if isinstance(raw, list):
            raw = rewrite(raw, idmap)
        elif isinstance(raw, dict):
            raw = rewrite(raw, idmap)

        # Our single-user backend does not know the oracle registration token.
        if name == "get-fonts":
            print(f"SKIP  #{i:2d} get-fonts (JVM 404; embedded build has no fonts)")
            continue

        if method == "GET" and isinstance(raw, list):
            # GET params are encoded as a transit map in the fixture? capture
            # used query params; convert decoded transit map if needed.
            if raw and isinstance(raw[0], str) and raw[0] == "^ ":
                raw = tdec(raw)
            if isinstance(raw, list):
                print(f"SKIP  #{i:2d} {name}: unsupported GET params {raw[:3]}")
                continue
        if method == "GET":
            query = {}
            if isinstance(raw, dict):
                for k, v in raw.items():
                    if isinstance(v, list) and len(v) == 2 and v[0] == "uuid":
                        query[k] = v[1]
                    elif isinstance(v, list) and len(v) == 2 and v[0] == "kw":
                        query[k] = v[1]
                    else:
                        query[k] = str(v)
            status, resp = rpc(name, query, method="GET")
        else:
            status, resp = rpc(name, method="POST", raw_params=raw)

        import os
        if os.environ.get("PARITY_DEBUG"):
            print(f"  [debug] #{i} {name} params={json.dumps(raw)[:200]} query={json.dumps(locals().get('query'))[:200]} -> {status} {json.dumps(resp)[:200]}")
        diffs = []
        if status != oracle_status:
            diffs.append(f"status: oracle={oracle_status} rust={status} body={json.dumps(resp)[:220]}")
        else:
            diffs = diff(shape(oracle_resp), shape(resp))

        if diffs:
            print(f"DIFF  #{i:2d} {name} (status {status}):")
            for d in diffs:
                print("      ", d)
        else:
            print(f"ok    #{i:2d} {name} (status {status})")

        # Learn new id mappings for objects created in Rust.
        if status == 200 and isinstance(resp, dict) and isinstance(oracle_resp, dict):
            if name == "create-team":
                oc = uuids_in(oracle_resp)
                rc = uuids_in(resp)
                by_key = lambda d, key: d[key][1] if isinstance(d.get(key), list) else None
                if by_key(oracle_resp, "id") and by_key(resp, "id"):
                    idmap[by_key(oracle_resp, "id")] = by_key(resp, "id")
                if by_key(oracle_resp, "default-project-id") and by_key(resp, "default-project-id"):
                    idmap[by_key(oracle_resp, "default-project-id")] = by_key(resp, "default-project-id")
            elif name == "create-project":
                oid = oracle_resp["id"][1]
                rid = resp["id"][1]
                idmap[oid] = rid
            elif name == "create-file":
                idmap[oracle_resp["id"][1]] = resp["id"][1]
                try:
                    idmap[oracle_resp["data"]["pages"][0][1]] = resp["data"]["pages"][0][1]
                except (KeyError, IndexError, TypeError):
                    pass
            elif name == "create-comment-thread":
                idmap[oracle_resp["id"][1]] = resp["id"][1]
                if "comment-id" in oracle_resp and "comment-id" in resp:
                    idmap[oracle_resp["comment-id"][1]] = resp["comment-id"][1]
            elif name == "create-comment":
                idmap[oracle_resp["id"][1]] = resp["id"][1]
        if status == 200 and name == "get-teams" and isinstance(resp, list) and isinstance(oracle_resp, list):
            for ot, rt in zip(oracle_resp, resp):
                try:
                    idmap[ot["id"][1]] = rt["id"][1]
                except (KeyError, IndexError, TypeError):
                    pass

    print("parity replay done")


if __name__ == "__main__":
    main()
