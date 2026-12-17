# Plan: Embedded Rust Penpot Backend (replace JVM + PostgreSQL + Redis)

Status: **embedded Rust backend is the default (2026-12-17).** The legacy
JVM/PostgreSQL/Redis stack is still available in development with
`PENPOT_DESKTOP_BACKEND=jvm` and stays as the reference oracle, but it is no
longer bundled in the Tauri installer (`bundle.resources` ships only
`resources/offline/frontend/**`). This document is the original
implementation plan for replacing the JVM backend with a native embedded
Rust backend inside the Tauri app.

### Implementation status (2026-12-17)

Code lives in `desktop/src-tauri/src/backend/`: `mod.rs` (axum router, static
SPA, `/js/config.js`, `/readyz`), `transit.rs`, `shapes.rs`, `file_ops.rs`,
`tokens.rs` (token changes), `store.rs` (SQLite WAL), `rpc.rs`, `media.rs`
(multipart + thumbnails + URL import), `stubs.rs` (explicit per-command
table), `ws.rs` (`/ws/notifications`). Standalone dev runner:
`cargo run --example penpot_backend -- <frontend_dir> <data_dir>` (prints
`LISTENING <url>`). Wired into the Tauri shell in `lib.rs`
(`ensure_rust_backend`, status/stop paths, `status.url`).

Verified (2026-12-17):
- 18/18 backend unit tests (`cargo test --lib backend`), including token
  set/token/theme/active-themes/rename-group/move-set ops, `del-component`
  objects capture + `restore-component`, `reg-objects` group selrect, and
  decoding of frontend tagged shape maps (`~#shape`/`~#rect`/`~#point`).
- HTTP smoke (`desktop/tests/backend-smoke/smoke.py`): profile, teams,
  create-team + team-scoped projects, create-file, `update-file` add/mod,
  revn 400 / vern 409 conflict bodies, unknown-change rollback, media upload
  + thumbnails, URL media import from a local HTTP server (plus error paths),
  comment thread/comment lifecycle (204 mutations), token set + token via
  `update-file`, stubs, file lifecycle, static + `config.js`.
- Two-client WebSocket test (`desktop/tests/backend-smoke/ws_two_clients.mjs`):
  both sessions subscribe to a file; HTTP save from session A delivers
  `:file-change` to session B (revn, session-id, changes, profile-id) and
  not back to A; save from B delivers to A.
- JVM oracle fixtures captured (`desktop/tests/fixtures/oracle/fixtures.json`,
  `capture_oracle.py`). Replay check `parity.py`: `get-profile`, `get-teams`,
  `create-team`, `create-project`, conflict errors, `create-comment-thread`,
  `get-comment-threads`, `get-unread-comment-threads`, `create-comment`,
  `get-profiles-for-file-comments`, `update-comment`, `update-comment-thread`
  and the token library after replayed token changes match the JVM shapes.
- **Real frontend in headless Chrome** (latest run): workspace opens a
  Rust-created file, draws a rectangle with the mouse, auto-saves via
  `update-file`, and the saved shape is a clean flat shape object (self-rect,
  points and transform stored as plain maps). Reloading shows both layers
  ("Rectangle", "Renamed"). Fixed: the frontend sends shapes as tagged maps
  (`{"~#shape": ...}`, `~#rect`, `~#point`, `~#matrix`), which the decoder
  now understands and `file_ops` stores untagged.
- Tauri binary built and launched with `PENPOT_DESKTOP_BACKEND=rust`: the
  "Penpot Desktop" window opens; clicking **Start Penpot** in the WebView
  starts the embedded backend on a random port (verified `/readyz` and
  `/js/config.js`) and the window navigates to the real dashboard
  (`http://127.0.0.1:<port>/#/dashboard/recent?...`, title "Projects").

Known differences / not done:
- File payload wire shape differs from the JVM: shapes are plain maps (no
  `~#shape` / `~#penpot/objects-map/v2` / `~#rect` / `~#point` / `~#matrix`
  tags) and `update-file` returns a vector with the new `revn` instead of
  `{revn, lagged:[...]}`. The real frontend accepted both earlier.
- `get-fonts` returns `[]`; the captured JVM build returns 404 (no fonts
  command there). Export and other secondary commands remain stubs.
- Phase 8 packaging: Rust backend is now the default; `tauri.conf.json`
  bundles only `resources/offline/frontend/**`. The legacy JVM/JRE/
  PostgreSQL/Redis/ImageMagick folders were removed from
  `src-tauri/resources/offline/`; the `PENPOT_DESKTOP_BACKEND=jvm` code path
  remains for development but needs those folders restored manually. Verified
  in the default mode: launcher hides PostgreSQL/Redis rows, **Start Penpot**
  starts the embedded backend and the window navigates to it. Not done: a
  release `tauri build` installer run and physically deleting the legacy
  resource folders from the repo.

