//! RPC command handlers for the embedded Penpot backend.
//!
//! Mirrors the JVM handlers in `app.rpc.commands.*` for the single-user
//! local profile. Every handler works on `Tv` (Transit values).

use super::file_ops;
use super::media;
use super::shapes::{self, new_uuid, now_ms, ZERO_UUID};
use super::store::{CommentRow, FileRow, MediaRow, Profile, Project, Team, ThreadRow};
use super::stubs;
use super::transit::{decode_str, encode_str, error, error_with, Tv};
use super::AppState;

#[derive(Clone, Debug)]
pub struct RpcError {
    pub status: u16,
    pub body: Tv,
}

impl RpcError {
    pub fn validation(code: &str, hint: &str) -> RpcError {
        RpcError {
            status: 400,
            body: error("validation", code, hint),
        }
    }
    pub fn validation_with(code: &str, hint: &str, extra: Vec<(&str, Tv)>) -> RpcError {
        RpcError {
            status: 400,
            body: error_with("validation", code, hint, extra),
        }
    }
    pub fn not_found(hint: &str) -> RpcError {
        RpcError {
            status: 404,
            body: error("not-found", "object-not-found", hint),
        }
    }
    pub fn conflict(code: &str, hint: &str) -> RpcError {
        RpcError {
            status: 409,
            body: error("conflict", code, hint),
        }
    }
    pub fn restriction(code: &str, hint: &str) -> RpcError {
        RpcError {
            status: 400,
            body: error("restriction", code, hint),
        }
    }
    pub fn internal(err: impl std::fmt::Display) -> RpcError {
        eprintln!("[backend] internal error: {}", err);
        RpcError {
            status: 500,
            body: error("internal", "unexpected-error", &err.to_string()),
        }
    }
}

type RpcResult = Result<Tv, RpcError>;

fn req_uuid(params: &Tv, field: &str) -> Result<String, RpcError> {
    params
        .get(field)
        .and_then(|v| v.as_uuid())
        .map(|s| s.to_string())
        .ok_or_else(|| RpcError::validation("params-validation", &format!("missing or invalid `{}`", field)))
}

fn param_uuid(params: &Tv, field: &str) -> Option<String> {
    params.get(field).and_then(|v| v.as_uuid()).map(|s| s.to_string())
}

fn req_str(params: &Tv, field: &str) -> Result<String, RpcError> {
    params
        .get(field)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| RpcError::validation("params-validation", &format!("missing or invalid `{}`", field)))
}

// ---------------------------------------------------------------------------
// Value builders
// ---------------------------------------------------------------------------

fn permissions_tv() -> Tv {
    Tv::obj(vec![
        ("type", Tv::kw("membership")),
        ("is-owner", Tv::Bool(true)),
        ("is-admin", Tv::Bool(true)),
        ("can-edit", Tv::Bool(true)),
        ("can-read", Tv::Bool(true)),
        ("is-logged", Tv::Bool(true)),
    ])
}

fn profile_tv(p: &Profile) -> Tv {
    let props = decode_str(&p.props_json).unwrap_or(Tv::Map(vec![]));
    Tv::obj(vec![
        ("id", Tv::uuid(&p.id)),
        ("email", Tv::s(&p.email)),
        ("fullname", Tv::s(&p.fullname)),
        ("lang", Tv::s(p.lang.as_deref().unwrap_or(""))),
        ("auth-backend", Tv::s("penpot")),
        ("is-demo", Tv::Bool(false)),
        ("is-active", Tv::Bool(true)),
        ("is-blocked", Tv::Bool(false)),
        ("is-muted", Tv::Bool(false)),
        ("created-at", Tv::inst(p.created_at)),
        ("modified-at", Tv::inst(p.modified_at)),
        ("default-team-id", Tv::uuid(&p.default_team_id)),
        ("default-project-id", Tv::uuid(&p.default_project_id)),
        ("props", props),
    ])
}

fn team_tv(t: &Team) -> Tv {
    let features = decode_str(&t.features_json).unwrap_or(Tv::set_of(vec![]));
    Tv::obj(vec![
        ("id", Tv::uuid(&t.id)),
        ("name", Tv::s(&t.name)),
        ("features", features),
        ("is-default", Tv::Bool(t.is_default)),
        ("created-at", Tv::inst(t.created_at)),
        ("modified-at", Tv::inst(t.modified_at)),
        (
            "permissions",
            Tv::obj(vec![
                ("type", Tv::kw("membership")),
                ("is-owner", Tv::Bool(true)),
                ("is-admin", Tv::Bool(true)),
                ("can-edit", Tv::Bool(true)),
            ]),
        ),
    ])
}

fn project_tv(state: &AppState, p: &Project) -> Tv {
    let files = state.store.project_files(&p.id).unwrap_or_default();
    let count = files.len() as i64;
    Tv::obj(vec![
        ("id", Tv::uuid(&p.id)),
        ("team-id", Tv::uuid(&p.team_id)),
        ("name", Tv::s(&p.name)),
        ("is-default", Tv::Bool(p.is_default)),
        ("is-pinned", Tv::Bool(false)),
        ("created-at", Tv::inst(p.created_at)),
        ("modified-at", Tv::inst(p.modified_at)),
        ("count", Tv::Int(count)),
        ("total-count", Tv::Int(count)),
    ])
}

fn file_summary_tv(f: &FileRow) -> Tv {
    Tv::obj(vec![
        ("id", Tv::uuid(&f.id)),
        ("project-id", Tv::uuid(&f.project_id)),
        ("team-id", Tv::uuid(&f.team_id)),
        ("name", Tv::s(&f.name)),
        ("revn", Tv::Int(f.revn)),
        ("vern", Tv::Int(f.vern)),
        ("is-shared", Tv::Bool(f.is_shared)),
        ("thumbnail-id", Tv::Null),
        ("created-at", Tv::inst(f.created_at)),
        ("modified-at", Tv::inst(f.modified_at)),
    ])
}

