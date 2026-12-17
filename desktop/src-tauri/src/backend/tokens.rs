//! Design token changes for `update-file`.
//!
//! The token library lives in `data.tokens-lib` and mirrors the JVM
//! `app.common.types.tokens-lib` representation:
//! `~#penpot/tokens-lib` with `sets` (ordered tree), `themes` (ordered tree of
//! group -> name -> theme) and `active-themes` (set of theme paths).

use super::shapes::{new_uuid, now_ms, ZERO_UUID};
use super::transit::Tv;

pub type OpResult = Result<(), String>;

const TOKENS_LIB: &str = "penpot/tokens-lib";
const TOKEN_SET: &str = "penpot/token-set";
const TOKEN_THEME: &str = "penpot/token-theme";
const TOKEN: &str = "penpot/token";
const ORDERED: &str = "ordered-map";
const HIDDEN_THEME: &str = "__PENPOT__HIDDEN__TOKEN__THEME__";

// ---------------------------------------------------------------------------
// Tv / ordered-map helpers
// ---------------------------------------------------------------------------

fn tag(v: &Tv) -> Option<&str> {
    v.as_tagged().map(|(t, _)| t)
}

fn inner(v: &Tv) -> &Tv {
    match v {
        Tv::Tagged(_, i) => i.as_ref(),
        other => other,
    }
}

fn inner_mut(v: &mut Tv) -> &mut Tv {
    match v {
        Tv::Tagged(_, i) => i.as_mut(),
        other => other,
    }
}

fn key_matches(k: &Tv, name: &str) -> bool {
    k.as_str() == Some(name)
}

fn om_pairs(v: &Tv) -> Option<Vec<(Tv, Tv)>> {
    if tag(v) == Some(ORDERED) {
        if let Tv::Arr(items) = inner(v) {
            return Some(
                items
                    .iter()
                    .filter_map(|item| {
                        let a = item.as_arr()?;
                        if a.len() == 2 {
                            Some((a[0].clone(), a[1].clone()))
                        } else {
                            None
                        }
                    })
                    .collect(),
            );
        }
        return None;
    }
    match v {
        Tv::Map(entries) => Some(entries.clone()),
        _ => None,
    }
}

fn om_from(pairs: Vec<(Tv, Tv)>) -> Tv {
    Tv::Tagged(
        ORDERED.to_string(),
        Box::new(Tv::Arr(
            pairs.into_iter().map(|(k, v)| Tv::Arr(vec![k, v])).collect(),
        )),
    )
}

fn om_index(pairs: &[(Tv, Tv)], key: &str) -> Option<usize> {
    pairs.iter().position(|(k, _)| key_matches(k, key))
}

fn write_om(node: &mut Tv, pairs: Vec<(Tv, Tv)>) {
    if tag(node) == Some(ORDERED) {
        *node = om_from(pairs);
    } else if matches!(node, Tv::Map(_)) {
        *node = Tv::Map(pairs);
    } else {
        *node = om_from(pairs);
    }
}

fn om_get(node: &Tv, key: &str) -> Option<Tv> {
    let pairs = om_pairs(node)?;
    pairs.into_iter().find(|(k, _)| key_matches(k, key)).map(|(_, v)| v)
}

/// Clone-get a value from a nested ordered tree addressed by string keys.
fn tree_get(node: &Tv, path: &[String]) -> Option<Tv> {
    let pairs = om_pairs(node)?;
    let first = path.first()?;
    let (_, child) = pairs.into_iter().find(|(k, _)| k.as_str() == Some(first.as_str()))?;
    if path.len() == 1 {
        Some(child)
    } else {
        tree_get(&child, &path[1..])
    }
}

/// Remove a node at `path`; prune groups that become empty.
fn tree_remove(node: &mut Tv, path: &[String]) -> Option<Tv> {
    if path.is_empty() {
        return None;
    }
    let mut pairs = om_pairs(node)?;
    let idx = om_index(&pairs, &path[0])?;
    if path.len() == 1 {
        let (_, value) = pairs.remove(idx);
        write_om(node, pairs);
        return Some(value);
    }
    let mut child = pairs[idx].1.clone();
    let res = tree_remove(&mut child, &path[1..]);
    let child_empty = om_pairs(&child).map(|p| p.is_empty()).unwrap_or(false);
    if child_empty {
        pairs.remove(idx);
    } else {
        pairs[idx].1 = child;
    }
    write_om(node, pairs);
    res
}

