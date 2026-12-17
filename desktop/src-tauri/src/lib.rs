//! Penpot Desktop — fully offline build.
//!
//! Bundled as Tauri resources (see resources/offline/):
//!   backend/penpot.jar   Penpot backend (patched for Windows, see README)
//!   jre/                 Temurin JRE 26 (Windows x64)
//!   postgres/            PostgreSQL 17 binaries (Windows x64)
//!   redis/               Redis 5.0.14.1 (Windows x64, tporadowski build)
//!   imagemagick/         ImageMagick (Windows x64) — backend shells out to `magick`
//!   frontend/            Penpot static frontend (extracted from penpotapp/frontend image)
//!
//! On start this spawns PostgreSQL, Redis and the JVM backend locally and
//! serves the frontend on http://localhost:9001 (src/server.rs replaces nginx).
//! All state lives under the Tauri app-data directory. No Docker involved.

pub mod backend;
mod server;

use serde::Serialize;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager, RunEvent};

pub const PENPOT_URL: &str = "http://localhost:9001";
const PG_PORT: u16 = 54329;
const REDIS_PORT: u16 = 56379;
const BACKEND_PORT: u16 = server::BACKEND_PORT;

static CHILDREN: Mutex<Vec<Child>> = Mutex::new(Vec::new());
static SERVER_SHUTDOWN: AtomicBool = AtomicBool::new(false);
static SERVER_RUNNING: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_ARC: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
static RUST_BACKEND: Mutex<Option<backend::BackendHandle>> = Mutex::new(None);

#[derive(Serialize, Clone, Debug)]
pub struct Status {
    pub url: String,
    pub components_present: bool,
    pub component_detail: String,
    pub postgres_up: bool,
    pub redis_up: bool,
    pub backend_up: bool,
    pub frontend_up: bool,
    pub rust_backend: bool,
    pub hint: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct CmdResult {
    pub success: bool,
    pub message: String,
}

pub struct Paths {
    pub offline_root: PathBuf,
    pub data_dir: PathBuf,
}

impl Paths {
    pub fn backend_dir(&self) -> PathBuf {
        self.offline_root.join("backend")
    }
    pub fn jar(&self) -> PathBuf {
        self.backend_dir().join("penpot.jar")
    }
    pub fn java(&self) -> PathBuf {
        self.offline_root.join("jre").join("bin").join("java.exe")
    }
    pub fn pg_bin(&self) -> PathBuf {
        self.offline_root.join("postgres").join("bin")
    }
    pub fn redis_exe(&self) -> PathBuf {
        self.offline_root.join("redis").join("redis-server.exe")
    }
    pub fn magick_dir(&self) -> PathBuf {
        self.offline_root.join("imagemagick")
    }
    pub fn frontend_root(&self) -> PathBuf {
        self.offline_root.join("frontend")
    }
    pub fn pgdata(&self) -> PathBuf {
        self.data_dir.join("pgdata")
    }
    pub fn work_dir(&self) -> PathBuf {
        self.data_dir.join("backend-work")
    }
    pub fn assets_dir(&self) -> PathBuf {
        self.work_dir().join("assets")
    }
    pub fn redis_dir(&self) -> PathBuf {
        self.data_dir.join("redis")
    }
    pub fn tmp_dir(&self) -> PathBuf {
        self.data_dir.join("tmp")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }
    pub fn secret_file(&self) -> PathBuf {
        self.data_dir.join("secret.txt")
    }
}

/// Tauri/Rust often return Windows verbatim paths (`\\?\C:\...`).
/// Native tools we spawn (initdb/pg_ctl/java) cannot resolve sibling
/// executables from verbatim paths, so strip the prefix everywhere.
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{}", rest))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p
    }
}