fn file_tv(f: &FileRow, with_data: bool) -> RpcResult {
    let features = decode_str(&f.features_json).unwrap_or_else(|_| shapes::features_set());
    let data = if with_data {
        decode_str(&f.data_json).map_err(RpcError::internal)?
    } else {
        Tv::Null
    };
    let mut pairs = vec![
        ("id", Tv::uuid(&f.id)),
        ("project-id", Tv::uuid(&f.project_id)),
        ("team-id", Tv::uuid(&f.team_id)),
        ("name", Tv::s(&f.name)),
        ("revn", Tv::Int(f.revn)),
        ("vern", Tv::Int(f.vern)),
        ("version", Tv::Int(f.version)),
        ("is-shared", Tv::Bool(f.is_shared)),
        ("backend", Tv::s("db")),
        ("has-media-trimmed", Tv::Bool(false)),
        ("comment-thread-seqn", Tv::Int(0)),
        ("features", features),
        ("migrations", shapes::migrations_set()),
        ("created-at", Tv::inst(f.created_at)),
        ("modified-at", Tv::inst(f.modified_at)),
    ];
    if with_data {
        pairs.push(("data", data));
    }
    Ok(Tv::obj(pairs))
}

fn media_tv(m: &MediaRow) -> Tv {
    let mut pairs = vec![
        ("id", Tv::uuid(&m.id)),
        ("file-id", Tv::uuid(&m.file_id)),
        ("is-local", Tv::Bool(m.is_local)),
        ("name", Tv::s(&m.name)),
        ("media-id", Tv::uuid(&m.media_id)),
        ("width", Tv::Int(m.width)),
        ("height", Tv::Int(m.height)),
        ("mtype", Tv::s(&m.mtype)),
        ("created-at", Tv::inst(m.created_at)),
    ];
    pairs.push((
        "thumbnail-id",
        match &m.thumbnail_id {
            Some(t) => Tv::uuid(t),
            None => Tv::Null,
        },
    ));
    Tv::obj(pairs)
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

pub fn dispatch(state: &AppState, command: &str, params: &Tv) -> RpcResult {
    if command.contains("export") {
        eprintln!("[backend] EXPORT-CMD {} params={}", command, super::transit::encode_str(params));
    }
    match command {
        // --- Profile & session ---
        "get-profile" => Ok(profile_tv(&state.store.profile().map_err(RpcError::internal)?)),
        "login-with-password" => Ok(profile_tv(&state.store.profile().map_err(RpcError::internal)?)),
        "register-profile" => {
            // Single-user local mode: the profile already exists. Keep its
            // local email and only take the requested display name.
            let fullname = params.get("fullname").and_then(|v| v.as_str());
            state
                .store
                .update_profile(fullname, None, None)
                .map_err(RpcError::internal)?;
            Ok(profile_tv(&state.store.profile().map_err(RpcError::internal)?))
        }
        "logout" => Ok(Tv::Null),
        "update-profile" => {
            let fullname = params.get("fullname").and_then(|v| v.as_str());
            let lang = params.get("lang").and_then(|v| v.as_str());
            let theme = params.get("theme").and_then(|v| v.as_str());
            state
                .store
                .update_profile(fullname, lang, theme)
                .map_err(RpcError::internal)?;
            Ok(profile_tv(&state.store.profile().map_err(RpcError::internal)?))
        }
        "update-profile-props" => {
            let current = state.store.profile().map_err(RpcError::internal)?;
            let mut props = decode_str(&current.props_json).unwrap_or(Tv::Map(vec![]));
            if let Some(incoming) = params.get("props") {
                if let Tv::Map(entries) = incoming {
                    for (k, v) in entries {
                        if let Some(name) = k.as_str() {
                            props.set(name, v.clone());
                        }
                    }
                }
            }
            state
                .store
                .update_profile_props(&encode_str(&props))
                .map_err(RpcError::internal)?;
            Ok(Tv::Null)
        }

        // --- Teams ---
        "get-teams" => {
            let teams = state.store.teams().map_err(RpcError::internal)?;
            Ok(Tv::arr(teams.iter().map(team_tv).collect()))
        }
        "create-team" => {
            let name = req_str(params, "name")?;
            let client_features = params.get("features").filter(|v| !v.is_null()).cloned();
            let (team, project_id) = state.store.create_team(name.trim()).map_err(RpcError::internal)?;
            let team = if let Some(features) = client_features {
                state
                    .store
                    .update_team_features(&team.id, &encode_str(&features))
                    .map_err(RpcError::internal)?;
                state.store.team_by_id(&team.id).map_err(RpcError::internal)?.unwrap_or(team)
            } else {
                team
            };
            let features = decode_str(&team.features_json).unwrap_or(Tv::set_of(vec![]));
            Ok(Tv::obj(vec![
                ("id", Tv::uuid(&team.id)),
                ("created-at", Tv::inst(team.created_at)),
                ("modified-at", Tv::inst(team.modified_at)),
                ("name", Tv::s(&team.name)),
                ("is-default", Tv::Bool(false)),
                ("features", features),
                ("default-project-id", Tv::uuid(&project_id)),
            ]))
        }
        "get-team" => {
            let team = resolve_team(state, params)?;
            Ok(team_tv(&team))
        }
        "get-team-users" => {
            let p = state.store.profile().map_err(RpcError::internal)?;
            Ok(Tv::arr(vec![Tv::obj(vec![
                ("id", Tv::uuid(&p.id)),
                ("fullname", Tv::s(&p.fullname)),
                ("photo-id", Tv::Null),
                ("email", Tv::s(&p.email)),
            ])]))
        }
        "get-team-stats" => {
            let team = resolve_team(state, params)?;
            let projects = state.store.projects_for_team(&team.id).map_err(RpcError::internal)?;
            let files: usize = projects
                .iter()
                .map(|p| state.store.project_files(&p.id).map(|f| f.len()).unwrap_or(0))
                .sum();
            Ok(Tv::obj(vec![
                ("projects", Tv::Int(projects.len() as i64)),
                ("files", Tv::Int(files as i64)),
            ]))
        }
        "get-team-recent-files" => {
            let team = resolve_team(state, params)?;
            let files = state.store.team_recent_files_for(&team.id).map_err(RpcError::internal)?;
            Ok(Tv::arr(files.iter().map(file_summary_tv).collect()))
        }

        // --- Projects ---
        "get-projects" => {
            let team = resolve_team(state, params)?;
            let projects = state.store.projects_for_team(&team.id).map_err(RpcError::internal)?;
            Ok(Tv::arr(projects.iter().map(|p| project_tv(state, p)).collect()))
        }
        "get-all-projects" => {
            let teams = state.store.teams().map_err(RpcError::internal)?;
            let mut out = Vec::new();
            for team in &teams {
                let projects = state.store.projects_for_team(&team.id).map_err(RpcError::internal)?;
                for p in &projects {
                    let mut tv = project_tv(state, p);
                    tv.set("team-name", Tv::s(&team.name));
                    tv.set("is-default-team", Tv::Bool(team.is_default));
                    out.push(tv);
                }
            }
            Ok(Tv::arr(out))
        }
        "get-project" => {
            let id = req_uuid(params, "id")?;
            let p = state
                .store
                .project(&id)
                .map_err(RpcError::internal)?
                .ok_or_else(|| RpcError::not_found("project not found"))?;
            Ok(project_tv(state, &p))
        }
        "create-project" => {
            let name = req_str(params, "name")?;
            let id = param_uuid(params, "id");
            let team = resolve_team(state, params)?;
            let p = state
                .store
                .create_project_in_team(&team.id, name.trim(), id.as_deref())
                .map_err(RpcError::internal)?;
            Ok(Tv::obj(vec![
                ("id", Tv::uuid(&p.id)),
                ("team-id", Tv::uuid(&p.team_id)),
                ("created-at", Tv::inst(p.created_at)),
                ("modified-at", Tv::inst(p.modified_at)),
                ("is-default", Tv::Bool(p.is_default)),
                ("name", Tv::s(&p.name)),
                ("is-pinned", Tv::Bool(false)),
            ]))
        }
        "rename-project" => {
            let id = req_uuid(params, "id")?;
            let name = req_str(params, "name")?;
            let p = state
                .store
                .rename_project(&id, name.trim())
                .map_err(RpcError::internal)?
                .ok_or_else(|| RpcError::not_found("project not found"))?;
            Ok(project_tv(state, &p))
        }
        "delete-project" => {
            let id = req_uuid(params, "id")?;
            match state.store.delete_project(&id) {
                Ok(true) => Ok(Tv::Null),
                Ok(false) => Err(RpcError::not_found("project not found")),
                Err(e) if e.to_string().contains("non-deletable-project") => Err(
                    RpcError::validation("non-deletable-project", "impossible to delete default project"),
                ),
                Err(e) => Err(RpcError::internal(e)),
            }
        }

        // --- Files ---
        "get-project-files" => {
            let project_id = req_uuid(params, "project-id")?;
            let _ = state
                .store
                .project(&project_id)
                .map_err(RpcError::internal)?
                .ok_or_else(|| RpcError::not_found("project not found"))?;
            let files = state.store.project_files(&project_id).map_err(RpcError::internal)?;
            Ok(Tv::arr(files.iter().map(file_summary_tv).collect()))
        }
        "create-file" => create_file(state, params),
        "get-file" => {
            let id = req_uuid(params, "id")?;
            let row = state
                .store
                .file(&id)
                .map_err(RpcError::internal)?
                .ok_or_else(|| RpcError::not_found("file not found"))?;
            let mut tv = file_tv(&row, true)?;
            tv.set("permissions", permissions_tv());
            Ok(tv)
        }
        "get-file-summary" => {
            let id = req_uuid(params, "id")?;
            let row = state
                .store
                .file(&id)
                .map_err(RpcError::internal)?
                .ok_or_else(|| RpcError::not_found("file not found"))?;
            Ok(file_summary_tv(&row))
        }
        "get-file-fragment" => {
            let file_id = param_uuid(params, "file-id").or_else(|| param_uuid(params, "id"));
            let file_id = file_id.ok_or_else(|| RpcError::validation("params-validation", "missing `file-id`"))?;
            let fragment_id = req_uuid(params, "fragment-id")?;
            let row = state
                .store
                .file(&file_id)
                .map_err(RpcError::internal)?
                .ok_or_else(|| RpcError::not_found("file not found"))?;
            let data = decode_str(&row.data_json).map_err(RpcError::internal)?;
            Ok(Tv::obj(vec![
                ("id", Tv::uuid(&fragment_id)),
                ("file-id", Tv::uuid(&file_id)),
                ("created-at", Tv::inst(row.created_at)),
                ("content", data),
            ]))
        }
        "get-file-stats" => {
            let id = req_uuid(params, "id")?;
            let row = state
                .store
                .file(&id)
                .map_err(RpcError::internal)?
                .ok_or_else(|| RpcError::not_found("file not found"))?;
            let data = decode_str(&row.data_json).map_err(RpcError::internal)?;
            let pages = data.get("pages").and_then(|p| p.as_arr()).map(|p| p.len()).unwrap_or(0) as i64;
            let shapes: i64 = data
                .get("pages-index")
                .and_then(|pi| pi.as_map())
                .map(|pages| {
                    pages
                        .iter()
                        .map(|(_, page)| {
                            page.get("objects")
                                .and_then(|o| o.as_map())
                                .map(|o| (o.len() as i64 - 1).max(0))
                                .unwrap_or(0)
                        })
                        .sum()
                })
                .unwrap_or(0);
            Ok(Tv::obj(vec![
                ("file-id", Tv::uuid(&id)),
                ("revn", Tv::Int(row.revn)),
                ("updated-at", Tv::inst(row.modified_at)),
                ("pages", Tv::Int(pages)),
                ("shapes", Tv::Int(shapes)),
                ("colors", Tv::Int(0)),
                ("typographies", Tv::Int(0)),
                ("components", Tv::Int(0)),
                ("library-count", Tv::Int(0)),
                ("referenced-by-count", Tv::Int(0)),
            ]))
        }
        "update-file" => update_file(state, params),
        "rename-file" => {
            let id = req_uuid(params, "id")?;
            let name = req_str(params, "name")?;
            if !state.store.rename_file(&id, name.trim()).map_err(RpcError::internal)? {
                return Err(RpcError::not_found("file not found"));
            }
            let row = state.store.file(&id).map_err(RpcError::internal)?.unwrap();
            Ok(Tv::obj(vec![
                ("id", Tv::uuid(&row.id)),
                ("name", Tv::s(&row.name)),
                ("created-at", Tv::inst(row.created_at)),
                ("modified-at", Tv::inst(row.modified_at)),
            ]))
        }
        "delete-file" => {
            let id = param_uuid(params, "id").ok_or_else(|| RpcError::validation("params-validation", "missing `id`"))?;
            if !state.store.delete_file(&id).map_err(RpcError::internal)? {
                return Err(RpcError::not_found("file not found"));
            }
            Ok(Tv::Null)
        }
        "duplicate-file" => duplicate_file(state, params),

        // --- Comments ---
        "get-comment-threads" => get_comment_threads(state, params),
        "get-comment-thread" => get_comment_thread(state, params),
        "get-comments" => get_comments(state, params),
        "get-unread-comment-threads" => get_unread_comment_threads(state, params),
        "create-comment-thread" => create_comment_thread(state, params),
        "create-comment" => create_comment(state, params),
        "update-comment" | "update-comment-thread" | "delete-comment" | "delete-comment-thread"
        | "update-comment-thread-status" | "update-comment-thread-position" | "update-comment-thread-frame"
        | "mark-all-threads-as-read" => comments_mutate(state, command, params),
        "get-profiles-for-file-comments" => get_profiles_for_file_comments(state, params),

        // --- Media & fonts ---
        "clone-file-media-object" => clone_media(state, params),
        "create-file-media-object-from-url" => Err(RpcError::validation(
            "params-validation",
            "create-file-media-object-from-url must be handled by the async route",
        )),

        // --- Export (no exporter bundled; webview rendering planned) ---
        "export-file" | "export-files" | "export-file-v3" => Err(RpcError::validation(
            "exporter-unavailable",
            "The exporter service is not bundled in this build; export via webview rendering is planned",
        )),

        // --- Stubs ---
        other => {
            if let Some(value) = stubs::stub(other) {
                Ok(value)
            } else {
                eprintln!("[backend] unknown command `{}` -> default stub", other);
                Ok(stubs::default_stub(other))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// File handlers
// ---------------------------------------------------------------------------

fn create_file(state: &AppState, params: &Tv) -> RpcResult {
    let name = req_str(params, "name")?;
    let project_id = req_uuid(params, "project-id")?;
    let project = state
        .store
        .project(&project_id)
        .map_err(RpcError::internal)?
        .ok_or_else(|| RpcError::not_found("project not found"))?;
    let id = param_uuid(params, "id").unwrap_or_else(new_uuid);
    let now = now_ms();
    let is_shared = params.get("is-shared").and_then(|v| v.as_bool()).unwrap_or(false);

    // Features: default set plus any client-declared features.
    let mut features: Vec<Tv> = shapes::DEFAULT_FEATURES.iter().map(|f| Tv::s(f)).collect();
    if let Some(client) = params.get("features") {
        let items: Vec<Tv> = match client {
            Tv::Set(items) | Tv::Arr(items) => items.clone(),
            other => vec![other.clone()],
        };
        for item in items {
            let Some(s) = item.as_str() else { continue };
            if !features.iter().any(|f| f.as_str() == Some(s)) {
                features.push(Tv::s(s));
            }
        }
    }
    let features_tv = Tv::Set(features);

    let tv = shapes::make_file(&id, &project_id, &project.id, name.trim(), now, features_tv.clone());
    let data = tv.get("data").cloned().unwrap_or(Tv::Null);
    let row = FileRow {
        id: id.clone(),
        project_id: project_id.clone(),
        team_id: project.team_id.clone(),
        name: name.trim().to_string(),
        revn: 0,
        vern: 0,
        version: shapes::FILE_VERSION,
        is_shared,
        features_json: encode_str(&features_tv),
        data_json: encode_str(&data),
        created_at: now,
        modified_at: now,
    };
    state.store.insert_file(&row).map_err(RpcError::internal)?;
    file_tv(&row, true)
}

fn duplicate_file(state: &AppState, params: &Tv) -> RpcResult {
    let source_id = param_uuid(params, "file-id")
        .or_else(|| param_uuid(params, "id"))
        .ok_or_else(|| RpcError::validation("params-validation", "missing `file-id`"))?;
    let source = state
        .store
        .file(&source_id)
        .map_err(RpcError::internal)?
        .ok_or_else(|| RpcError::not_found("file not found"))?;
    let name = params
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("{} (copy)", source.name));
    let now = now_ms();
    let row = FileRow {
        id: new_uuid(),
        project_id: source.project_id.clone(),
        team_id: source.team_id.clone(),
        name,
        revn: 0,
        vern: 0,
        version: source.version,
        is_shared: false,
        features_json: source.features_json.clone(),
        data_json: source.data_json.clone(),
        created_at: now,
        modified_at: now,
    };
    state.store.insert_file(&row).map_err(RpcError::internal)?;
    file_tv(&row, true)
}

fn resolve_team(state: &AppState, params: &Tv) -> Result<Team, RpcError> {
    if let Some(id) = param_uuid(params, "team-id").or_else(|| param_uuid(params, "id")) {
        if let Some(team) = state.store.team_by_id(&id).map_err(RpcError::internal)? {
            return Ok(team);
        }
    }
    if let Some(file_id) = param_uuid(params, "file-id") {
        if let Some(file) = state.store.file(&file_id).map_err(RpcError::internal)? {
            if let Some(team) = state.store.team_by_id(&file.team_id).map_err(RpcError::internal)? {
                return Ok(team);
            }
        }
    }
    state.store.team().map_err(RpcError::internal)
}

fn file_conflict(status: u16, code: &str, hint: &str, incoming: i64, stored: i64) -> RpcError {
    RpcError {
        status,
        body: error_with(
            "validation",
            code,
            hint,
            vec![(
                "context",
                Tv::obj(vec![
                    ("incoming-revn", Tv::Int(incoming)),
                    ("stored-revn", Tv::Int(stored)),
                ]),
            )],
        ),
    }
}

fn update_file(state: &AppState, params: &Tv) -> RpcResult {
    let id = req_uuid(params, "id")?;
    let session_id = param_uuid(params, "session-id");
    let incoming_revn = params.get("revn").and_then(|v| v.as_i64()).unwrap_or(0);
    let incoming_vern = params.get("vern").and_then(|v| v.as_i64()).unwrap_or(0);

    let changes: Vec<Tv> = if let Some(items) = params.get("changes-with-metadata").and_then(|v| v.as_arr()) {
        items
            .iter()
            .filter_map(|item| item.get("changes").and_then(|c| c.as_arr()))
            .flatten()
            .cloned()
            .collect()
    } else {
        params
            .get("changes")
            .and_then(|v| v.as_arr())
            .cloned()
            .unwrap_or_default()
    };

    let lock = state.file_lock(&id);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let file = state
        .store
        .file(&id)
        .map_err(RpcError::internal)?
        .ok_or_else(|| RpcError::not_found("file not found"))?;

    if incoming_vern != file.vern {
        return Err(file_conflict(
            409,
            "vern-conflict",
            "A different version has been restored for the file.",
            incoming_revn,
            file.revn,
        ));
    }
    if incoming_revn > file.revn {
        return Err(file_conflict(
            400,
            "revn-conflict",
            "The incoming revision number is greater that stored version.",
            incoming_revn,
            file.revn,
        ));
    }

    let mut data = decode_str(&file.data_json).map_err(RpcError::internal)?;
    if let Err(msg) = file_ops::apply_changes(&mut data, &changes) {
        eprintln!("[backend] update-file rejected for {}: {}", id, msg);
        return Err(RpcError::validation_with(
            "change-not-applied",
            &msg,
            vec![("file-id", Tv::uuid(&id))],
        ));
    }

    let new_revn = file.revn + 1;
    let now = now_ms();
    let data_json = encode_str(&data);

    // Features: union of the stored set and the client-declared set.
    let features_json = match params.get("features") {
        Some(client) if !client.is_null() => {
            let stored = decode_str(&file.features_json).unwrap_or_else(|_| Tv::set_of(vec![]));
            let mut merged: Vec<Tv> = match stored {
                Tv::Set(items) | Tv::Arr(items) => items,
                other => vec![other],
            };
            let incoming: Vec<Tv> = match client {
                Tv::Set(items) | Tv::Arr(items) => items.clone(),
                other => vec![other.clone()],
            };
            for item in incoming {
                let Some(s) = item.as_str() else { continue };
                if !merged.iter().any(|f| f.as_str() == Some(s)) {
                    merged.push(Tv::s(s));
                }
            }
            encode_str(&Tv::Set(merged))
        }
        _ => file.features_json.clone(),
    };

    let changes_json = encode_str(&Tv::arr(changes.clone()));
    state
        .store
        .store_revision(
            &id,
            new_revn,
            &data_json,
            &features_json,
            session_id.as_deref(),
            &changes_json,
            now,
        )
        .map_err(RpcError::internal)?;

    let profile_id = state.store.profile().map(|p| p.id).unwrap_or_else(|_| ZERO_UUID.to_string());
    let session = session_id.clone().unwrap_or_else(|| ZERO_UUID.to_string());

    // Real-time notification (same shape the JVM publishes on :file-change).
    let notification = Tv::obj(vec![
        ("type", Tv::kw("file-change")),
        ("profile-id", Tv::uuid(&profile_id)),
        ("file-id", Tv::uuid(&id)),
        ("session-id", Tv::uuid(&session)),
        ("revn", Tv::Int(new_revn)),
        ("vern", Tv::Int(file.vern)),
        ("changes", Tv::arr(changes.clone())),
    ]);
    state.publish(&id, notification);

    if file.is_shared {
        let library_changes: Vec<Tv> = changes
            .iter()
            .filter(|c| {
                matches!(
                    c.get("type").and_then(|t| t.as_str()),
                    Some(
                        "add-color"
                            | "mod-color"
                            | "del-color"
                            | "add-media"
                            | "mod-media"
                            | "del-media"
                            | "add-component"
                            | "mod-component"
                            | "del-component"
                            | "restore-component"
                            | "add-typography"
                            | "mod-typography"
                            | "del-typography"
                            | "set-tokens-lib"
                            | "set-token"
                            | "set-token-set"
                            | "set-token-theme"
                            | "set-active-token-themes"
                            | "rename-token-set-group"
                            | "move-token-set"
                            | "move-token-set-group"
                            | "set-base-font-size"
                            | "add-obj"
                            | "mod-obj"
                            | "del-obj"
                            | "reg-objects"
                            | "mov-objects"
                    )
                )
            })
            .cloned()
            .collect();
        if !library_changes.is_empty() {
            if let Ok(team) = state.store.team() {
                let msg = Tv::obj(vec![
                    ("type", Tv::kw("library-change")),
                    ("profile-id", Tv::uuid(&profile_id)),
                    ("file-id", Tv::uuid(&id)),
                    ("session-id", Tv::uuid(&session)),
                    ("revn", Tv::Int(new_revn)),
                    ("modified-at", Tv::inst(now)),
                    ("changes", Tv::arr(library_changes)),
                ]);
                state.publish(&team.id, msg);
            }
        }
    }

    Ok(Tv::arr(vec![Tv::obj(vec![
        ("changes", Tv::arr(changes)),
        ("file-id", Tv::uuid(&id)),
        ("id", Tv::uuid(&profile_id)),
        ("revn", Tv::Int(new_revn)),
        ("session-id", Tv::uuid(&session)),
    ])]))
}

// ---------------------------------------------------------------------------
// Media helpers called by the multipart route
// ---------------------------------------------------------------------------

pub fn finish_upload(
    state: &AppState,
    file_id: &str,
    name: &str,
    is_local: bool,
    id: Option<String>,
    bytes: Vec<u8>,
) -> RpcResult {
    let row = media::process_and_store(state, file_id, name, is_local, id, bytes)
        .map_err(|e| RpcError::validation("media-validation", &e))?;
    Ok(media_tv(&row))
}

fn clone_media(state: &AppState, params: &Tv) -> RpcResult {
    let source_id = req_uuid(params, "id")?;
    let file_id = req_uuid(params, "file-id")?;
    let is_local = params.get("is-local").and_then(|v| v.as_bool()).unwrap_or(true);
    let source = state
        .store
        .media(&source_id)
        .map_err(RpcError::internal)?
        .ok_or_else(|| RpcError::not_found("source media object not found"))?;
    let row = MediaRow {
        id: new_uuid(),
        file_id,
        name: source.name.clone(),
        mtype: source.mtype.clone(),
        width: source.width,
        height: source.height,
        size: source.size,
        media_id: source.media_id.clone(),
        thumbnail_id: source.thumbnail_id.clone(),
        is_local,
        created_at: now_ms(),
    };
    state.store.insert_media(&row).map_err(RpcError::internal)?;
    Ok(media_tv(&row))
}

// ---------------------------------------------------------------------------
// URL media import (async, called from the router)
// ---------------------------------------------------------------------------

pub async fn handle_url_import(state: &AppState, params: &Tv) -> RpcResult {
    let file_id = req_uuid(params, "file-id")?;
    let url = req_str(params, "url")?;
    let is_local = params.get("is-local").and_then(|v| v.as_bool()).unwrap_or(true);
    let id = param_uuid(params, "id");
    let name = params
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "unknown".to_string());

    let parsed = reqwest::Url::parse(&url)
        .map_err(|e| RpcError::validation("url-validation", &format!("invalid url: {}", e)))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(RpcError::validation(
            "url-validation",
            "only http and https urls are allowed",
        ));
    }
    state
        .store
        .file(&file_id)
        .map_err(RpcError::internal)?
        .ok_or_else(|| RpcError::not_found("file not found"))?;

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .map_err(RpcError::internal)?;
    let resp = client
        .get(parsed)
        .send()
        .await
        .map_err(|e| RpcError::validation("url-validation", &format!("unable to download url: {}", e)))?;
    if !resp.status().is_success() {
        return Err(RpcError::validation(
            "url-validation",
            &format!("url returned status {}", resp.status().as_u16()),
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| RpcError::validation("url-validation", &format!("unable to read url body: {}", e)))?;
    if bytes.len() > 64 * 1024 * 1024 {
        return Err(RpcError::validation("media-validation", "downloaded file is too large"));
    }
    let row = media::process_and_store(state, &file_id, &name, is_local, id, bytes.to_vec())
        .map_err(|e| RpcError::validation("media-validation", &e))?;
    Ok(media_tv(&row))
}

// ---------------------------------------------------------------------------
// Comments
// ---------------------------------------------------------------------------

fn point_tv(x: f64, y: f64) -> Tv {
    Tv::Tagged(
        "point".to_string(),
        Box::new(Tv::obj(vec![("x", Tv::Float(x)), ("y", Tv::Float(y))])),
    )
}

fn parse_point(v: Option<&Tv>) -> (f64, f64) {
    let Some(v) = v else { return (0.0, 0.0) };
    let inner = match v {
        Tv::Tagged(_, i) => i.as_ref(),
        other => other,
    };
    (
        inner.get("x").and_then(|x| x.as_f64()).unwrap_or(0.0),
        inner.get("y").and_then(|y| y.as_f64()).unwrap_or(0.0),
    )
}

fn opt_uuid(v: Option<&str>) -> Tv {
    match v {
        Some(id) => Tv::uuid(id),
        None => Tv::Null,
    }
}

fn wf_owner(state: &AppState, owner_id: &str) -> (String, String) {
    match state.store.profile() {
        Ok(p) if p.id == owner_id => (p.fullname, p.email),
        _ => (String::new(), String::new()),
    }
}

fn thread_item_tv(state: &AppState, t: &ThreadRow, content: &str, count: i64, unread: i64, extended: bool) -> RpcResult {
    let (owner_fullname, owner_email) = wf_owner(state, &t.owner_id);
    let mut pairs: Vec<(&str, Tv)> = vec![
        ("id", Tv::uuid(&t.id)),
        ("file-id", Tv::uuid(&t.file_id)),
        ("page-id", opt_uuid(t.page_id.as_deref())),
        ("page-name", Tv::s(&t.page_name)),
        ("owner-id", Tv::uuid(&t.owner_id)),
        ("owner-fullname", Tv::s(&owner_fullname)),
        ("owner-email", Tv::s(&owner_email)),
        ("participants", Tv::set_of(vec![Tv::uuid(&t.owner_id)])),
        ("seqn", Tv::Int(t.seqn)),
        ("is-resolved", Tv::Bool(t.is_resolved)),
        ("position", point_tv(t.position_x, t.position_y)),
        ("frame-id", opt_uuid(t.frame_id.as_deref())),
        ("created-at", Tv::inst(t.created_at)),
        ("modified-at", Tv::inst(t.modified_at)),
    ];
    if !extended {
        pairs.push(("owner-photo-id", Tv::Null));
    }
    if extended {
        let file = state.store.file(&t.file_id).map_err(RpcError::internal)?;
        let (file_name, project_id, team_id) = match file {
            Some(f) => {
                let project = state.store.project(&f.project_id).map_err(RpcError::internal)?;
                (
                    f.name.clone(),
                    f.project_id.clone(),
                    project.map(|p| p.team_id).unwrap_or_else(|| f.team_id.clone()),
                )
            }
            None => (String::new(), String::new(), String::new()),
        };
        pairs.push(("content", Tv::s(content)));
        pairs.push(("count-comments", Tv::Int(count)));
        pairs.push(("count-unread-comments", Tv::Int(unread)));
        pairs.push(("file-name", Tv::s(&file_name)));
        pairs.push(("project-id", Tv::uuid(&project_id)));
        pairs.push(("team-id", Tv::uuid(&team_id)));
    }
    Ok(Tv::obj(pairs))
}

fn get_comment_threads(state: &AppState, params: &Tv) -> RpcResult {
    let profile = state.store.profile().map_err(RpcError::internal)?;
    let mut out = Vec::new();
    if let Some(file_id) = param_uuid(params, "file-id") {
        let file = state
            .store
            .file(&file_id)
            .map_err(RpcError::internal)?
            .ok_or_else(|| RpcError::not_found("file not found"))?;
        let _ = file;
        for (t, content, count, unread) in state
            .store
            .threads_for_file(&file_id, &profile.id)
            .map_err(RpcError::internal)?
        {
            out.push(thread_item_tv(state, &t, &content, count, unread, true)?);
        }
    } else if let Some(team_id) = param_uuid(params, "team-id") {
        let projects = state.store.projects_for_team(&team_id).map_err(RpcError::internal)?;
        for p in projects {
            let files = state.store.project_files(&p.id).map_err(RpcError::internal)?;
            for f in files {
                for (t, content, count, unread) in state
                    .store
                    .threads_for_file(&f.id, &profile.id)
                    .map_err(RpcError::internal)?
                {
                    out.push(thread_item_tv(state, &t, &content, count, unread, true)?);
                }
            }
        }
    } else {
        return Err(RpcError::validation("params-validation", "missing `file-id` or `team-id`"));
    }
    Ok(Tv::arr(out))
}

fn get_unread_comment_threads(state: &AppState, params: &Tv) -> RpcResult {
    let profile = state.store.profile().map_err(RpcError::internal)?;
    let team_id = param_uuid(params, "team-id")
        .ok_or_else(|| RpcError::validation("params-validation", "missing `team-id`"))?;
    let mut out = Vec::new();
    for (t, content, count, unread) in state
        .store
        .threads_with_unread_for_team(&team_id, &profile.id)
        .map_err(RpcError::internal)?
    {
        out.push(thread_item_tv(state, &t, &content, count, unread, true)?);
    }
    Ok(Tv::arr(out))
}

fn get_comment_thread(state: &AppState, params: &Tv) -> RpcResult {
    let file_id = req_uuid(params, "file-id")?;
    let id = req_uuid(params, "id")?;
    let profile = state.store.profile().map_err(RpcError::internal)?;
    let threads = state
        .store
        .threads_for_file(&file_id, &profile.id)
        .map_err(RpcError::internal)?;
    for (t, content, count, unread) in threads {
        if t.id == id {
            return thread_item_tv(state, &t, &content, count, unread, true);
        }
    }
    Ok(Tv::Null)
}

fn comment_tv(state: &AppState, c: &CommentRow, file_id: &str, mentions: Option<Tv>) -> Tv {
    let (owner_fullname, owner_email) = wf_owner(state, &c.owner_id);
    let mentions = match mentions {
        Some(Tv::Set(v)) | Some(Tv::Arr(v)) => Tv::set_of(v),
        _ => Tv::set_of(vec![]),
    };
    Tv::obj(vec![
        ("id", Tv::uuid(&c.id)),
        ("thread-id", Tv::uuid(&c.thread_id)),
        ("file-id", Tv::uuid(file_id)),
        ("owner-id", Tv::uuid(&c.owner_id)),
        ("owner-fullname", Tv::s(&owner_fullname)),
        ("owner-email", Tv::s(&owner_email)),
        ("owner-photo-id", Tv::Null),
        ("content", Tv::s(&c.content)),
        ("mentions", mentions),
        ("created-at", Tv::inst(c.created_at)),
        ("modified-at", Tv::inst(c.modified_at)),
    ])
}

fn get_comments(state: &AppState, params: &Tv) -> RpcResult {
    let thread_id = req_uuid(params, "thread-id")?;
    let thread = state
        .store
        .thread(&thread_id)
        .map_err(RpcError::internal)?
        .ok_or_else(|| RpcError::not_found("thread not found"))?;
    let rows = state.store.comments_for_thread(&thread_id).map_err(RpcError::internal)?;
    Ok(Tv::arr(rows.iter().map(|c| comment_tv(state, c, &thread.file_id, None)).collect()))
}

fn create_comment_thread(state: &AppState, params: &Tv) -> RpcResult {
    let file_id = req_uuid(params, "file-id")?;
    let page_id = param_uuid(params, "page-id");
    let frame_id = param_uuid(params, "frame-id");
    let content = req_str(params, "content")?;
    if content.chars().count() > 750 {
        return Err(RpcError::validation("params-validation", "comment is longer than 750 characters"));
    }
    let (x, y) = parse_point(params.get("position"));
    let file = state
        .store
        .file(&file_id)
        .map_err(RpcError::internal)?
        .ok_or_else(|| RpcError::not_found("file not found"))?;
    let data = decode_str(&file.data_json).unwrap_or(Tv::Null);
    let page_name = page_id
        .as_deref()
        .and_then(|pid| data.get("pages-index").and_then(|p| p.get_any(&Tv::uuid(pid))).cloned())
        .and_then(|page| page.get("name").and_then(|n| n.as_str()).map(|s| s.to_string()))
        .unwrap_or_default();
    let profile = state.store.profile().map_err(RpcError::internal)?;
    let now = now_ms();
    let thread_id = new_uuid();
    let comment_id = new_uuid();
    let seqn = state.store.next_thread_seqn(&file_id).map_err(RpcError::internal)?;
    let thread = ThreadRow {
        id: thread_id.clone(),
        file_id: file_id.clone(),
        page_id,
        page_name,
        owner_id: profile.id.clone(),
        position_x: x,
        position_y: y,
        frame_id,
        seqn,
        is_resolved: false,
        created_at: now,
        modified_at: now,
    };
    state.store.insert_thread(&thread).map_err(RpcError::internal)?;
    let comment = CommentRow {
        id: comment_id.clone(),
        thread_id: thread_id.clone(),
        owner_id: profile.id.clone(),
        content,
        created_at: now,
        modified_at: now,
    };
    state.store.insert_comment(&comment).map_err(RpcError::internal)?;
    state
        .store
        .mark_thread_read(&thread_id, &profile.id, now)
        .map_err(RpcError::internal)?;
    let mut tv = thread_item_tv(state, &thread, &comment.content, 1, 0, false)?;
    tv.set("comment-id", Tv::uuid(&comment_id));
    Ok(tv)
}

fn create_comment(state: &AppState, params: &Tv) -> RpcResult {
    let thread_id = req_uuid(params, "thread-id")?;
    let content = req_str(params, "content")?;
    if content.chars().count() > 750 {
        return Err(RpcError::validation("params-validation", "comment is longer than 750 characters"));
    }
    let thread = state
        .store
        .thread(&thread_id)
        .map_err(RpcError::internal)?
        .ok_or_else(|| RpcError::not_found("thread not found"))?;
    let profile = state.store.profile().map_err(RpcError::internal)?;
    let now = now_ms();
    let comment = CommentRow {
        id: new_uuid(),
        thread_id: thread_id.clone(),
        owner_id: profile.id.clone(),
        content,
        created_at: now,
        modified_at: now,
    };
    state.store.insert_comment(&comment).map_err(RpcError::internal)?;
    state
        .store
        .update_thread(&thread_id, None, None, None, now)
        .map_err(RpcError::internal)?;
    // JVM `upsert-comment-thread-status!` defaults to `now + 1s`, so the
    // freshly added comment does not count as unread for its author.
    state
        .store
        .mark_thread_read(&thread_id, &profile.id, now + 1000)
        .map_err(RpcError::internal)?;
    Ok(comment_tv(state, &comment, &thread.file_id, params.get("mentions").cloned()))
}

fn comments_mutate(state: &AppState, command: &str, params: &Tv) -> RpcResult {
    let profile = state.store.profile().map_err(RpcError::internal)?;
    let now = now_ms();
    match command {
        "update-comment-thread-status" => {
            let id = req_uuid(params, "id")?;
            let thread = state
                .store
                .thread(&id)
                .map_err(RpcError::internal)?
                .ok_or_else(|| RpcError::not_found("thread not found"))?;
            let _ = thread;
            state
                .store
                .mark_thread_read(&id, &profile.id, now + 1000)
                .map_err(RpcError::internal)?;
        }
        "update-comment-thread" => {
            let id = req_uuid(params, "id")?;
            if state.store.thread(&id).map_err(RpcError::internal)?.is_none() {
                return Err(RpcError::not_found("thread not found"));
            }
            let resolved = params.get("is-resolved").and_then(|v| v.as_bool());
            state
                .store
                .update_thread(&id, resolved, None, None, now)
                .map_err(RpcError::internal)?;
        }
        "update-comment-thread-position" => {
            let id = req_uuid(params, "id")?;
            if state.store.thread(&id).map_err(RpcError::internal)?.is_none() {
                return Err(RpcError::not_found("thread not found"));
            }
            let (x, y) = parse_point(params.get("position"));
            let frame_id = param_uuid(params, "frame-id");
            state
                .store
                .update_thread(&id, None, frame_id.as_deref(), Some((x, y)), now)
                .map_err(RpcError::internal)?;
        }
        "update-comment-thread-frame" => {
            let id = req_uuid(params, "id")?;
            if state.store.thread(&id).map_err(RpcError::internal)?.is_none() {
                return Err(RpcError::not_found("thread not found"));
            }
            let frame_id = param_uuid(params, "frame-id");
            state
                .store
                .update_thread(&id, None, frame_id.as_deref(), None, now)
                .map_err(RpcError::internal)?;
        }
        "delete-comment-thread" => {
            let id = req_uuid(params, "id")?;
            if state.store.thread(&id).map_err(RpcError::internal)?.is_none() {
                return Err(RpcError::not_found("thread not found"));
            }
            state.store.delete_thread(&id).map_err(RpcError::internal)?;
        }
        "update-comment" => {
            let id = req_uuid(params, "id")?;
            let comment = state
                .store
                .comment(&id)
                .map_err(RpcError::internal)?
                .ok_or_else(|| RpcError::not_found("comment not found"))?;
            let content = params.get("content").and_then(|v| v.as_str());
            if let Some(c) = content {
                if c.chars().count() > 750 {
                    return Err(RpcError::validation("params-validation", "comment is longer than 750 characters"));
                }
            }
            state
                .store
                .update_comment(&id, content, now)
                .map_err(RpcError::internal)?;
            state
                .store
                .update_thread(&comment.thread_id, None, None, None, now)
                .map_err(RpcError::internal)?;
        }
        "delete-comment" => {
            let id = req_uuid(params, "id")?;
            let comment = state
                .store
                .comment(&id)
                .map_err(RpcError::internal)?
                .ok_or_else(|| RpcError::not_found("comment not found"))?;
            if comment.owner_id != profile.id {
                return Err(RpcError::validation("not-allowed", "cannot delete a comment of another user"));
            }
            state.store.delete_comment(&id).map_err(RpcError::internal)?;
            state
                .store
                .update_thread(&comment.thread_id, None, None, None, now)
                .map_err(RpcError::internal)?;
        }
        "mark-all-threads-as-read" => {
            let threads: Vec<String> = params
                .get("threads")
                .and_then(|v| v.as_arr())
                .map(|a| a.iter().filter_map(|i| i.as_uuid().map(|s| s.to_string())).collect())
                .unwrap_or_default();
            for tid in threads {
                state
                    .store
                    .mark_thread_read(&tid, &profile.id, now + 1000)
                    .map_err(RpcError::internal)?;
            }
        }
        _ => {}
    }
    Ok(Tv::Null)
}

fn get_profiles_for_file_comments(state: &AppState, params: &Tv) -> RpcResult {
    let file_id = req_uuid(params, "file-id")?;
    let profile = state.store.profile().map_err(RpcError::internal)?;
    let owners = state.store.file_comment_owner_ids(&file_id).map_err(RpcError::internal)?;
    let mut out = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for owner in owners.into_iter().chain(std::iter::once(profile.id.clone())) {
        if seen.contains(&owner) {
            continue;
        }
        seen.push(owner.clone());
        let (fullname, email) = wf_owner(state, &owner);
        out.push(Tv::obj(vec![
            ("id", Tv::uuid(&owner)),
            ("email", Tv::s(&email)),
            ("name", Tv::s(&fullname)),
            ("fullname", Tv::s(&fullname)),
            ("is-active", Tv::Bool(true)),
        ]));
    }
    Ok(Tv::arr(out))
}