/// Insert or replace a node addressed by `path`, creating groups as needed.
fn tree_set_at(node: &mut Tv, path: &[String], value: Tv) {
    if path.is_empty() {
        return;
    }
    let mut pairs = om_pairs(node).unwrap_or_default();
    let key = &path[0];
    if path.len() == 1 {
        if let Some(i) = om_index(&pairs, key) {
            pairs[i].1 = value;
        } else {
            pairs.push((Tv::s(key), value));
        }
    } else {
        let mut child = match om_index(&pairs, key) {
            Some(i) => pairs[i].1.clone(),
            None => om_from(vec![]),
        };
        tree_set_at(&mut child, &path[1..], value);
        if let Some(i) = om_index(&pairs, key) {
            pairs[i].1 = child;
        } else {
            pairs.push((Tv::s(key), child));
        }
    }
    write_om(node, pairs);
}

/// Insert `value` as `key` inside the group at `parent` (a path of group
/// keys), optionally before sibling `before` (a key in the same group).
fn tree_insert_at(node: &mut Tv, parent: &[String], key: &str, value: Tv, before: Option<&str>) {
    if parent.is_empty() {
        let mut pairs = om_pairs(node).unwrap_or_default();
        pairs.retain(|(k, _)| k.as_str() != Some(key));
        let idx = before.and_then(|b| om_index(&pairs, b));
        match idx {
            Some(i) => pairs.insert(i, (Tv::s(key), value)),
            None => pairs.push((Tv::s(key), value)),
        }
        write_om(node, pairs);
        return;
    }
    let mut pairs = om_pairs(node).unwrap_or_default();
    let outer = &parent[0];
    let mut child = match om_index(&pairs, outer) {
        Some(i) => pairs[i].1.clone(),
        None => om_from(vec![]),
    };
    tree_insert_at(&mut child, &parent[1..], key, value, before);
    if let Some(i) = om_index(&pairs, outer) {
        pairs[i].1 = child;
    } else {
        pairs.push((Tv::s(outer), child));
    }
    write_om(node, pairs);
}

// ---------------------------------------------------------------------------
// Field helpers for tagged token records
// ---------------------------------------------------------------------------

fn field(v: &Tv, name: &str) -> Option<Tv> {
    inner(v).get(name).cloned()
}

fn field_str(v: &Tv, name: &str) -> Option<String> {
    field(v, name).and_then(|x| x.as_str().map(|s| s.to_string()))
}

fn set_field(v: &mut Tv, name: &str, value: Tv) {
    inner_mut(v).set(name, value);
}

fn replace_entries(base: &[(Tv, Tv)], overlay: &[(Tv, Tv)]) -> Vec<(Tv, Tv)> {
    let mut out = base.to_vec();
    for (k, v) in overlay {
        if let Some(pos) = out.iter().position(|(bk, _)| bk == k) {
            out[pos].1 = v.clone();
        } else {
            out.push((k.clone(), v.clone()));
        }
    }
    out
}

fn entries_of(v: &Tv) -> Vec<(Tv, Tv)> {
    match inner(v) {
        Tv::Map(e) => e.clone(),
        _ => vec![],
    }
}

fn normalize_set_name(name: &str) -> String {
    name.split('/')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

fn set_prefixed_path(name: &str) -> Vec<String> {
    let parts: Vec<&str> = name
        .split('/')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return vec!["S-".to_string()];
    }
    let mut out: Vec<String> = parts[..parts.len() - 1].iter().map(|p| format!("G-{}", p)).collect();
    out.push(format!("S-{}", parts[parts.len() - 1]));
    out
}

fn group_prefixed_path(parts: &[String]) -> Vec<String> {
    parts.iter().map(|p| format!("G-{}", p)).collect()
}