fn find_offline_root(app: &AppHandle) -> PathBuf {
    if let Ok(v) = std::env::var("PENPOT_OFFLINE_DIR") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(res) = app.path().resource_dir() {
        candidates.push(res.join("offline"));
        candidates.push(res.join("resources").join("offline"));
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        while let Some(d) = dir {
            candidates.push(d.join("resources").join("offline"));
            candidates.push(d.join("src-tauri").join("resources").join("offline"));
            candidates.push(d.join("offline"));
            dir = d.parent().map(|p| p.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let mut dir: Option<PathBuf> = Some(cwd);
        while let Some(d) = dir {
            candidates.push(
                d.join("src-tauri")
                    .join("resources")
                    .join("offline"),
            );
            candidates.push(d.join("resources").join("offline"));
            dir = d.parent().map(|p| p.to_path_buf());
        }
    }
    for c in &candidates {
        if c.join("frontend").join("index.html").exists()
            || c.join("backend").join("penpot.jar").exists()
        {
            return strip_verbatim(c.clone());
        }
    }
    candidates
        .into_iter()
        .next()
        .map(strip_verbatim)
        .unwrap_or_else(|| PathBuf::from("offline"))
}

fn paths(app: &AppHandle) -> Paths {
    let data_dir = strip_verbatim(
        app.path()
            .app_data_dir()
            .unwrap_or_else(|_| PathBuf::from(".penpot-desktop-data")),
    );
    Paths {
        offline_root: find_offline_root(app),
        data_dir,
    }
}

fn hide_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

fn tcp_open(port: u16) -> bool {
    TcpStream::connect_timeout(
        &format!("127.0.0.1:{}", port).parse().unwrap(),
        Duration::from_millis(400),
    )
    .is_ok()
}

fn http_ok(port: u16, path: &str) -> bool {
    let mut stream = match TcpStream::connect_timeout(
        &format!("127.0.0.1:{}", port).parse().unwrap(),
        Duration::from_millis(500),
    ) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    if stream
        .write_all(
            format!(
                "GET {} HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n",
                path
            )
            .as_bytes(),
        )
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 64];
    match stream.read(&mut buf) {
        Ok(n) if n > 0 => {
            let s = String::from_utf8_lossy(&buf[..n]);
            s.contains(" 200") || s.contains(" 101")
        }
        _ => false,
    }
}

fn backend_ready() -> bool {
    http_ok(BACKEND_PORT, "/readyz")
}

fn frontend_ready() -> bool {
    http_ok(server::FRONTEND_PORT, "/")
}

/// The embedded Rust backend is the default. Set
/// `PENPOT_DESKTOP_BACKEND=jvm` to use the legacy bundled
/// JVM/PostgreSQL/Redis stack instead (development fallback).
fn rust_backend_mode() -> bool {
    !std::env::var("PENPOT_DESKTOP_BACKEND")
        .map(|v| {
            matches!(
                v.to_ascii_lowercase().as_str(),
                "jvm" | "java" | "legacy"
            )
        })
        .unwrap_or(false)
}

fn rust_backend_status() -> Option<(u16, String)> {
    let guard = RUST_BACKEND.lock().ok()?;
    guard.as_ref().map(|h| (h.port, h.public_uri.clone()))
}

fn rust_backend_ready() -> bool {
    match rust_backend_status() {
        Some((port, _)) => http_ok(port, "/readyz"),
        None => false,
    }
}

fn components_check(p: &Paths) -> (bool, String) {
    let mut items: Vec<(&str, PathBuf)> = Vec::new();
    if !rust_backend_mode() {
        items.extend([
            ("java", p.java()),
            ("backend jar", p.jar()),
            ("postgres", p.pg_bin().join("postgres.exe")),
            ("redis", p.redis_exe()),
        ]);
    }
    items.push(("frontend", p.frontend_root().join("index.html")));
    let missing: Vec<&str> = items
        .iter()
        .filter(|(_, path)| !path.exists())
        .map(|(n, _)| *n)
        .collect();
    if missing.is_empty() {
        (true, "all bundled components found".to_string())
    } else {
        (
            false,
            format!(
                "missing: {} (looked in {})",
                missing.join(", "),
                p.offline_root.display()
            ),
        )
    }
}

fn status_inner(p: &Paths) -> Status {
    let (present, detail) = components_check(p);
    if rust_backend_mode() {
        let backend = rust_backend_ready();
        let url = rust_backend_status()
            .map(|(_, u)| u)
            .unwrap_or_else(|| PENPOT_URL.to_string());
        let hint = if !present {
            Some(format!("Bundled components not found — {}", detail))
        } else if !backend {
            Some("Embedded backend is not running yet. Press Start.".to_string())
        } else {
            None
        };
        return Status {
            url,
            components_present: present,
            component_detail: detail,
            postgres_up: false,
            redis_up: false,
            backend_up: backend,
            frontend_up: backend,
            rust_backend: true,
            hint,
        };
    }
    let pg = tcp_open(PG_PORT);
    let redis = tcp_open(REDIS_PORT);
    let backend = backend_ready();
    let frontend = frontend_ready();
    let hint = if frontend {
        None
    } else if !present {
        Some(format!(
            "Bundled components not found — {}",
            detail
        ))
    } else if !pg {
        Some("PostgreSQL is not running yet. Press Start.".to_string())
    } else if !redis {
        Some("Redis is not running yet. Press Start.".to_string())
    } else if !backend {
        Some(
            "Backend is still starting (first run applies DB migrations and can take a minute). \
             Watch the log below, or press Start and wait."
                .to_string(),
        )
    } else {
        Some("Backend is up; starting the frontend server…".to_string())
    };
    Status {
        url: PENPOT_URL.to_string(),
        components_present: present,
        component_detail: detail,
        postgres_up: pg,
        redis_up: redis,
        backend_up: backend,
        frontend_up: frontend,
        rust_backend: false,
        hint,
    }
}

fn log_to_file(path: &Path) -> Result<std::fs::File, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())
}

