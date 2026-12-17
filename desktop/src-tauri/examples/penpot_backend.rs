//! Run the embedded Penpot backend standalone (no Tauri window).
//!
//! Usage: cargo run --example penpot_backend -- <frontend_dir> <data_dir>
//! Env overrides: PENPOT_FRONTEND_DIR, PENPOT_DB_PATH, PENPOT_ASSETS_DIR.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let frontend = std::env::var("PENPOT_FRONTEND_DIR")
        .ok()
        .or_else(|| args.get(1).cloned())
        .unwrap_or_else(|| "resources/offline/frontend".into());
    let db_path = std::env::var("PENPOT_DB_PATH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            let data = args.get(2).cloned().unwrap_or_else(|| ".penpot-dev".into());
            std::path::PathBuf::from(data).join("penpot.db")
        });
    let assets_dir = std::env::var("PENPOT_ASSETS_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            let data = args.get(2).cloned().unwrap_or_else(|| ".penpot-dev".into());
            std::path::PathBuf::from(data).join("assets")
        });
    if let Some(parent) = db_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::create_dir_all(&assets_dir);
    let handle = penpot_desktop_lib::backend::start(
        std::path::PathBuf::from(frontend),
        db_path.clone(),
        assets_dir.clone(),
    )
    .expect("start embedded backend");
    println!("LISTENING {}", handle.public_uri);
    use std::io::Write;
    let _ = std::io::stdout().flush();
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}