fn str_vec(v: Option<&Tv>) -> Vec<String> {
    match v {
        Some(Tv::Arr(items)) | Some(Tv::Set(items)) => {
            items.iter().filter_map(|i| i.as_str().map(|s| s.to_string())).collect()
        }
        _ => vec![],
    }
}

// ---------------------------------------------------------------------------
// Library construction
// ---------------------------------------------------------------------------

fn ensure_lib(data: &mut Tv) -> &mut Tv {
    let missing = match data.get("tokens-lib") {
        None | Some(Tv::Null) => true,
        _ => false,
    };
    if missing {
        let theme = make_theme(&[], ZERO_UUID, HIDDEN_THEME, "", now_ms());
        let hidden_group = om_from(vec![(Tv::s(HIDDEN_THEME), theme)]);
        let themes = om_from(vec![(Tv::s(""), hidden_group)]);
        let lib = Tv::Tagged(
            TOKENS_LIB.to_string(),
            Box::new(Tv::obj(vec![
                ("sets", om_from(vec![])),
                ("themes", themes),
                ("active-themes", Tv::set_of(vec![])),
            ])),
        );
        data.set("tokens-lib", lib);
    }
    data.get_mut("tokens-lib").expect("tokens-lib")
}

fn lib_ordered_part(lib: &Tv, part: &str) -> Tv {
    match om_get(inner(lib), part) {
        Some(v) if om_pairs(&v).is_some() => v,
        Some(v) => match v {
            Tv::Map(e) => Tv::Map(e),
            _ => om_from(vec![]),
        },
        None => om_from(vec![]),
    }
}

fn write_lib_part(lib: &mut Tv, part: &str, value: Tv) {
    inner_mut(lib).set(part, value);
}

