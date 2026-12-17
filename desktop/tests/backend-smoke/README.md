# Embedded Rust backend smoke tests

Manual tests for the Rust backend (not run by `cargo test`).

1. Build and start the standalone server:

   ```
   cd desktop/src-tauri
   cargo build --example penpot_backend
   ./target/debug/examples/penpot_backend.exe resources/offline/frontend /tmp/penpot-smoke > /tmp/penpot-smoke.log 2>&1
   ```

   It prints `LISTENING http://127.0.0.1:<port>`.

2. HTTP smoke (profile, teams, projects, files, `update-file` + conflicts,
   URL media import, comments, token changes, stubs, static files):

   ```
   python ../tests/backend-smoke/smoke.py <port>
   ```

   Two-client WebSocket live update check (Node 22+):

   ```
   node ../tests/backend-smoke/ws_two_clients.mjs <port>
   ```

   JVM oracle parity replay (needs a fresh data directory):

   ```
   cd ../fixtures/oracle && python parity.py <port>
   ```

3. Real frontend check in headless Chrome. Open the dashboard at
   `http://127.0.0.1:<port>/`, create a file (or reuse one from the smoke
   run, see the `files` table in `<data_dir>/penpot.db`), then drive the
   workspace:

   ```
   node ../tests/backend-smoke/cdp_edit.mjs \
     "http://127.0.0.1:<port>/#/workspace/<project-id>/<file-id>" \
     "/c/Program Files/Google/Chrome/Application/chrome.exe"
   ```

   It draws a rectangle with the mouse and waits for auto-save. Check that
   `revn` in the DB increased and the layer list shows the new shape on
   reload.