## Review fixes (design review, 2026-12-17)

This revision answers the design review point by point. The review's main
message is adopted: the server plumbing is the easy part, and **file-format
compatibility is the project**. Every handler must match a captured JVM
response before it is trusted.

| Review point | Fix in this plan |
|---|---|
| `create-file`/`get-file` need the exact full file summary and `data` shape; a skeleton that "looks right" fails on first save/undo | §5.2 transcribes `make-file-data` / `make-empty-page` / `make-file-metadata` from the JAR sources and stores the results as fixtures. The Phase 4 gate is: the **real frontend** opens the file, edits it, saves it, and reloads it. Field list in §5.2.1. |
| `update-file` is a semantic engine, not CRUD; atomic apply + `revn` check; invariants | §5.3 keeps the per-op catalog and adds: reject-and-do-not-advance on any unknown op (never silently drop a change), `revn`/`vern` conflict rules with the exact error context, golden diff test per op group. |
| Transit is load-bearing, verbose form, and **error shape** matters; a blanket `{}` stub breaks callers | §3 makes the codec work on a typed `TransitValue` (keywords, UUIDs, instants, sets, array-maps do not collapse to strings). Error envelope is a first-class helper. §7 replaces the blanket stub with a **per-command return-type table** built from captured boot traffic, and the table is a hard requirement before any stub is added. |
| `/ws/notifications` has a typed message schema; wrong events are silently ignored | §7 implements the client message types (`open`, `close`, `subscribe-file`, `unsubscribe-file`, `subscribe-team`) and the server events (`presence`, `join-file`, `disconnect`, file-change). Each server frame is diffed against a captured JVM frame. |
| Media upload is more than store-bytes: fields and `data.media` entry matter | §6 extracts width/height/mtype/size with the `image` crate, generates thumbnails with it, writes the media object into the file's `data.media` map, and matches the captured response fields (including the storage id). |
| Auth bypass still needs `login-with-password` and a complete `get-profile` (`default-team-id`, `default-project-id`, `props` incl. `v2-info-shown`, release-notes-viewed) or the UI loops onboarding | §5.1.1 and §5.1.2 require both handlers, exact `props` set from fixture, session cookie round-trip, and a stale-token boot test. |
| Dynamic port + generated `config.js` is cleaner than injecting globals | §1 and §8: bind `127.0.0.1:0`, generate `/js/config.js` with the real port. No `window.__PENPOT_API_URL__` injection. (Today `CONFIG_JS` in `server.rs` is a constant; it becomes a per-boot value in Phase 8.) |
| SQLite WAL + one blob per file is the right MVP; skip `moka` | §1 and §4: `rusqlite` bundled, WAL, `DashMap` locks/presence, `tokio::sync::broadcast`. No `moka`. |
| Order of work: transit (tested on captured payloads) → boot → file skeleton the real frontend opens → `update-file` → media; test in the WebView, not curl | Phase 0 (oracle capture) feeds Phase 1 (transit). The rest follows the review order: §5.1 boot, §5.2 file skeleton, §5.3 `update-file`, §6 media. Every phase has a WebView check; curl/replay tests only guard shapes. |
| Budget it as a multi-week project; keep the JVM build as the reference oracle | Timeline stays at ~6–10 weeks part-time. The JVM build stays bundled behind `PENPOT_DESKTOP_BACKEND=jvm` until the Phase 5 gate passes, and JVM resources are removed one release later. |

## 0. Context and current state

Current build (working, verified end-to-end on 2026-12-17):

- Tauri v2 shell + bundled Temurin JRE 26 + patched `penpot.jar` (4 Windows
  patches) + PostgreSQL 17 + Redis 5.0.14.1 + ImageMagick + extracted
  frontend. Rust std-only HTTP server (`src/server.rs`) replaces nginx and
  proxies to the JVM backend on :6060. MSI is 427 MiB.
- Verified: cold start from MSI-extracted layout ~45 s to
  `GET :9001/readyz` 200; `prepare-register-profile` → `register-profile`
  (profile + default team/project created, `auth-token` cookie) →
  `get-profile` all 200 through the proxy; real Penpot login/register UI
  renders in the WebView.