fn find_set_path(sets: &Tv, id: &str) -> Option<Vec<String>> {
    let pairs = om_pairs(sets)?;
    for (k, v) in &pairs {
        let Some(key) = k.as_str() else { continue };
        if tag(v) == Some(TOKEN_SET) {
            if field_str(v, "id").as_deref() == Some(id) {
                return Some(vec![key.to_string()]);
            }
        } else if let Some(mut sub) = find_set_path(v, id) {
            let mut p = vec![key.to_string()];
            p.append(&mut sub);
            return Some(p);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Record constructors
// ---------------------------------------------------------------------------

fn make_token(attrs: &[(Tv, Tv)], now: i64) -> Tv {
    let get = |name: &str| {
        attrs
            .iter()
            .find(|(k, _)| key_matches(k, name))
            .map(|(_, v)| v.clone())
    };
    let id = get("id").unwrap_or_else(|| Tv::uuid(&new_uuid()));
    let name = get("name").unwrap_or_else(|| Tv::s(""));
    let ty = get("type").unwrap_or_else(|| Tv::kw(""));
    let value = get("value").unwrap_or(Tv::Null);
    let description = get("description").unwrap_or_else(|| Tv::s(""));
    let modified = get("modified-at").unwrap_or(Tv::inst(now));
    let mut out: Vec<(Tv, Tv)> = vec![
        (Tv::kw("id"), id),
        (Tv::kw("name"), name),
        (Tv::kw("type"), ty),
        (Tv::kw("value"), value),
        (Tv::kw("description"), description),
        (Tv::kw("modified-at"), modified),
    ];
    for (k, v) in attrs {
        if let Some(name) = k.as_str() {
            if ["id", "name", "type", "value", "description", "modified-at"].contains(&name) {
                continue;
            }
        }
        out.push((k.clone(), v.clone()));
    }
    Tv::Tagged(TOKEN.to_string(), Box::new(Tv::Map(out)))
}

fn make_token_set(attrs: &[(Tv, Tv)], fallback_id: &str, now: i64) -> Tv {
    let get = |name: &str| {
        attrs
            .iter()
            .find(|(k, _)| key_matches(k, name))
            .map(|(_, v)| v.clone())
    };
    let id = get("id").unwrap_or_else(|| Tv::uuid(fallback_id));
    let name = normalize_set_name(&get("name").and_then(|v| v.as_str().map(|s| s.to_string())).unwrap_or_default());
    let description = get("description").unwrap_or_else(|| Tv::s(""));
    let tokens_src = get("tokens");
    let tokens = make_tokens_om(tokens_src.as_ref());
    let modified = get("modified-at").unwrap_or(Tv::inst(now));
    Tv::Tagged(
        TOKEN_SET.to_string(),
        Box::new(Tv::obj(vec![
            ("id", id),
            ("name", Tv::s(&name)),
            ("description", description),
            ("modified-at", modified),
            ("tokens", tokens),
        ])),
    )
}

/// Turn `tokens` (ordered map / map / array of tokens) into an ordered map.
fn make_tokens_om(src: Option<&Tv>) -> Tv {
    let Some(src) = src else {
        return om_from(vec![]);
    };
    if let Some(pairs) = om_pairs(src) {
        return om_from(pairs);
    }
    if let (Tv::Arr(items), true) = (src, matches!(src, Tv::Arr(_))) {
        let mut pairs = Vec::new();
        for item in items {
            let key = field_str(item, "name").unwrap_or_default();
            if key.is_empty() && field_str(item, "id").is_none() {
                continue;
            }
            let ty = field_str(item, "type").unwrap_or_default();
            if ty.is_empty() && field(item, "value").is_none() {
                continue;
            }
            pairs.push((Tv::s(&key), item.clone()));
        }
        return om_from(pairs);
    }
    om_from(vec![])
}

fn dedupe_strings(items: Vec<String>) -> Vec<Tv> {
    let mut out: Vec<Tv> = Vec::new();
    for s in items {
        let tv = Tv::s(&s);
        if !out.contains(&tv) {
            out.push(tv);
        }
    }
    out
}

fn make_theme(
    attrs: &[(Tv, Tv)],
    fallback_id: &str,
    fallback_name: &str,
    fallback_group: &str,
    now: i64,
) -> Tv {
    let get = |name: &str| {
        attrs
            .iter()
            .find(|(k, _)| key_matches(k, name))
            .map(|(_, v)| v.clone())
    };
    let id = get("id").unwrap_or_else(|| Tv::uuid(fallback_id));
    let name = get("name")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| fallback_name.to_string());
    let group = get("group")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| fallback_group.to_string());
    let description = get("description").unwrap_or_else(|| Tv::s(""));
    let is_source = get("is-source").unwrap_or(Tv::Bool(false));
    let external_id = get("external-id").unwrap_or_else(|| Tv::s(""));
    let modified = get("modified-at").unwrap_or(Tv::inst(now));
    let sets: Vec<Tv> = dedupe_strings(
        str_vec(get("sets").as_ref())
            .iter()
            .map(|s| normalize_set_name(s))
            .filter(|s| !s.is_empty())
            .collect(),
    );
    Tv::Tagged(
        TOKEN_THEME.to_string(),
        Box::new(Tv::obj(vec![
            ("id", id),
            ("name", Tv::s(&name)),
            ("group", Tv::s(&group)),
            ("description", description),
            ("is-source", is_source),
            ("external-id", external_id),
            ("modified-at", modified),
            ("sets", Tv::set_of(sets)),
        ])),
    )
}

fn modified_now(v: &mut Tv) {
    set_field(v, "modified-at", Tv::inst(now_ms()));
}

// ---------------------------------------------------------------------------
// Set / theme lookups
// ---------------------------------------------------------------------------

fn tokens_of(set: &Tv) -> Vec<(Tv, Tv)> {
    field(set, "tokens").and_then(|t| om_pairs(&t)).unwrap_or_default()
}

fn set_tokens(set: &mut Tv, pairs: Vec<(Tv, Tv)>) {
    set_field(set, "tokens", om_from(pairs));
}

fn theme_path(group: &str, name: &str) -> String {
    format!("{}/{}", group, name)
}

fn find_theme_path(themes: &Tv, id: &str) -> Option<Vec<String>> {
    let groups = om_pairs(themes)?;
    for (gk, gv) in &groups {
        let Some(group) = gk.as_str() else { continue };
        let Some(themes_in_group) = om_pairs(gv) else { continue };
        for (nk, nv) in &themes_in_group {
            let Some(name) = nk.as_str() else { continue };
            if tag(nv) == Some(TOKEN_THEME) && field_str(nv, "id").as_deref() == Some(id) {
                return Some(vec![group.to_string(), name.to_string()]);
            }
        }
    }
    None
}

fn map_theme_sets(themes: &mut Tv, f: &dyn Fn(&str) -> Option<String>) {
    let Some(groups) = om_pairs(themes) else { return };
    let mut new_groups: Vec<(Tv, Tv)> = Vec::new();
    for (gk, gv) in groups {
        let Some(inner_pairs) = om_pairs(&gv) else {
            new_groups.push((gk, gv));
            continue;
        };
        let mut new_inner: Vec<(Tv, Tv)> = Vec::new();
        for (nk, mut nv) in inner_pairs {
            if tag(&nv) == Some(TOKEN_THEME) {
                let sets: Vec<Tv> = dedupe_strings(
                    str_vec(field(&nv, "sets").as_ref())
                        .iter()
                        .filter_map(|s| f(s))
                        .collect(),
                );
                set_field(&mut nv, "sets", Tv::set_of(sets));
            }
            new_inner.push((nk, nv));
        }
        new_groups.push((gk, om_from(new_inner)));
    }
    write_om(themes, new_groups);
}

fn rename_theme_set_refs(lib: &mut Tv, old: &str, new: &str) {
    let mut themes = lib_ordered_part(lib, "themes");
    let old_s = old.to_string();
    let new_s = new.to_string();
    map_theme_sets(&mut themes, &|name| {
        if name == old_s {
            Some(new_s.clone())
        } else if let Some(rest) = name.strip_prefix(&format!("{}/", old_s)) {
            Some(format!("{}/{}", new_s, rest))
        } else {
            Some(name.to_string())
        }
    });
    write_lib_part(lib, "themes", themes);
}

/// Rename token-set names inside a moved/renamed subtree.
fn rename_subtree(node: &mut Tv, old_prefix: &str, new_prefix: &str) {
    if tag(node) == Some(TOKEN_SET) {
        if let Some(name) = field_str(node, "name") {
            let new_name = if name == old_prefix {
                new_prefix.to_string()
            } else if let Some(rest) = name.strip_prefix(&format!("{}/", old_prefix)) {
                format!("{}/{}", new_prefix, rest)
            } else {
                name
            };
            set_field(node, "name", Tv::s(&new_name));
            modified_now(node);
        }
        return;
    }
    let Some(pairs) = om_pairs(node) else { return };
    let mut new_pairs = Vec::new();
    for (k, mut v) in pairs {
        rename_subtree(&mut v, old_prefix, new_prefix);
        new_pairs.push((k, v));
    }
    write_om(node, new_pairs);
}

// ---------------------------------------------------------------------------
// Change handlers
// ---------------------------------------------------------------------------

pub fn apply_token_change(data: &mut Tv, change: &Tv) -> OpResult {
    let ty = change
        .get("type")
        .and_then(|t| t.as_str())
        .ok_or_else(|| "token change is missing `type`".to_string())?;
    match ty {
        "set-token" => op_set_token(data, change),
        "set-token-set" => op_set_token_set(data, change),
        "set-token-theme" => op_set_token_theme(data, change),
        "set-active-token-themes" => op_set_active_token_themes(data, change),
        "rename-token-set-group" => op_rename_token_set_group(data, change),
        "move-token-set" => op_move_token_set(data, change, false),
        "move-token-set-group" => op_move_token_set(data, change, true),
        other => Err(format!("operation-not-implemented: token change `{}`", other)),
    }
}

fn id_field(change: &Tv, name: &str) -> Result<String, String> {
    change
        .get(name)
        .and_then(|v| v.as_uuid())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("change is missing `{}`", name))
}

