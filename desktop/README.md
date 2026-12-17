# Penpot Desktop (Tauri v2) — fully offline, no Docker

A native desktop build of Penpot 2.18.7 that runs **entirely on the PC**:
no Docker, no WSL, no server, no internet needed after install.

## How it works

By default the app runs an **embedded Rust backend** inside the Tauri process:

- `src-tauri/src/backend/` — axum HTTP server: static frontend, generated
  `/js/config.js`, Transit RPC (`/api/main/methods/*`), media assets
  (`/assets/*`) and `/ws/notifications` WebSockets.
- SQLite storage (`<data_dir>/penpot.db`, WAL mode) and media files under
  `<data_dir>/assets/`. No PostgreSQL, Redis or Java are needed or bundled.
- Real-time updates use an in-process broadcast channel instead of Redis.
- The frontend is the static Penpot web app in `src-tauri/resources/offline/frontend/`
  and is bundled as the only Tauri resource (`bundle.resources` in
  `tauri.conf.json`).

At launch, the Rust side (`src-tauri/src/lib.rs`) shows the launcher
(`src/index.html`). Press **Start Penpot** (or set `PENPOT_DESKTOP_AUTOSTART=1`)
to start the embedded backend on a free local port; the window then loads the
Penpot frontend from that port.

All state lives in `%APPDATA%\app.penpot.desktop\` (`penpot.db`, `assets/`,
`logs/`). Uninstalling the MSI does not delete that data folder.

### Legacy JVM backend (development only)

The JVM/PostgreSQL/Redis/ImageMagick stack is no longer bundled. The code path
still exists behind `PENPOT_DESKTOP_BACKEND=jvm`, but it needs the legacy
folders under `src-tauri/resources/offline/` (backend/, jre/, postgres/,
redis/, imagemagick/), which are not shipped. This mode is for development and
oracle comparison only.

## Hosted web deploy (Vercel + Render + Backblaze)

The same Rust backend can run as a hosted service instead of inside Tauri:

- Frontend: deploy `desktop/src-tauri/resources/offline/frontend` to Vercel.
  Set `PENPOT_BACKEND_URL` to the backend URL; `vercel.json` rewrites
  `/js/config.js` to `/api/config`.
- Backend: build with `desktop/Dockerfile` and deploy to Render (see
  `render.yaml`). Set `PENPOT_PUBLIC_URI`, `PENPOT_CORS_ORIGINS` and the
  Backblaze S3 env vars. A persistent disk keeps `penpot.db`.
- Media assets: when `S3_BUCKET` + credentials are set, uploads go to
  Backblaze B2 (S3-compatible) and are cached locally for serving.
- Keep-alive: `render.yaml` includes a cron job that pings `/readyz`.

## Limitations of this build

- **Exporter not bundled**. `/api/export` and the `export-file`/`export-files`
  RPCs return an `exporter-unavailable` error. A minimal SVG+PNG exporter
  that renders through the WebView (using the frontend's `render.html` /
  `rasterizer.html` pages) is planned; it is not implemented yet.
- Admin console and MCP services are not included.
- External integrations that need internet (Google Fonts proxy, GitHub
  template files) are disabled offline by flags.
- `get-fonts` returns an empty list; the reference JVM build has no fonts
  command either.

## Prerequisites

- WebView2 runtime (preinstalled on Windows 11; the Tauri bundle can also
  fetch it).
- Nothing else. No Docker, Java, Node or PostgreSQL installations required.

## Develop / build

```powershell
cd desktop
npm install
npm run dev     # tauri dev (launcher; autostart with PENPOT_DESKTOP_AUTOSTART=1)
npm run build   # tauri build -> src-tauri/target/release/bundle/{msi,nsis}/
```

## Tests

The backend tests live in `desktop/tests/` and are not run by `cargo test`:

- `cargo test --lib backend` — unit tests (Transit codec, file changes, tokens,
  components, media).
- `tests/backend-smoke/` — HTTP smoke test, two-client WebSocket test, and a
  headless Chrome workspace edit check (see its README).
- `tests/fixtures/oracle/` — captured JVM oracle responses (`fixtures.json`)
  and `parity.py` to replay them against the Rust backend.

## Layout

```
desktop/
  package.json            @tauri-apps/cli ^2, @tauri-apps/api ^2
  src/index.html          launcher/status page (no build step)
  src-tauri/
    Cargo.toml            tauri 2, serde, axum, rusqlite, reqwest
    tauri.conf.json       bundle targets msi+nsis, resources = offline/frontend/**
    capabilities/default.json
    resources/offline/    frontend/ (bundled; the only resource in the installer)
    src/lib.rs            Tauri commands + embedded backend start/stop
    src/backend/          embedded Rust backend (rpc, store, file_ops, tokens, ws, ...)
    src/server.rs         legacy JVM-mode static server + reverse proxy
    icons/
  tests/                  backend smoke / WebSocket / Chrome / oracle parity tests
../docker-compose.yaml    original upstream compose file (Docker deployment)
```