> ⚠️ The MSI currently on disk (`bundle/msi/Penpot Desktop_2.18.7_*.msi`,
> 00:38) predates the `\\?\` verbatim-path fix. The final rebuild was
> interrupted. **Step 0 of this plan re-runs that build** so the oracle MSI
> matches the tested extract layout.

Goal of the Rust backend: single small binary, zero JVM/Postgres/Redis,
fast cold start (<2 s), MSI in the tens-of-MB range, same frontend bundle.

Non-goals (phase 1): multi-user accounts, sharing/invitations, comments,
webhooks, binfile import/export, plugins beyond `set-plugin-data` passthrough,
admin console, MCP. The JVM/Docker build remains the path for those.

## 1. Target architecture

```
Tauri app (single process, src-tauri/src/)
  launcher (existing src/index.html, simplified statuses)
  backend/                     <-- NEW Rust backend (axum)
    mod.rs        router, state, dynamic-port boot, config.js route
    transit.rs    Transit JSON-verbose codec <-> serde_json::Value
    store.rs      SQLite (rusqlite bundled, WAL) schema + migrations
    profile.rs    get-profile / login-with-password / update-profile(-props)
    teams.rs      get-teams/get-team/get-team-users/get-team-stats/get-team-recent-files
    projects.rs   get-projects/create-project/rename-project/delete-project/get-project-files
    files.rs      create-file/get-file/get-file-fragment/rename/delete/duplicate
    file_ops.rs   update-file change engine (the hard part, §5)
    media.rs      upload-file-media-object etc + /assets/by-id/{id} serving
    ws.rs         /ws/notifications (axum WebSocket + tokio broadcast)
    stubs.rs      per-command stub table for everything else (§7)
  server.rs       (existing) static frontend serving; proxy target becomes
                  the axum backend instead of :6060, then is absorbed into
                  axum/tower-http ServeDir in Phase 8
```

Key decisions (from the critique, adopted):

- **Bind `127.0.0.1:0`**, read `local_addr().port()`, generate `/js/config.js`
  dynamically with that port (`penpotPublicURI`). No fixed 9001, no injected
  globals into the prebuilt frontend bundle.
- **SQLite WAL**, `PRAGMA journal_mode=WAL; synchronous=NORMAL;`, one row per
  file with the whole scene as a JSON text blob (MVP). `rusqlite` + `bundled`
  (works with MSVC). No `sqlx` async needed.
- **No moka.** `DashMap` for per-file locks/presence, `tokio::sync::broadcast`
  per file-topic for websocket notifications. Fewer deps, fewer lifetimes.
- **Auth bypass, but real shapes**: auto-provision one local profile/team/
  project at first boot; still implement `login-with-password` (returns the
  local profile + session cookie) and a complete `get-profile` — the
  frontend boot calls them whenever a token exists.
- **Keep the JVM build as oracle**: every Rust handler is tested
  field-for-field against captured JVM responses before it is trusted (§2, §8).

## 2. Phase 0 — Oracle capture (do this first, ~2–3 days)

The JVM backend is the *only* trustworthy spec for response shapes.

1. Finish the JVM MSI rebuild (verbatim-path fix) and keep the prototype
   stack runnable: `native-prototype/run-prototype.ps1` (fix its pg_ctl pipe
   hang: redirect to log files, don't pipe) or the app itself.
   The oracle must stay runnable until the Phase 5 gate passes.
2. Add an opt-in **capture mode** to the existing proxy in `server.rs`
   (`PENPOT_CAPTURE_DIR` env): for every proxied request/response, append a
   JSONL record `{method, path, req_headers(redacted), req_body_text,
   status, resp_headers, resp_body_text}`. This turns the current nginx
   replacement into a recording oracle with zero frontend changes.
3. Capture scripted/manual scenarios against the real frontend in the
   WebView (each scenario = one fixture file):
   - boot: `get-profile` (no token / with token), `get-teams`, `get-projects`,
     `get-project`?, `get-project-files`
   - file lifecycle: `create-project`, `create-file`, `get-file`,
     `get-file-fragment`(if called), `rename-file`, `duplicate-file`, `delete-file`
   - editing session (the critical one): dispatch a sequence of real UI
     actions — add rect/ellipse/text, move/resize, edit fill, add page,
     delete object, undo, save — capturing every `update-file` request
     (changes batches) **and the subsequent `get-file` response** (ground
     truth for the resulting scene).
   - media: upload a PNG/JPG/SVG via UI (`upload-file-media-object` request
     incl. multipart field names, response media-object shape).
   - websocket: keep a session open during edits (second client or same),
     capture server→client frames (presence/join-file/update notifications).
   - secondary calls the dashboard/workspace makes on boot (libraries,
     comments, fonts, tokens, audit, feature flags…) — this produces the
     stub return-type table for §7 automatically.
4. Normalize fixtures: replace UUIDs/timestamps/tokens with placeholders,
   store under `desktop/tests/fixtures/oracle/<scenario>.jsonl`.
   Already-captured examples (from this session): register-profile and
   get-profile responses — commit those shapes into fixtures first.

**Gate:** fixtures cover every Phase-1 endpoint in §3–§7 with at least one
real request/response pair. No handler is written against guessed shapes.

Minimum fixture set (one JSONL file per scenario):

| Fixture | Content |
|---|---|
| `boot.jsonl` | every RPC the dashboard and workspace call on a cold start with a fresh profile, and with an existing auth token (`get-profile` in both cases, teams, projects, recent files, libraries, comments, fonts, feature flags, audit, telemetry) — this produces the §7 stub table |
| `auth.jsonl` | `register-profile`, `login-with-password`, `get-profile` (profile fields and full `props`) |
| `project-file.jsonl` | `create-project`, `create-file`, `get-file`, `get-file-fragment` (if called), `rename-file`, `duplicate-file`, `delete-file`, `get-project-files` |
| `edit-*.jsonl` | one per editing scenario: add rect/ellipse/text, move, resize, recolor, add page, delete object, undo, save. Each record is one `update-file` request plus the immediate `get-file` response (final scene ground truth) |
| `media.jsonl` | PNG, JPG and SVG upload requests (multipart field names) and media-object responses |
| `ws.jsonl` | client frames and server frames during the edit scenarios (presence, join-file, disconnect, file-change) |

## 3. Phase 1 — Transit codec (`backend/transit.rs`, ~2–4 days)

Penpot uses Transit **JSON-verbose** (`t/encode-str body {:type :json-verbose}`
in `app/http.clj`). Observed wire forms:

- Request (frontend → us): `{"~:fullname":"…","~:email":"…"}` — verbose
  object with `~:`-prefixed keys. (Must *also* accept array-map form
  `["^ ", "~:fullname", "…", …]`.)
- Response (us → frontend): array form
  `["^ ","~:token","…","~:id","~ud1666d34-…","~:created-at","~m1797…", …]`
  with nested maps as nested `["^ ", …]`, sets as `["~#set", […]]`.
- Errors: `{"~:type":"~:validation","~:code":"~:weak-password","~:hint":"…","~:details":[…]}`
  (both object and array forms seen on the wire; frontend handles either).

Codec requirements:

- Decode: verbose objects, `["^ ", k, v, …]` array-maps, `["~#set", […]]`,
  `~u<uuid>`, `~m<epoch-ms>`, `~:keyword`, `~s` strings, tagged values
  (`~#tag`, timestamps in other forms if fixtures show them).