fn attrs_of(change: &Tv) -> Option<Vec<(Tv, Tv)>> {
    match change.get("attrs") {
        None | Some(Tv::Null) => None,
        Some(v) => Some(entries_of(v)),
    }
}

fn op_set_token(data: &mut Tv, change: &Tv) -> OpResult {
    let set_id = id_field(change, "set-id")?;
    let token_id = id_field(change, "token-id")?;
    let attrs = attrs_of(change);
    let now = now_ms();

    let lib = ensure_lib(data);
    let mut sets = lib_ordered_part(lib, "sets");
    let path = find_set_path(&sets, &set_id)
        .ok_or_else(|| format!("token set `{}` not found", set_id))?;
    let mut set = tree_get(&sets, &path).ok_or_else(|| "token set not found".to_string())?;
    let mut toks = tokens_of(&set);

    match attrs {
        None => {
            if let Some(pos) = toks
                .iter()
                .position(|(_, v)| field_str(v, "id").as_deref() == Some(token_id.as_str()))
            {
                toks.remove(pos);
            }
        }
        Some(attrs) => {
            let existing = toks
                .iter()
                .position(|(_, v)| field_str(v, "id").as_deref() == Some(token_id.as_str()));
            match existing {
                Some(pos) => {
                    let prev = entries_of(&toks[pos].1);
                    let merged = replace_entries(&prev, &attrs);
                    let token = make_token(&merged, now);
                    let name = field_str(&token, "name").unwrap_or_default();
                    toks[pos] = (Tv::s(&name), token);
                }
                None => {
                    let mut attrs = attrs;
                    if !attrs.iter().any(|(k, _)| key_matches(k, "id")) {
                        attrs.push((Tv::kw("id"), Tv::uuid(&token_id)));
                    }
                    let token = make_token(&attrs, now);
                    let name = field_str(&token, "name").unwrap_or_default();
                    toks.push((Tv::s(&name), token));
                }
            }
        }
    }

    set_tokens(&mut set, toks);
    modified_now(&mut set);
    tree_set_at(&mut sets, &path, set);
    write_lib_part(lib, "sets", sets);
    Ok(())
}