fn run_and_log(cmd: &mut Command, log_file: &Path, label: &str) -> Result<String, String> {
    hide_console(cmd);
    let out = log_to_file(log_file).map_err(|e| format!("{} log: {}", label, e))?;
    let err = log_to_file(log_file).map_err(|e| format!("{} log: {}", label, e))?;
    cmd.stdin(Stdio::null()).stdout(Stdio::from(out)).stderr(Stdio::from(err));
    let mut child = cmd.spawn().map_err(|e| format!("{} spawn failed: {}", label, e))?;
    let status = child
        .wait()
        .map_err(|e| format!("{} wait failed: {}", label, e))?;
    Ok(format!("{} exit={}", label, status))
}

fn ensure_secret(p: &Paths) -> Result<String, String> {
    if let Ok(s) = std::fs::read_to_string(p.secret_file()) {
        let s = s.trim().to_string();
        if !s.is_empty() {
            return Ok(s);
        }
    }
    std::fs::create_dir_all(&p.data_dir).map_err(|e| e.to_string())?;
    let mut hasher = DefaultHasher::new();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    nanos.hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    let mut secret = String::new();
    for i in 0..16u64 {
        i.hash(&mut hasher);
        nanos.hash(&mut hasher);
        secret.push_str(&format!("{:016x}", hasher.finish()));
    }
    std::fs::write(p.secret_file(), &secret).map_err(|e| e.to_string())?;
    Ok(secret)
}

fn ensure_templates_junction(p: &Paths) -> Result<(), String> {
    let dest = p.work_dir().join("builtin-templates");
    if dest.exists() {
        return Ok(());
    }
    let src = p.backend_dir().join("builtin-templates");
    if !src.exists() {
        return Ok(()); // templates optional; backend will try (and fail) to download on demand
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("cmd");
        cmd.args([
            "/c",
            "mklink",
            "/J",
            &dest.to_string_lossy(),
            &src.to_string_lossy(),
        ]);
        hide_console(&mut cmd);
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                return Ok(());
            }
        }
    }
    // Fallback: recursive copy (~87 MB, only once)
    copy_dir(&src, &dest)
}