- Encode: emit the array form exactly like the JVM backend (maps →
  `["^ ", …]`), keywords as `"~:name"`, UUIDs as `"~u…"`, instants as
  `"~m<ms>"`, sets as `["~#set",[…]]`. Internally convert to a typed
  `TransitValue` enum, *not* bare `serde_json::Value`, so keywords/UUIDs/
  instants don't collapse into strings.
- Content negotiation: `application/transit+json` and `application/json`
  both accepted (per prompt spec); response mirrors request type, defaulting
  to transit-verbose. Plain-JSON mode: keys without `~/` prefixes, UUIDs as
  plain strings (verify against fixtures if the frontend ever uses it).
- Error envelope helper: `error_response(type, code, hint, details)` matching
  the JVM shapes (validation, authentication, revn-conflict, vern-conflict…).
- Unit tests: round-trip every captured fixture payload; the register/
  get-profile pair from §2 is the first test vector.

## 4. Phase 2 — Storage (`backend/store.rs`, ~2 days)

SQLite file `penpot.db` in `app_data_dir()`, `user_version` migrations:

- `meta(key, value)` — schema version, local profile/team/project ids, secret.
- `profiles(id, email, fullname, password_hash_or_null, props_json, is_active, created_at, modified_at)`
  — exactly one row (the auto-provisioned local user). `login-with-password`
  accepts the local password (set at provisioning / first register call) or,
  in bypass mode, any password while `local_mode` is on — decide by fixture:
  frontend boot with a stale token must not hard-fail.
- `teams(id, name, created_at, modified_at)`,
  `team_profiles(team_id, profile_id, is_owner, is_admin)` (1 row),
- `projects(id, team_id, name, created_at, modified_at, deleted_at)`.
- `files(id, project_id, team_id, name, revn, vern, version, features_json,
  data_json, created_at, modified_at, deleted_at)` — `data_json` is the
  transit-verbose encoding of the full file-data map (§5). One blob per file.
- `file_changes(id, file_id, revn, session_id, changes_json, created_at)` —
  append-only history; enables `get-file-fragment` and future undo/history.
- `media(id, file_id, name, mtype, width, height, size, storage_path, created_at)`.
- Assets on disk: `assets/<id>` (original bytes), thumbnails `assets/thumb-<id>-<w>x<h>`.