fn op_set_token_set(data: &mut Tv, change: &Tv) -> OpResult {
    let id = id_field(change, "id")?;
    let attrs = attrs_of(change);
    let now = now_ms();

    let lib = ensure_lib(data);
    let mut sets = lib_ordered_part(lib, "sets");
    let existing_path = find_set_path(&sets, &id);
    let old_name = existing_path
        .as_ref()
        .and_then(|p| tree_get(&sets, p))
        .and_then(|s| field_str(&s, "name"));

    match attrs {
        None => {
            if let Some(path) = existing_path {
                tree_remove(&mut sets, &path);
            }
            write_lib_part(lib, "sets", sets);
            if let Some(old) = old_name {
                let mut themes = lib_ordered_part(lib, "themes");
                let old_s = old.clone();
                map_theme_sets(&mut themes, &|name| if name == old_s { None } else { Some(name.to_string()) });
                write_lib_part(lib, "themes", themes);
            }
        }
        Some(attrs) => {
            let set = make_token_set(&attrs, &id, now);
            let new_name = field_str(&set, "name").unwrap_or_default();
            let new_path = set_prefixed_path(&new_name);
            if let Some(old_path) = existing_path {
                if old_path != new_path {
                    tree_remove(&mut sets, &old_path);
                    tree_set_at(&mut sets, &new_path, set);
                } else {
                    tree_set_at(&mut sets, &new_path, set);
                }
            } else {
                tree_set_at(&mut sets, &new_path, set);
            }
            write_lib_part(lib, "sets", sets);
            if let Some(old) = old_name {
                if old != new_name {
                    rename_theme_set_refs(lib, &old, &new_name);
                }
            }
        }
    }
    Ok(())
}