fn copy_dir(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn wait_for<F: Fn() -> bool>(label: &str, secs: u64, ready: F) -> Result<(), String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    while std::time::Instant::now() < deadline {
        if ready() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(format!("timed out after {}s waiting for {}", secs, label))
}

fn ensure_postgres(p: &Paths, log: &mut String) -> Result<(), String> {
    let pgdata = p.pgdata();
    std::fs::create_dir_all(&p.logs_dir()).map_err(|e| e.to_string())?;
    let marker = p.data_dir.join(".penpot-db-created");
    if !pgdata.join("PG_VERSION").exists() {
        std::fs::create_dir_all(&pgdata).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(p.pg_bin().join("initdb.exe"));
        cmd.args([
            "-D",
            &pgdata.to_string_lossy(),
            "-U",
            "penpot",
            "-A",
            "trust",
            "-E",
            "UTF8",
            "--no-instructions",
        ]);
        let msg = run_and_log(&mut cmd, &p.logs_dir().join("initdb.log"), "initdb")?;
        log.push_str(&format!("{}; ", msg));
    }
    if !marker.exists() {
        // Zonky's initdb does not create a "penpot" database; create it in single-user mode.
        let mut cmd = Command::new(p.pg_bin().join("postgres.exe"));
        cmd.arg("--single")
            .arg("-D")
            .arg(&*pgdata.to_string_lossy())
            .arg("template1")
            .stdin(Stdio::piped());
        hide_console(&mut cmd);
        let out = log_to_file(&p.logs_dir().join("createdb.log"))?;
        let err = log_to_file(&p.logs_dir().join("createdb.log"))?;
        cmd.stdout(Stdio::from(out)).stderr(Stdio::from(err));
        let mut child = cmd.spawn().map_err(|e| format!("createdb spawn: {}", e))?;
        if let Some(stdin) = child.stdin.as_mut() {
            let _ = stdin.write_all(b"CREATE DATABASE penpot OWNER penpot;\n");
        }
        let created_ok = child
            .wait()
            .map(|s| s.success())
            .unwrap_or(false);
        let log_text = std::fs::read_to_string(p.logs_dir().join("createdb.log"))
            .unwrap_or_default();
        if created_ok || log_text.contains("already exists") {
            let _ = std::fs::write(&marker, "ok");
        }
        log.push_str("created penpot database; ");
    }
    if tcp_open(PG_PORT) {
        return Ok(());
    }
    let mut cmd = Command::new(p.pg_bin().join("pg_ctl.exe"));
    cmd.args([
        "-D",
        &pgdata.to_string_lossy(),
        "-l",
        &p.logs_dir().join("postgres.log").to_string_lossy(),
        "-o",
        "-p 54329 -h 127.0.0.1",
        "-w",
        "start",
    ]);
    let msg = run_and_log(&mut cmd, &p.logs_dir().join("pgctl.log"), "pg_ctl start")?;
    log.push_str(&format!("{}; ", msg));
    wait_for("PostgreSQL", 30, || tcp_open(PG_PORT))
}

fn ensure_redis(p: &Paths, log: &mut String) -> Result<(), String> {
    if tcp_open(REDIS_PORT) {
        return Ok(());
    }
    std::fs::create_dir_all(p.redis_dir()).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(p.logs_dir()).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(p.redis_exe());
    cmd.args([
        "--port",
        &REDIS_PORT.to_string(),
        "--bind",
        "127.0.0.1",
        "--dir",
        &p.redis_dir().to_string_lossy(),
        "--save",
        "",
        "--appendonly",
        "no",
        "--logfile",
        &p.logs_dir().join("redis.log").to_string_lossy(),
    ]);
    hide_console(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(
            log_to_file(&p.logs_dir().join("redis.out.log"))?,
        ))
        .stderr(Stdio::from(
            log_to_file(&p.logs_dir().join("redis.out.log"))?,
        ));
    let child = cmd.spawn().map_err(|e| format!("redis spawn: {}", e))?;
    CHILDREN
        .lock()
        .map_err(|e| e.to_string())?
        .push(child);
    log.push_str("redis started; ");
    wait_for("Redis", 15, || tcp_open(REDIS_PORT))
}

fn ensure_backend(p: &Paths, log: &mut String) -> Result<(), String> {
    if backend_ready() {
        return Ok(());
    }
    std::fs::create_dir_all(p.work_dir()).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(p.assets_dir()).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(p.tmp_dir()).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(p.logs_dir()).map_err(|e| e.to_string())?;
    ensure_templates_junction(p)?;
    let secret = ensure_secret(p)?;
    let tmp_arg = format!("-Djava.io.tmpdir={}\\", p.tmp_dir().display());
    let log4j_arg = format!(
        "-Dlog4j2.configurationFile={}",
        p.backend_dir().join("log4j2.xml").display()
    );
    let mut cmd = Command::new(p.java());
    cmd.args([
        "-Djava.util.logging.manager=org.apache.logging.log4j.jul.LogManager",
        &log4j_arg,
        &tmp_arg,
        "-XX:-OmitStackTraceInFastThrow",
        "--sun-misc-unsafe-memory-access=allow",
        "--enable-native-access=ALL-UNNAMED",
        "--enable-preview",
        "-jar",
        &p.jar().to_string_lossy(),
        "-m",
        "app.main",
    ])
    .current_dir(p.work_dir())
    .env("PENPOT_PUBLIC_URI", PENPOT_URL)
    .env(
        "PENPOT_DATABASE_URI",
        format!("postgresql://127.0.0.1:{}/penpot", PG_PORT),
    )
    .env("PENPOT_DATABASE_USERNAME", "penpot")
    .env("PENPOT_DATABASE_PASSWORD", "penpot")
    .env("PENPOT_REDIS_URI", format!("redis://127.0.0.1:{}/0", REDIS_PORT))
    .env("PENPOT_OBJECTS_STORAGE_BACKEND", "fs")
    .env("PENPOT_OBJECTS_STORAGE_FS_DIRECTORY", "assets")
    .env("PENPOT_SECRET_KEY", secret)
    .env(
        "PENPOT_FLAGS",
        "disable-email-verification disable-secure-session-cookies disable-google-fonts-provider disable-dashboard-templates-section",
    )
    .env("PENPOT_TELEMETRY_ENABLED", "false")
    .env("PENPOT_HTTP_SERVER_MAX_BODY_SIZE", "367001600")
    .stdin(Stdio::null());
    // ImageMagick: backend shells out to `magick` for thumbnails/dimensions.
    let magick = p.magick_dir();
    if magick.join("magick.exe").exists() {
        let old_path = std::env::var("PATH").unwrap_or_default();
        cmd.env(
            "PATH",
            format!("{};{}", magick.display(), old_path),
        );
        // policy.xml with sane dev limits next to the binary is preferred;
        // the bundled copy (if any) sits in imagemagick/etc by default install layout.
    }
    hide_console(&mut cmd);
    cmd.stdout(Stdio::from(
        log_to_file(&p.logs_dir().join("backend.out.log"))?,
    ))
    .stderr(Stdio::from(
        log_to_file(&p.logs_dir().join("backend.err.log"))?,
    ));
    let child = cmd.spawn().map_err(|e| format!("backend spawn: {}", e))?;
    CHILDREN
        .lock()
        .map_err(|e| e.to_string())?
        .push(child);
    log.push_str("backend starting (migrations run on first start)… ");
    wait_for("backend :6060/readyz", 180, backend_ready)
}

fn ensure_rust_backend(p: &Paths, log: &mut String) -> Result<(), String> {
    if rust_backend_ready() {
        return Ok(());
    }
    let mut guard = RUST_BACKEND.lock().map_err(|_| "backend lock poisoned".to_string())?;
    if let Some(handle) = guard.as_ref() {
        if http_ok(handle.port, "/readyz") {
            return Ok(());
        }
    }
    if let Some(mut old) = guard.take() {
        old.stop();
    }
    let db_path = p.data_dir.join("penpot.db");
    let assets_dir = p.data_dir.join("assets");
    let handle = backend::start(p.frontend_root(), db_path.clone(), assets_dir)?;
    log.push_str(&format!("embedded backend {}; ", handle.public_uri));
    // Show a useful start line in the launcher log instead of a stale JVM log.
    let logs_dir = p.logs_dir();
    let _ = std::fs::create_dir_all(&logs_dir);
    let _ = std::fs::write(
        logs_dir.join("backend.out.log"),
        format!(
            "Embedded Rust backend listening at {}\nDatabase: {}\n",
            handle.public_uri,
            db_path.display()
        ),
    );
    *guard = Some(handle);
    Ok(())
}

fn ensure_frontend(p: &Paths, log: &mut String) -> Result<(), String> {
    if frontend_ready() {
        return Ok(());
    }
    if SERVER_RUNNING.swap(true, Ordering::SeqCst) {
        // thread already spawned (maybe still binding)
        return wait_for("frontend server", 15, frontend_ready);
    }
    SERVER_SHUTDOWN.store(false, Ordering::SeqCst);
    let cfg = server::ServerConfig {
        root: p.frontend_root(),
        assets_dir: p.assets_dir(),
    };
    let shutdown = Arc::new(AtomicBool::new(false));
    if let Ok(mut g) = SHUTDOWN_ARC.lock() {
        *g = Some(shutdown.clone());
    }
    std::thread::spawn(move || {
        let _ = server::run_server(cfg, shutdown);
        SERVER_RUNNING.store(false, Ordering::SeqCst);
    });
    log.push_str("frontend server started; ");
    wait_for("frontend :9001", 30, frontend_ready)
}

fn stop_stack_inner(p: &Paths) -> String {
    if rust_backend_mode() {
        if let Ok(mut guard) = RUST_BACKEND.lock() {
            if let Some(mut handle) = guard.take() {
                handle.stop();
            }
        }
        return "embedded backend stopped".to_string();
    }
    SERVER_SHUTDOWN.store(true, Ordering::SeqCst);
    if let Ok(g) = SHUTDOWN_ARC.lock() {
        if let Some(flag) = g.as_ref() {
            flag.store(true, Ordering::SeqCst);
        }
    }
    // PostgreSQL: clean shutdown via pg_ctl (server was daemonised by pg_ctl, not a tracked Child)
    let mut cmd = Command::new(p.pg_bin().join("pg_ctl.exe"));
    cmd.args(["-D", &p.pgdata().to_string_lossy(), "-w", "stop"]);
    hide_console(&mut cmd);
    let _ = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    // Kill tracked children (backend java, redis-server)
    kill_children();
    "stack stopped".to_string()
}

fn kill_children() {
    if let Ok(mut guard) = CHILDREN.lock() {
        for mut child in guard.drain(..) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn start_inner(p: &Paths) -> CmdResult {
    let (present, detail) = components_check(p);
    if !present {
        return CmdResult {
            success: false,
            message: format!("Bundled components missing: {}", detail),
        };
    }
    let mut log = String::new();
    let rust_mode = rust_backend_mode();
    let steps: Vec<(&str, fn(&Paths, &mut String) -> Result<(), String>)> = if rust_mode {
        vec![("embedded backend", ensure_rust_backend)]
    } else {
        vec![
            ("PostgreSQL", ensure_postgres),
            ("Redis", ensure_redis),
            ("backend", ensure_backend),
            ("frontend", ensure_frontend),
        ]
    };
    for (name, f) in steps {
        match f(p, &mut log) {
            Ok(()) => log.push_str(&format!("{} ✓; ", name)),
            Err(e) => {
                return CmdResult {
                    success: false,
                    message: format!("{} failed: {} (progress: {})", name, e, log),
                }
            }
        }
    }
    let url = if rust_mode {
        rust_backend_status().map(|(_, u)| u).unwrap_or_else(|| PENPOT_URL.to_string())
    } else {
        PENPOT_URL.to_string()
    };
    CmdResult {
        success: true,
        message: format!("{} Penpot is ready at {}", log, url),
    }
}

#[tauri::command]
async fn get_status(app: AppHandle) -> Result<Status, String> {
    let p = paths(&app);
    tauri::async_runtime::spawn_blocking(move || status_inner(&p))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn start_penpot(app: AppHandle) -> Result<CmdResult, String> {
    let p = paths(&app);
    tauri::async_runtime::spawn_blocking(move || start_inner(&p))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn stop_penpot(app: AppHandle) -> Result<CmdResult, String> {
    let p = paths(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let msg = stop_stack_inner(&p);
        CmdResult {
            success: true,
            message: msg,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_log_tail(app: AppHandle) -> Result<String, String> {
    let p = paths(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let file = p.logs_dir().join("backend.out.log");
        let Ok(mut f) = std::fs::File::open(&file) else {
            return String::new();
        };
        use std::io::{Read, Seek, SeekFrom};
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let start = len.saturating_sub(12000);
        let _ = f.seek(SeekFrom::Start(start));
        let mut buf = Vec::new();
        let _ = f.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .setup(|app| {
            // PENPOT_DESKTOP_AUTOSTART=1 starts the stack immediately instead of waiting
            // for the launcher button (handy for shortcuts / scripting).
            if std::env::var("PENPOT_DESKTOP_AUTOSTART").map(|v| v == "1").unwrap_or(false) {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    let p = paths(&handle);
                    let _ = start_inner(&p);
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            start_penpot,
            stop_penpot,
            get_log_tail
        ])
        .build(tauri::generate_context!())
        .expect("error while building Penpot Desktop");
    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            let p = paths(app_handle);
            stop_stack_inner(&p);
        }
    });
}