All multi-statement operations run in a SQLite transaction; `update-file`
additionally takes a per-file `DashMap` lock (mirrors the JVM `xact-lock!`).

## 5. Phases 3–5 — Boot, teams/projects, then the file engine

Work order from the review: Phase 1 codec first, verified on captured
payloads; then Phase 3 boot (profile, teams, projects); then Phase 4 file
skeleton opened in the real frontend; then Phase 5 `update-file`; then Phase 6
media.

### 5.1 Profile/team/project handlers (Phase 3, ~2–3 days)

Implement against fixtures, in this order (each verified by replaying the
fixture request and diffing the response modulo ids/timestamps):

1. `login-with-password` → local profile + `auth-token` cookie (opaque token
   stored server-side in `meta`/in-memory; token content is not validated
   by the frontend, only round-tripped).
2. `get-profile` — must include: `id, email, fullname, is-active,
   default-team-id, default-project-id, created-at, modified-at, lang,
   props{…}` where `props` includes ozone/app keys the frontend probes:
   `v2-info-shown:true`, `release-notes-viewed:"2.18"`, `onboarding-viewed`,
   `nudge{big:10,small:1}`, `viewed-tutorial?:false`, `viewed-walkthrough?:false`
   (exact set from the captured real response — missing keys cause
   onboarding loops, which is a *silent* failure mode).
3. `update-profile`, `update-profile-props` (merge into `props_json`).
4. `get-teams` (list with the single team; include is_owner/is_admin/role
   fields per fixture), `get-team`, `get-team-users` (self only),
   `get-team-stats` (zero counts or real counts from tables),
   `get-team-recent-files` (files of the default project, newest first).
5. `get-projects`, `create-project`, `rename-project`, `delete-project`
   (soft-delete via `deleted_at`), `get-project-files` (file summaries —
   shape from fixture: id/name/team/project/thumbnail fields…).

### 5.2 File skeleton (Phase 4, ~3–5 days) — must open in the real frontend

From `app/common/types/file.cljc` (JAR sources, use as spec):

- `schema:data` = `{pages: [page-uuid…], pages-index: {uuid → page},
  options?: {components-v2?: bool, base-font-size?: string},
  colors?: map, components?: map, typographies?: map, plugin-data?: map,
  tokens-source?, tokens-lib?, tokens-status?}`
- `make-file-data` (same file): empty data + one page from
  `ctp/make-empty-page {:id page-id :name "Page 1"}` +
  `options.components-v2 = true`.
- `schema:page` / `make-empty-page` (`app/common/types/page.cljc`):
  page = `{id, name, index?, objects: {root-id → root-frame}, …}` where the
  root frame is the shape at `00000000-0000-0000-0000-000000000000`
  named "Root Frame" (transcribe its exact fields from `make-empty-page`,
  lines ~85–100, into the fixture).
- `schema:file` (metadata returned by create/get): `{id, name, revn, vern?,
  created-at, modified-at, deleted-at?, project-id, team-id, is-shared?,
  has-media-trimmed?, data?, version, features, metadata?, migrations?}`.
  `version` = file-format version (capture the real value from the
  `create-file` fixture; `app/common/files/defaults.clj` says the legacy
  constant is 67, but new files use migration tracking — copy the fixture).

#### 5.2.1 Shape lock sheet

No handler merges until these keys exist in the fixture and in the Rust
response. Names are taken from `types/file.cljc`, `types/page.cljc` and the
captured oracle responses.

- **File data (`get-file` `data`)**: `pages` (vector of page ids, first page at
  index 0), `pages-index` (page id → page), `options` (`components-v2: true`),
  `colors`, `components`, `typographies`, `media`, `plugin-data` (maps, even
  when empty), `features`, `revn`. Exact presence/absence of each key comes
  from the fixture, not from this list.
- **Page**: `id`, `name`, `objects` (keyed by UUID string), `options`,
  `flows`, `guides`. `objects` must contain the root frame at
  `00000000-0000-0000-0000-000000000000` with the exact fields from
  `ctp/make-empty-page`.
- **`create-file` response**: the full file summary (metadata + counts the
  dashboard reads). Not a short `{id, name}`.
- **`get-file` response**: file summary + `data` + permission/derived fields
  the workspace reads; capture the exact set.
- **`get-profile`**: `id`, `email`, `fullname`, `is-active`,
  `default-team-id`, `default-project-id`, `created-at`, `modified-at`,
  `lang`, `props` (incl. `v2-info-shown`, `release-notes-viewed`,
  onboarding/nudge keys) — copy the full `props` map from `auth.jsonl`.
- **Errors**: `{type, code, hint, details}` in transit with keyword values
  (`:validation`, `:revn-conflict`, `:vern-conflict`, `:weak-password`,
  `:exporter-unavailable`). `revn`/`vern` conflicts include
  `details.context = {incoming-revn, stored-revn}`.