fn op_set_token_theme(data: &mut Tv, change: &Tv) -> OpResult {
    let id = id_field(change, "id")?;
    let attrs = attrs_of(change);
    let now = now_ms();

    let lib = ensure_lib(data);
    let mut themes = lib_ordered_part(lib, "themes");
    let existing_path = find_theme_path(&themes, &id);
    let prev = existing_path.as_ref().and_then(|p| tree_get(&themes, p));

    match attrs {
        None => {
            let old = existing_path.clone();
            if let Some(path) = existing_path {
                tree_remove(&mut themes, &path);
            }
            write_lib_part(lib, "themes", themes);
            if let Some(path) = old {
                let old_path = theme_path(&path[0], &path[1]);
                let alt_path = format!("/{}", path[1]);
                let active = inner_mut(lib).get("active-themes").cloned();
                let kept: Vec<Tv> = match active {
                    Some(Tv::Set(items)) | Some(Tv::Arr(items)) => items
                        .into_iter()
                        .filter(|t| {
                            let s = t.as_str().unwrap_or("");
                            s != old_path && s != alt_path
                        })
                        .collect(),
                    _ => vec![],
                };
                inner_mut(lib).set("active-themes", Tv::set_of(kept));
            }
        }
        Some(attrs) => {
            let base = prev.as_ref().map(entries_of).unwrap_or_default();
            let merged = replace_entries(&base, &attrs);
            let group = merged
                .iter()
                .find(|(k, _)| key_matches(k, "group"))
                .and_then(|(_, v)| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default();
            let name = merged
                .iter()
                .find(|(k, _)| key_matches(k, "name"))
                .and_then(|(_, v)| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default();
            let theme = make_theme(&merged, &id, &name, &group, now);
            let new_path = vec![group.clone(), name.clone()];
            if let Some(old_path) = existing_path {
                if old_path != new_path {
                    tree_remove(&mut themes, &old_path);
                }
            }
            tree_set_at(&mut themes, &new_path, theme);
            write_lib_part(lib, "themes", themes);
        }
    }
    Ok(())
}

fn op_set_active_token_themes(data: &mut Tv, change: &Tv) -> OpResult {
    let lib = ensure_lib(data);
    let items: Vec<Tv> = match change.get("theme-paths") {
        Some(Tv::Set(v)) | Some(Tv::Arr(v)) => v.clone(),
        _ => vec![],
    };
    let unique: Vec<Tv> = dedupe_strings(items.into_iter().filter_map(|i| i.as_str().map(|s| s.to_string())).collect());
    inner_mut(lib).set("active-themes", Tv::set_of(unique));
    Ok(())
}

fn op_rename_token_set_group(data: &mut Tv, change: &Tv) -> OpResult {
    let group_path = str_vec(change.get("set-group-path"));
    let fname = change
        .get("set-group-fname")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if group_path.is_empty() || fname.is_empty() {
        return Ok(());
    }

    let lib = ensure_lib(data);
    let mut sets = lib_ordered_part(lib, "sets");
    let old_prefixed = group_prefixed_path(&group_path);
    let Some(mut node) = tree_get(&sets, &old_prefixed) else {
        return Ok(());
    };
    let window: Vec<String> = old_prefixed
        .iter()
        .map(|p| p.strip_prefix("G-").unwrap_or(p).to_string())
        .collect();
    let prefix_parts: Vec<String> = window[..window.len() - 1].to_vec();
    let old_prefix = window.join("/");
    let new_prefix = {
        let mut p = prefix_parts.clone();
        p.push(fname.clone());
        p.join("/")
    };
    let new_key = format!("G-{}", fname);

    rename_subtree(&mut node, &old_prefix, &new_prefix);
    tree_remove(&mut sets, &old_prefixed);

    let mut new_path = old_prefixed[..old_prefixed.len() - 1].to_vec();
    new_path.push(new_key);
    let parent = &new_path[..new_path.len() - 1];
    let key = new_path.last().cloned().unwrap_or_default();
    tree_insert_at(&mut sets, parent, &key, node, None);
    write_lib_part(lib, "sets", sets);
    rename_theme_set_refs(lib, &old_prefix, &new_prefix);
    Ok(())
}

fn op_move_token_set(data: &mut Tv, change: &Tv, is_group: bool) -> OpResult {
    let from_parts = str_vec(change.get("from-path"));
    let to_parts = str_vec(change.get("to-path"));
    if from_parts.is_empty() || to_parts.is_empty() {
        return Err("move-token-set is missing paths".to_string());
    }
    let before_parts = str_vec(change.get("before-path"));
    let before_group = change.get("before-group").and_then(|v| v.as_bool()).unwrap_or(false);

    let prefixed = |parts: &[String]| -> Vec<String> {
        if is_group {
            group_prefixed_path(parts)
        } else {
            set_prefixed_path(&parts.join("/"))
        }
    };
    let from_prefixed = prefixed(&from_parts);
    let to_prefixed = prefixed(&to_parts);

    let lib = ensure_lib(data);
    let mut sets = lib_ordered_part(lib, "sets");
    let Some(mut node) = tree_remove(&mut sets, &from_prefixed) else {
        return Ok(());
    };

    let old_name = from_parts.join("/");
    let new_name = to_parts.join("/");
    let normalized_new = normalize_set_name(&new_name);
    let old_prefixed_name = normalize_set_name(&old_name);

    if is_group {
        rename_subtree(&mut node, &old_prefixed_name, &normalized_new);
    } else {
        set_field(&mut node, "name", Tv::s(&normalized_new));
        modified_now(&mut node);
    }

    // Decide the "insert before" sibling key within the destination parent.
    let mut before_key: Option<String> = None;
    if !before_parts.is_empty() {
        let bp = if before_group {
            group_prefixed_path(&before_parts)
        } else {
            set_prefixed_path(&before_parts.join("/"))
        };
        let to_parent = &to_prefixed[..to_prefixed.len() - 1];
        let bp_parent = &bp[..bp.len().saturating_sub(1)];
        if to_parent == bp_parent {
            before_key = bp.last().cloned();
        }
    }

    let parent = &to_prefixed[..to_prefixed.len() - 1];
    let key = to_prefixed.last().cloned().unwrap_or_default();
    tree_insert_at(&mut sets, parent, &key, node, before_key.as_deref());
    write_lib_part(lib, "sets", sets);
    if old_prefixed_name != normalized_new {
        rename_theme_set_refs(lib, &old_prefixed_name, &normalized_new);
    }
    Ok(())
}

// --- Test helpers ----------------------------------------------------------

pub fn __test_lib_part(lib: &Tv, part: &str) -> Tv {
    lib_ordered_part(lib, part)
}

fn collect_set_paths(node: &Tv, prefix: &str, out: &mut Vec<String>) {
    let Some(pairs) = om_pairs(node) else { return };
    for (k, v) in pairs {
        let Some(key) = k.as_str() else { continue };
        let full = if prefix.is_empty() {
            key.to_string()
        } else {
            format!("{}/{}", prefix, key)
        };
        if tag(&v) == Some(TOKEN_SET) {
            out.push(full);
        } else {
            collect_set_paths(&v, &full, out);
        }
    }
}

pub fn __test_set_paths(sets: &Tv) -> Vec<String> {
    let mut out = Vec::new();
    collect_set_paths(sets, "", &mut out);
    out
}

pub fn __test_token_names(data: &Tv, set_id: &str) -> Vec<String> {
    let Some(lib) = data.get("tokens-lib") else { return vec![] };
    let sets = lib_ordered_part(lib, "sets");
    let Some(path) = find_set_path(&sets, set_id) else { return vec![] };
    let Some(set) = tree_get(&sets, &path) else { return vec![] };
    tokens_of(&set)
        .into_iter()
        .filter_map(|(k, _)| k.as_str().map(|s| s.to_string()))
        .collect()
}

pub fn __test_set_name(data: &Tv, set_id: &str) -> Option<String> {
    let lib = data.get("tokens-lib")?;
    let sets = lib_ordered_part(lib, "sets");
    let path = find_set_path(&sets, set_id)?;
    let set = tree_get(&sets, &path)?;
    field_str(&set, "name")
}

pub fn __test_active_themes(data: &Tv) -> Vec<String> {
    let Some(lib) = data.get("tokens-lib") else { return vec![] };
    match inner(lib).get("active-themes") {
        Some(Tv::Set(items)) | Some(Tv::Arr(items)) => items.iter().filter_map(|i| i.as_str().map(|s| s.to_string())).collect(),
        _ => vec![],
    }
}