- `features`: capture the real default set from `create-file`; store and
  echo it. The frontend sends its feature set in `update-file`; the JVM
  validates compatibility (`check-client-features!`). MVP: accept any
  subset, ignore mismatches, persist the union (log a warning).
- `create-file` response is the *full file summary* the dashboard consumes
  (capture it). `get-file` returns metadata + `data` + derived fields
  (permissions flags the frontend reads: capture exactly).
  `get-file-fragment`: return the full `data` in the fragment shape the
  fixture shows (single-page files don't fragment; still implement the
  route so large-file code paths don't error).

**Gate:** a file created by the Rust backend opens in the real workspace,
shows the empty Page 1 with root frame, and survives reload — tested in
the WebView, not curl.

### 5.3 `update-file` engine (Phase 5, ~1–3 weeks — the hard part)

Request (`app/rpc/commands/files_update.clj:59`):
`{id, session-id, revn, vern, features?, changes? | changes-with-metadata?,
skip-validate?}` where each change is `cpc/schema:change`
(`app/common/files/changes.cljc:176`). Result:
`[{changes, file-id, id, revn, session-id}]` (vector of one map).

Semantics to replicate (verified in source):
- `vern` mismatch → `{:type :validation :code :vern-conflict}` with
  `{:context {:incoming-revn, :stored-revn}}`.
- incoming `revn` > stored `revn` → `:revn-conflict` (same context shape).
  Incoming `revn` ≤ stored is accepted (changes are rebased onto current
  data — there is a single local user, so divergence is only our own tabs).
- Apply all changes atomically (SQLite transaction + per-file lock),
  increment `revn` by 1 per accepted `update-file` (confirm the increment
  rule against the oracle fixture), persist, append to `file_changes`,
  broadcast a websocket notification (§6), return the stored change batch.

Change-type catalog (`process-change` methods in `changes.cljc`) — implement
in this order, grouped by risk:

| Group | ops | Notes |
|---|---|---|
| Core objects | `add-obj`, `mod-obj`, `del-obj`, `reg-objects`, `mov-objects`, `reorder-children`, `fix-obj` | `mod-obj` applies `operations`: `:set` (attr=value), `:assign` (attr+=value merge), `:set-touched`, `:set-remote-synced`, `:default` (changes.cljc:1079–1130). `mov-objects` must maintain parent `shapes` ordering + `index` on both old/new parents (735+). `del-obj` cascades to descendants and cleans references (666+). Invariants are validated by the *frontend* on load — wrong parent/index = silent file corruption. |
| Pages | `add-page`, `mod-page`, `del-page`, `mov-page` | keep `pages` vector and `pages-index` in sync; at least one page always. |
| Library | `add-color/mod-color/del-color`, `add-media/mod-media/del-media`, `add-component/mod-component/del-component/restore-component/purge-component`, `add-typography/mod-typography/del-typography` | straightforward map inserts/deletes in `data.colors/components/typographies/media`; `reg-objects` (684+) re-syncs component instances after library changes — Phase 5 stretch, initially no-op + log. |
| Tokens | `set-tokens-lib`, `set-token`, `set-token-set`, `set-token-theme`, `set-active-token-themes`, `rename-token-set-group`, `move-token-set`, `move-token-set-group`, `set-base-font-size` | operate on `data.tokens-lib`; implement as faithful map mutations from the `changes.cljc` bodies. |
| Misc | `set-guide`, `set-flow`, `set-default-grid`, `set-plugin-data`, `set-comment-thread-position` | page-level `options`/guides/flows maps. |

Validation strategy: replicate the JVM's *postconditions* where cheap
(page has root frame, shapes reference existing parents), but skip full
schema validation in MVP (`skip-validate` semantics) and rely on the
golden tests below. Any op we don't implement must be logged loudly and
return a validation error rather than silently dropping the change —
a dropped change the frontend thinks succeeded = lost work.

Atomicity rule: apply the whole change batch to a working copy (or inside
the SQLite transaction with a savepoint). If any op fails or is unknown,
roll back everything, do not increment `revn`, and return the error. The
frontend retries or reports; it never sees a partial save.

**Golden acceptance test (the centerpiece of Phase 5):** for each captured
editing scenario, (1) create the file via Rust `create-file`, (2) replay
the captured `update-file` request batches verbatim, (3) call Rust
`get-file`, (4) canonicalize (sort map keys, normalize ids/timestamps)
and diff `data` against the oracle's final `get-file` `data`. Bit-for-bit
semantic equality on: add/move/resize/recolor shapes, page add/delete,
component instance sync cases if captured.

## 6. Phase 6 — Media & fonts (~3–5 days)

- `upload-file-media-object` (multipart): fields per fixture (file upload +
  metadata). Store bytes in `assets/<uuid>`, decode with the `image` crate
  for width/height/format/mtype/size; insert `media` row; ALSO insert the
  entry into the file's `data.media` map (the frontend reads media objects
  from file data, not from a separate endpoint). Return the media-object
  shape from the fixture (`id, name, width, height, mtype, size, …`).
  Generate thumbnails with the `image` crate (resize) instead of
  ImageMagick; store `assets/thumb-<id>` and serve at the fixture's URL.
- `create-file-media-object-from-url`: MVP — fetch URL (reqwest) → same
  pipeline; offline it will error like the oracle would without network.
- `clone-file-media-object`: copy row + bytes.
- Serving: `/assets/by-id/{id}` and `/assets/{id}` (match fixture paths),
  range requests via tower-http if the frontend asks.
- `get-font-variants`: return the fixture's empty-list shape (verify the
  text tool tolerates it in the WebView). `upload-font-variant`: validation
  error stub (fonts are out of scope; log).

## 7. Phase 7 — WebSockets & stubs (~3–5 days)

Websocket protocol (`app/http/websocket.clj`, verified): client sends
transit messages `{:type :open | :close | :subscribe-file | :unsubscribe-file | :subscribe-team, …}`;
server forwards bus messages: presence (`{:type :presence, …}`),
`:join-file`, `:disconnect`, and file-change notifications published by
`update-file`. Implement: per-connection subscriptions (file-ids, team-id),
`broadcast` channels keyed by file id; on accepted `update-file`, publish
the notification shape captured in Phase 0 §3 (exact transit map fields —
the workspace silently ignores malformed events, so fixture-diff the
frames). Ping/pong handled by axum's WebSocket upgrade.

Stub table (`stubs.rs`): build from (a) the captured boot traffic and
(b) grep of `sv/defmethod` names in the JAR + RPC names in the frontend
bundle. Each stub returns the **captured empty shape for that specific
command** — list (`[]`/`["^ "…]`), map, set (`["~#set",[]]`), or `nil` —
never a blanket `{}`. The table is a data file (`stubs.json`: command →
return type + sample captured response) and is checked in before any
fallback handler is enabled. A command absent from the table logs at warn
level and returns `nil` with an `unknown-command` error envelope only if the
capture shows an error shape; otherwise it returns the table default. The
boot and workspace flows must produce zero unknown-command hits in the
WebView check. Known categories: comments (`get-unread-comment-threads`
→ `[]`/set per fixture), libraries (`get-file-libraries` → map),
audit (`push-audit-events` → nil/ack), telemetry, webhooks, OIDC/LDAP
(`login-with-*` → validation error, never reached in local mode),
`get-fonts`/`get-font-variants`, export (`export-file…` → validation error
`exporter-unavailable`; a minimal SVG+PNG exporter via WebView rendering is
planned but not implemented).
Every stub hit is logged with the command name (dev visibility) and counted.

## 8. Phase 8 — Integration into Tauri & packaging (~2–3 days)

1. Boot in `.setup()`: open SQLite, auto-provision local profile/team/
   project, bind `127.0.0.1:0`, spawn axum on a tokio runtime, store the
   base URL in state. (`PENPOT_DESKTOP_AUTOSTART` keeps working;
   `PENPOT_DESKTOP_BACKEND=jvm|rust` selects implementation during dev —
   default `rust` once Phase 5 gate passes, JVM resources then removed
   from the bundle.)
2. Frontend serving: keep `server.rs` for static files during development
   (it already generates `/js/config.js` — parameterize the port), then
   fold static serving into axum (`tower-http::ServeDir` + SPA fallback +
   `/js/config.js` route) and delete the separate listener. One listener,
   one origin (CSP `connect-src 'self'` then covers API + ws).
3. Launcher UI: status rows become components/PostgreSQL/Redis/backend →
   single "Embedded backend" row (port + db path + log tail from
   `tracing` file appender). Start/Stop semantics: Stop shuts the axum
   server down cleanly (graceful shutdown) — no child processes to kill.
4. Bundle: drop `jre/`, `postgres/`, `redis/`, `imagemagick/`, `backend/`
   from `resources/offline/` (keep `frontend/`). Expected MSI: ~15–40 MiB.
   Re-run the extract-and-cold-start verification used for the JVM build.
5. Keep the JVM resources behind the `jvm` feature/flag for one release
   cycle as the rollback path; document removal criteria.

## Testing strategy (applies to every phase)

- **Codec tests** (`cargo test`): round-trips for every fixture payload.
- **Contract replay tests**: HTTP-level tests (axum `oneshot` or real
  localhost) replaying Phase-0 fixtures against Rust handlers; canonical
  JSON diff ignoring generated ids/timestamps (map them through a
  substitution table captured per-scenario).
- **Golden update-file tests** (§5.3): captured change batches → final
  `data` equality. This is the release gate for Phase 5.
- **WebView E2E checklist** (manual, ~15 min): cold start → dashboard →
  create project/file → open workspace → add shapes/text/image → save →
  reload file (persistence) → undo → second window live-update via ws →
  restart app → data survived. Curl cannot catch shape mismatches; this can.
- **Scale smoke**: 1,000-shape file opened/edited (update-file latency,
  `get-file` payload size; introduce `get-file-fragment` pagination only
  if the frontend actually requests it at this size).

## Risks & mitigations

| Risk | Mitigation |
|---|---|
| Frontend silently resets/empties files on shape mismatch | Golden tests + WebView gate per phase; never ship a handler without a fixture |
| `update-file` op semantics subtly wrong (parent/index invariants) | Transcribe from `changes.cljc` `process-change` bodies; golden diffs per op group |
| `reg-objects`/component sync complexity explodes scope | Defer: no-op + loud log; components editing is a Phase-9 stretch goal |
| Feature-set negotiation (`update-file.features`) rejects files | Accept-all in MVP, persist client's set; revisit only if frontend misbehaves |
| `get-file` payload grows unbounded (single blob) | `file_changes` history exists; `get-file-fragment` route ready; revisit at scale-smoke |
| Token/session edge cases on frontend boot | Replicate `login-with-password` + cookie exactly from fixture; test stale-token boot |
| Scope creep into comments/sharing/export | Hard non-goals (§0); stubs return validation errors, JVM build remains available |

## Timeline (single developer, order-of-magnitude)

| Phase | Estimate |
|---|---|
| 0 Oracle capture | 2–3 days |
| 1 Transit codec | 2–4 days |
| 2 SQLite store | 2 days |
| 3 Boot/team/project handlers | 2–3 days |
| 4 File skeleton in real frontend | 3–5 days |
| 5 `update-file` engine (core ops → full catalog) | 1–3 weeks |
| 6 Media/fonts | 3–5 days |
| 7 WebSocket + stubs | 3–5 days |
| 8 Tauri integration & packaging | 2–3 days |
| Hardening (contract suite green, E2E, scale smoke) | ~1 week |
| **Total** | **~6–10 weeks part-time** |

## Immediate next steps (in order)

1. **Finish the JVM reference build**: re-run `cd desktop && npm run build`
   (the in-flight rebuild was interrupted; on-disk 2.18.7 MSI still contains
   the pre-fix exe with the `\\?\` path bug). Re-verify by extract →
   cold-start (~45 s) → API register test, as done before. This build is the
   oracle for everything below; keep `native-prototype/run-prototype.ps1`
   working too.
2. **Oracle capture (Phase 0)**: add `PENPOT_CAPTURE_DIR` capture mode to
   `server.rs` proxy, run the scenarios in the §2 fixture table through the
   real frontend, normalize ids/timestamps, commit `desktop/tests/fixtures/oracle/`.
   Extract the `stubs.json` table from `boot.jsonl` at the same time.
3. **Codec first (Phase 1)**: scaffold `src-tauri/src/backend/` behind
   `PENPOT_DESKTOP_BACKEND=rust` (default `jvm`). Write `transit.rs` on a
   typed `TransitValue`, with round-trip tests on the captured payloads and
   the error-envelope helper. No other handler is written before these tests
   pass.
4. **Boot (Phase 3)**: SQLite store + schema, auto-provision the local
   profile/team/project, `login-with-password`, complete `get-profile`,
   teams/projects handlers — replayed against `auth.jsonl`, `boot.jsonl`.
   WebView check: dashboard loads, no onboarding loop, survives stale token.
5. **File skeleton (Phase 4)**: `create-file`/`get-file`/`get-file-fragment`
   with the §5.2.1 shape lock sheet. WebView gate: create → open workspace →
   reload; file must not reset or empty.
6. **`update-file` engine (Phase 5)**: core object ops first (`add-obj`,
   `mod-obj`, `del-obj`, `mov-objects`, `reorder-children`), then pages, then
   library/tokens/misc. Golden tests from `edit-*.jsonl` must pass before
   the flag default flips to `rust`.
7. **Media (Phase 6)**, then **WebSocket + stubs (Phase 7)**, then **Tauri
   integration + packaging (Phase 8)** with the WebView E2E checklist.
8. Do not delete JVM resources until the golden `update-file` tests, the
   WebView E2E checklist and the scale smoke test pass on the Rust backend;
   remove them one release after the flag flips.
