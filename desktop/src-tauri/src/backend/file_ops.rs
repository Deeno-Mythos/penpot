//! Penpot `update-file` change engine.
//!
//! Applies `cpc/process-change` operations to the file `data` map (a `Tv`),
//! transcribed from `app/common/files/changes.cljc` of the reference JVM
//! backend. Unknown operations return an error so a change is never silently
//! dropped (the caller rolls back the whole batch).

use super::shapes::{make_empty_page, now_ms, ZERO_UUID};
use super::tokens;
use super::transit::Tv;

pub type OpResult = Result<(), String>;

fn as_id(v: &Tv) -> Option<String> {
    v.as_uuid().map(|s| s.to_string())
}

fn key(id: &str) -> Tv {
    Tv::Uuid(id.to_string())
}

fn change_type(change: &Tv) -> Option<&str> {
    change.get("type").and_then(|t| t.as_str())
}

fn get_id(change: &Tv, field: &str) -> Result<String, String> {
    change
        .get(field)
        .and_then(as_id)
        .ok_or_else(|| format!("change is missing `{}`", field))
}

fn get_page_id(change: &Tv) -> Option<String> {
    change.get("page-id").and_then(as_id)
}

fn get_component_id(change: &Tv) -> Option<String> {
    change.get("component-id").and_then(as_id)
}

// ---------------------------------------------------------------------------
// Tree helpers
// ---------------------------------------------------------------------------

fn page_mut<'a>(data: &'a mut Tv, page_id: &str) -> Option<&'a mut Tv> {
    data.get_mut("pages-index")?.get_any_mut(&key(page_id))
}

fn objects_mut<'a>(
    data: &'a mut Tv,
    page_id: Option<&str>,
    component_id: Option<&str>,
) -> Option<&'a mut Tv> {
    if let Some(pid) = page_id {
        page_mut(data, pid)?.get_mut("objects")
    } else if let Some(cid) = component_id {
        data.get_mut("components")?.get_any_mut(&key(cid))?.get_mut("objects")
    } else {
        None
    }
}

fn child_ids(shape: &Tv) -> Vec<String> {
    shape
        .get("shapes")
        .and_then(|s| s.as_arr())
        .map(|items| items.iter().filter_map(as_id).collect())
        .unwrap_or_default()
}

/// Insert `new_elems` at `index`, removing existing equal elements first
/// (`app.common.data/insert-at-index`).
fn insert_at_index(elems: &mut Vec<Tv>, index: usize, new_elems: Vec<Tv>) {
    let idx = index.min(elems.len());
    let after = elems.split_off(idx);
    elems.retain(|e| !new_elems.contains(e));
    let mut after: Vec<Tv> = after.into_iter().filter(|e| !new_elems.contains(e)).collect();
    elems.extend(new_elems);
    elems.append(&mut after);
}

fn shapes_vec_mut(parent: &mut Tv) -> &mut Vec<Tv> {
    let missing = !matches!(parent.get("shapes"), Some(Tv::Arr(_)));
    if missing {
        parent.set("shapes", Tv::arr(vec![]));
    }
    parent.get_mut("shapes").and_then(|v| v.as_arr_mut()).expect("shapes array")
}

fn collect_descendants(objects: &Tv, id: &str, out: &mut Vec<String>) {
    if let Some(shape) = objects.get_any(&key(id)) {
        for cid in child_ids(shape) {
            if !out.contains(&cid) {
                out.push(cid.clone());
                collect_descendants(objects, &cid, out);
            }
        }
    }
}

fn collect_subtree(objects: &Tv, id: &str, out: &mut Vec<String>) {
    out.push(id.to_string());
    collect_descendants(objects, id, out);
}

fn remove_from_shapes(objects: &mut Tv, parent_id: &str, id: &Tv) {
    if let Some(parent) = objects.get_any_mut(&key(parent_id)) {
        if let Some(shapes) = parent.get_mut("shapes").and_then(|s| s.as_arr_mut()) {
            shapes.retain(|s| s != id);
        }
    }
}

/// Recursively set `:frame-id` on `id` and its descendants unless `id` is a frame.
fn update_frame_id(objects: &mut Tv, id: &str, frame_id: &str) {
    let (is_frame, children) = match objects.get_any(&key(id)) {
        Some(shape) => (
            shape.get("type").and_then(|t| t.as_str()) == Some("frame"),
            child_ids(shape),
        ),
        None => return,
    };
    if let Some(shape) = objects.get_any_mut(&key(id)) {
        shape.set("frame-id", Tv::uuid(frame_id));
    }
    if !is_frame {
        for cid in children {
            update_frame_id(objects, &cid, frame_id);
        }
    }
}

// ---------------------------------------------------------------------------
// Operations (`process-operation`)
// ---------------------------------------------------------------------------

/// Untag shape-related Transit wrappers (`~#shape`, `~#rect`, `~#point`,
/// `~#matrix`) into plain maps, which is how shapes are stored internally.
fn normalize_shape_value(v: &Tv) -> Tv {
    match v {
        Tv::Tagged(tag, inner) if matches!(tag.as_str(), "shape" | "rect" | "point" | "matrix") => {
            normalize_shape_value(inner)
        }
        Tv::Tagged(_, inner) => Tv::Tagged(
            match v {
                Tv::Tagged(t, _) => t.clone(),
                _ => unreachable!(),
            },
            Box::new(normalize_shape_value(inner)),
        ),
        Tv::Map(entries) => Tv::Map(
            entries
                .iter()
                .map(|(k, val)| (k.clone(), normalize_shape_value(val)))
                .collect(),
        ),
        Tv::Arr(items) => Tv::Arr(items.iter().map(normalize_shape_value).collect()),
        Tv::Set(items) => Tv::Set(items.iter().map(normalize_shape_value).collect()),
        other => other.clone(),
    }
}

fn apply_operation(shape: &mut Tv, op: &Tv) -> OpResult {
    let ty = op.get("type").and_then(|t| t.as_str()).unwrap_or("");
    match ty {
        "set" => {
            let attr = op
                .get("attr")
                .and_then(|a| a.as_str())
                .ok_or_else(|| "set operation without attr".to_string())?;
            let val = normalize_shape_value(&op.get("val").cloned().unwrap_or(Tv::Null));
            shape.set(attr, val);
            Ok(())
        }
        "assign" => {
            let value = normalize_shape_value(
                &op.get("value")
                    .cloned()
                    .ok_or_else(|| "assign operation without value".to_string())?,
            );
            if let Tv::Map(entries) = value {
                for (k, v) in entries {
                    let Some(attr) = k.as_str() else { continue };
                    if attr == "type" {
                        continue;
                    }
                    shape.set(attr, v);
                }
            }
            Ok(())
        }
        "set-touched" => {
            let touched = op.get("touched");
            let empty = match touched {
                None | Some(Tv::Null) => true,
                Some(Tv::Arr(v)) => v.is_empty(),
                Some(Tv::Set(v)) => v.is_empty(),
                _ => false,
            };
            if empty {
                shape.remove("touched");
            } else if let Some(t) = touched.cloned() {
                shape.set("touched", t);
            }
            Ok(())
        }
        "set-remote-synced" => {
            match op.get("remote-synced").and_then(|v| v.as_bool()) {
                Some(true) => shape.set("remote-synced", Tv::Bool(true)),
                _ => {
                    shape.remove("remote-synced");
                }
            }
            Ok(())
        }
        other => Err(format!("operation-not-implemented: {}", other)),
    }
}

// ---------------------------------------------------------------------------
// Changes (`process-change`)
// ---------------------------------------------------------------------------

pub fn apply_changes(data: &mut Tv, changes: &[Tv]) -> OpResult {
    for change in changes {
        apply_change(data, change)?;
    }
    // `(update :data d/without-nils)`: drop top-level nil entries.
    if let Tv::Map(entries) = data {
        entries.retain(|(_, v)| !matches!(v, Tv::Null));
    }
    Ok(())
}

pub fn apply_change(data: &mut Tv, change: &Tv) -> OpResult {
    let ty = change_type(change).ok_or_else(|| "change is missing `type`".to_string())?;
    match ty {
        "add-obj" => op_add_obj(data, change),
        "mod-obj" => op_mod_obj(data, change),
        "del-obj" => op_del_obj(data, change),
        "reorder-children" => op_reorder_children(data, change),
        "mov-objects" => op_mov_objects(data, change),
        "fix-obj" => op_fix_obj(data, change),
        "reg-objects" => op_reg_objects(data, change),
        "add-page" => op_add_page(data, change),
        "mod-page" => op_mod_page(data, change),
        "del-page" => op_del_page(data, change),
        "mov-page" => op_mov_page(data, change),
        "set-plugin-data" => op_set_plugin_data(data, change),
        "set-guide" => op_set_guide_flow_grid(data, change, "guides", "params"),
        "set-flow" => op_set_guide_flow_grid(data, change, "flows", "params"),
        "set-default-grid" => op_set_guide_flow_grid(data, change, "default-grids", "params"),
        "set-comment-thread-position" => op_set_comment_thread_position(data, change),
        "add-color" | "mod-color" => {
            let color = change
                .get("color")
                .cloned()
                .ok_or_else(|| "color change is missing `color`".to_string())?;
            let id = color
                .get("id")
                .and_then(as_id)
                .ok_or_else(|| "color is missing `id`".to_string())?;
            let colors = ensure_map(data, "colors");
            colors.set_any(key(&id), color);
            Ok(())
        }
        "del-color" => {
            let id = get_id(change, "id")?;
            if let Some(colors) = data.get_mut("colors") {
                colors.remove_any(&key(&id));
            }
            Ok(())
        }
        "add-media" => {
            let object = change
                .get("object")
                .cloned()
                .ok_or_else(|| "add-media is missing `object`".to_string())?;
            let id = object
                .get("id")
                .and_then(as_id)
                .ok_or_else(|| "media object is missing `id`".to_string())?;
            let media = ensure_map(data, "media");
            media.set_any(key(&id), object);
            Ok(())
        }
        "mod-media" => {
            let object = change
                .get("object")
                .cloned()
                .ok_or_else(|| "mod-media is missing `object`".to_string())?;
            let id = object
                .get("id")
                .and_then(as_id)
                .ok_or_else(|| "media object is missing `id`".to_string())?;
            if let Some(existing) = ensure_map(data, "media").get_any_mut(&key(&id)) {
                if let (Tv::Map(dst), Tv::Map(src)) = (existing, object) {
                    for (k, v) in src {
                        dst.retain(|(dk, _)| dk != &k);
                        dst.push((k, v));
                    }
                }
            }
            Ok(())
        }
        "del-media" => {
            let id = get_id(change, "id")?;
            if let Some(media) = data.get_mut("media") {
                media.remove_any(&key(&id));
            }
            Ok(())
        }
        "add-component" => op_add_component(data, change),
        "mod-component" => op_mod_component(data, change),
        "del-component" => {
            let id = get_id(change, "id")?;
            let skip = change.get("skip-undelete?").and_then(|v| v.as_bool()).unwrap_or(false);
            if skip {
                if let Some(components) = data.get_mut("components") {
                    components.remove_any(&key(&id));
                }
                return Ok(());
            }
            let Some(mut comp) = data.get("components").and_then(|c| c.get_any(&key(&id))).cloned() else {
                return Ok(());
            };
            let has_objects = comp
                .get("objects")
                .and_then(|o| o.as_map())
                .map(|m| !m.is_empty())
                .unwrap_or(false);
            if !has_objects {
                if let Some(main_id) = comp.get("main-instance-id").and_then(as_id) {
                    let delta = match change.get("delta") {
                        Some(d) => match (d.get("x").and_then(|v| v.as_f64()), d.get("y").and_then(|v| v.as_f64())) {
                            (Some(x), Some(y)) => (x, y),
                            _ => (0.0, 0.0),
                        },
                        None => (0.0, 0.0),
                    };
                    let page_ids: Vec<String> = data
                        .get("pages-index")
                        .and_then(|p| p.as_map())
                        .map(|m| m.iter().filter_map(|(k, _)| k.as_str().map(|s| s.to_string())).collect())
                        .unwrap_or_default();
                    let mut captured: Option<Tv> = None;
                    for pid in page_ids {
                        let objects = match page_mut(data, &pid).and_then(|p| p.get("objects")) {
                            Some(o) => o,
                            None => continue,
                        };
                        if objects.get_any(&key(&main_id)).is_none() {
                            continue;
                        }
                        let mut ids: Vec<String> = Vec::new();
                        collect_subtree(objects, &main_id, &mut ids);
                        let mut entries: Vec<(Tv, Tv)> = Vec::new();
                        for sid in ids {
                            if let Some(shape) = objects.get_any(&key(&sid)) {
                                let mut shape = shape.clone();
                                if delta != (0.0, 0.0) {
                                    shift_shape(&mut shape, delta.0, delta.1);
                                }
                                entries.push((key(&sid), shape));
                            }
                        }
                        captured = Some(Tv::Map(entries));
                        break;
                    }
                    if let Some(objs) = captured {
                        comp.set("objects", objs);
                    }
                }
            }
            comp.set("deleted", Tv::Bool(true));
            comp.set("modified-at", Tv::inst(now_ms()));
            if let Some(components) = data.get_mut("components") {
                components.set_any(key(&id), comp);
            }
            Ok(())
        }
        "restore-component" => {
            let id = get_id(change, "id")?;
            let page_id = change.get("page-id").and_then(as_id);
            if let Some(comp) = data.get_mut("components").and_then(|c| c.get_any_mut(&key(&id))) {
                comp.remove("deleted");
                comp.remove("objects");
                if let Some(pid) = page_id {
                    comp.set("main-instance-page", Tv::uuid(&pid));
                }
                comp.set("modified-at", Tv::inst(now_ms()));
            }
            Ok(())
        }
        "purge-component" => {
            let id = get_id(change, "id")?;
            if let Some(components) = data.get_mut("components") {
                components.remove_any(&key(&id));
            }
            Ok(())
        }
        "add-typography" | "mod-typography" => {
            let typo = change
                .get("typography")
                .cloned()
                .ok_or_else(|| "typography change is missing `typography`".to_string())?;
            let id = typo
                .get("id")
                .and_then(as_id)
                .ok_or_else(|| "typography is missing `id`".to_string())?;
            let typographies = ensure_map(data, "typographies");
            if ty == "mod-typography" {
                if let Some(existing) = typographies.get_any_mut(&key(&id)) {
                    if let (Tv::Map(dst), Tv::Map(src)) = (existing, &typo) {
                        for (k, v) in src {
                            dst.retain(|(dk, _)| dk != k);
                            dst.push((k.clone(), v.clone()));
                        }
                        return Ok(());
                    }
                }
            }
            typographies.set_any(key(&id), typo);
            Ok(())
        }
        "del-typography" => {
            let id = get_id(change, "id")?;
            if let Some(t) = data.get_mut("typographies") {
                t.remove_any(&key(&id));
            }
            Ok(())
        }
        "set-tokens-lib" => {
            let lib = change.get("tokens-lib").cloned().unwrap_or(Tv::Null);
            data.set("tokens-lib", lib);
            Ok(())
        }
        "set-base-font-size" => {
            let size = change
                .get("base-font-size")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "set-base-font-size is missing `base-font-size`".to_string())?
                .to_string();
            let options = ensure_map(data, "options");
            options.set("base-font-size", Tv::s(&size));
            Ok(())
        }
        "set-token" | "set-token-set" | "set-token-theme" | "set-active-token-themes"
        | "rename-token-set-group" | "move-token-set" | "move-token-set-group" => {
            tokens::apply_token_change(data, change)
        }
        other => Err(format!("change-not-implemented: {}", other)),
    }
}

fn ensure_map<'a>(data: &'a mut Tv, field: &str) -> &'a mut Tv {
    let missing = !matches!(data.get(field), Some(Tv::Map(_)));
    if missing {
        data.set(field, Tv::Map(vec![]));
    }
    data.get_mut(field).expect("map field")
}

// --- Shape changes ---------------------------------------------------------

fn op_add_obj(data: &mut Tv, change: &Tv) -> OpResult {
    let id = get_id(change, "id")?;
    let mut obj = normalize_shape_value(
        &change
            .get("obj")
            .cloned()
            .ok_or_else(|| "add-obj is missing `obj`".to_string())?,
    );
    let page_id = get_page_id(change);
    let component_id = get_component_id(change);
    let index = change.get("index").and_then(|v| v.as_i64()).map(|i| i.max(0) as usize);
    let frame_id = change
        .get("frame-id")
        .and_then(as_id)
        .unwrap_or_else(|| ZERO_UUID.to_string());
    let parent_id = change
        .get("parent-id")
        .and_then(as_id)
        .unwrap_or_else(|| frame_id.clone());

    let Some(objects) = objects_mut(data, page_id.as_deref(), component_id.as_deref()) else {
        return Ok(());
    };
    let parent_id = if objects.get_any(&key(&parent_id)).is_some() {
        parent_id
    } else {
        ZERO_UUID.to_string()
    };
    let frame_id = if objects.get_any(&key(&frame_id)).is_some() {
        frame_id
    } else {
        ZERO_UUID.to_string()
    };
    obj.set("frame-id", Tv::uuid(&frame_id));
    obj.set("parent-id", Tv::uuid(&parent_id));
    obj.set("id", Tv::uuid(&id));
    objects.set_any(key(&id), obj);

    if let Some(parent) = objects.get_any_mut(&key(&parent_id)) {
        let id_tv = key(&id);
        let shapes = shapes_vec_mut(parent);
        if !shapes.contains(&id_tv) {
            match index {
                Some(i) => insert_at_index(shapes, i, vec![id_tv]),
                None => shapes.push(id_tv),
            }
        }
    }
    Ok(())
}

fn op_mod_obj(data: &mut Tv, change: &Tv) -> OpResult {
    let id = get_id(change, "id")?;
    let page_id = get_page_id(change);
    let component_id = get_component_id(change);
    let ops = change
        .get("operations")
        .and_then(|v| v.as_arr())
        .cloned()
        .unwrap_or_default();
    let Some(objects) = objects_mut(data, page_id.as_deref(), component_id.as_deref()) else {
        return Ok(());
    };
    let Some(shape) = objects.get_any_mut(&key(&id)) else {
        return Ok(()); // shape may have been removed in the meantime
    };
    for op in &ops {
        apply_operation(shape, op)?;
    }
    Ok(())
}

fn op_del_obj(data: &mut Tv, change: &Tv) -> OpResult {
    let id = get_id(change, "id")?;
    let page_id = get_page_id(change);
    let component_id = get_component_id(change);
    let Some(objects) = objects_mut(data, page_id.as_deref(), component_id.as_deref()) else {
        return Ok(());
    };
    let Some(target) = objects.get_any(&key(&id)).cloned() else {
        return Ok(());
    };
    let parent_id = target
        .get("parent-id")
        .and_then(as_id)
        .or_else(|| target.get("frame-id").and_then(as_id))
        .unwrap_or_else(|| ZERO_UUID.to_string());
    let mut ids = Vec::new();
    collect_subtree(objects, &id, &mut ids);
    for rid in &ids {
        objects.remove_any(&key(rid));
    }
    remove_from_shapes(objects, &parent_id, &key(&id));
    Ok(())
}

fn op_reorder_children(data: &mut Tv, change: &Tv) -> OpResult {
    let page_id = get_page_id(change);
    let component_id = get_component_id(change);
    let Some(parent_id) = change.get("parent-id").and_then(as_id) else {
        return Ok(());
    };
    let incoming: Vec<String> = change
        .get("shapes")
        .and_then(|v| v.as_arr())
        .map(|items| items.iter().filter_map(as_id).collect())
        .unwrap_or_default();
    let Some(objects) = objects_mut(data, page_id.as_deref(), component_id.as_deref()) else {
        return Ok(());
    };
    let Some(parent) = objects.get_any_mut(&key(&parent_id)) else {
        return Ok(());
    };
    let Some(shapes) = parent.get_mut("shapes").and_then(|s| s.as_arr_mut()) else {
        return Ok(());
    };
    let old = shapes.clone();
    let mut new_shapes = old;
    // id->index of first occurrence in the incoming list; -1 for unknowns (sorted first).
    let idx_of = |id: &Tv| -> i64 {
        incoming
            .iter()
            .position(|s| Some(s.as_str()) == id.as_str())
            .map(|i| i as i64)
            .unwrap_or(-1)
    };
    new_shapes.sort_by_key(|id| idx_of(id));
    *shapes = new_shapes;
    Ok(())
}

fn op_mov_objects(data: &mut Tv, change: &Tv) -> OpResult {
    let page_id = get_page_id(change);
    let component_id = get_component_id(change);
    let Some(parent_id) = change.get("parent-id").and_then(as_id) else {
        return Ok(());
    };
    let moving: Vec<String> = change
        .get("shapes")
        .and_then(|v| v.as_arr())
        .map(|items| items.iter().filter_map(as_id).collect())
        .unwrap_or_default();
    let after_shape = change.get("after-shape").and_then(as_id);
    let explicit_index = change.get("index").and_then(|v| v.as_i64()).map(|i| i.max(0) as usize);
    if moving.is_empty() {
        return Ok(());
    }
    let objects = match objects_mut(data, page_id.as_deref(), component_id.as_deref()) {
        Some(o) => o,
        None => return Ok(()),
    };
    let Some(parent) = objects.get_any(&key(&parent_id)).cloned() else {
        return Ok(());
    };

    // Validity checks: every shape exists and the new parent is not inside the moved subtree.
    for sid in &moving {
        let Some(shape) = objects.get_any(&key(sid)) else {
            return Ok(());
        };
        let mut invalid = vec![sid.clone()];
        collect_descendants(objects, sid, &mut invalid);
        if invalid.contains(&parent_id) {
            return Ok(());
        }
        let _ = shape;
    }

    let parent_shapes = parent
        .get("shapes")
        .and_then(|s| s.as_arr())
        .cloned()
        .unwrap_or_default();
    let index = after_shape
        .as_ref()
        .and_then(|a| {
            parent_shapes
                .iter()
                .position(|s| s.as_str() == Some(a.as_str()))
                .map(|p| p + 1)
        })
        .or(explicit_index);

    let frame_id = if parent.get("type").and_then(|t| t.as_str()) == Some("frame") {
        parent_id.clone()
    } else {
        parent
            .get("frame-id")
            .and_then(as_id)
            .unwrap_or_else(|| ZERO_UUID.to_string())
    };

    // 1. insert into new parent's shapes
    if let Some(parent_mut) = objects.get_any_mut(&key(&parent_id)) {
        let id_tvs: Vec<Tv> = moving.iter().map(|s| key(s)).collect();
        let shapes = shapes_vec_mut(parent_mut);
        match index {
            Some(i) => insert_at_index(shapes, i, id_tvs),
            None => {
                for idtv in id_tvs {
                    if !shapes.contains(&idtv) {
                        shapes.push(idtv);
                    }
                }
            }
        }
    }

    // 2. update each moved shape: parent-id, old parent's shapes, frame-id
    for sid in &moving {
        let old_parent = objects
            .get_any(&key(sid))
            .and_then(|s| s.get("parent-id"))
            .and_then(as_id);
        if let Some(shape) = objects.get_any_mut(&key(sid)) {
            shape.set("parent-id", Tv::uuid(&parent_id));
        }
        if let Some(old) = old_parent {
            if old != parent_id {
                remove_from_shapes(objects, &old, &key(sid));
            }
        }
        update_frame_id(objects, sid, &frame_id);
    }
    Ok(())
}

fn op_fix_obj(data: &mut Tv, change: &Tv) -> OpResult {
    let fix = change.get("fix").and_then(|v| v.as_str()).unwrap_or("broken-children");
    if fix != "broken-children" {
        return Err(format!("fix-not-implemented: {}", fix));
    }
    let id = get_id(change, "id")?;
    let page_id = get_page_id(change);
    let component_id = get_component_id(change);
    let Some(objects) = objects_mut(data, page_id.as_deref(), component_id.as_deref()) else {
        return Ok(());
    };
    let Some(shape) = objects.get_any(&key(&id)) else {
        return Ok(());
    };
    let Some(shapes) = shape.get("shapes").and_then(|s| s.as_arr()).cloned() else {
        return Ok(());
    };
    let kept: Vec<Tv> = shapes
        .into_iter()
        .filter(|sid| sid.as_str().map(|s| objects.get_any(&key(s)).is_some()).unwrap_or(false))
        .collect();
    if let Some(shape) = objects.get_any_mut(&key(&id)) {
        shape.set("shapes", Tv::arr(kept));
    }
    Ok(())
}

// --- Page changes ----------------------------------------------------------

fn op_add_page(data: &mut Tv, change: &Tv) -> OpResult {
    let id = change.get("id").and_then(as_id);
    let name = change.get("name").and_then(|v| v.as_str()).map(|s| s.to_string());
    let page = change.get("page").cloned();
    if id.is_some() && name.is_some() && page.is_some() {
        return Err("id+name or page should be provided, never both".to_string());
    }
    let mut page = match (&id, &name) {
        (Some(pid), Some(pname)) => make_empty_page(pid, pname),
        _ => page.ok_or_else(|| "add-page is missing `page`".to_string())?,
    };
    let page_id = page
        .get("id")
        .and_then(as_id)
        .ok_or_else(|| "page is missing `id`".to_string())?;
    let index = page.get("index").and_then(|v| v.as_i64()).map(|i| i.max(0) as usize);
    page.remove("index");

    let pages_index = ensure_map(data, "pages-index");
    pages_index.set_any(key(&page_id), page);

    if !matches!(data.get("pages"), Some(Tv::Arr(_))) {
        data.set("pages", Tv::arr(vec![]));
    }
    let pages = data.get_mut("pages").and_then(|p| p.as_arr_mut()).expect("pages array");
    let pid = key(&page_id);
    if !pages.contains(&pid) {
        match index {
            Some(i) => insert_at_index(pages, i, vec![pid]),
            None => pages.push(pid),
        }
    }
    Ok(())
}

fn op_mod_page(data: &mut Tv, change: &Tv) -> OpResult {
    let id = get_id(change, "id")?;
    let Some(page) = page_mut(data, &id) else {
        return Ok(());
    };
    if let Some(name) = change.get("name").and_then(|v| v.as_str()) {
        page.set("name", Tv::s(name));
    }
    for field in ["background", "pixel-grid-color"] {
        if let Some(v) = change.get(field) {
            if v.is_null() {
                page.remove(field);
            } else if let Some(s) = v.as_str() {
                page.set(field, Tv::s(s));
            }
        }
    }
    if let Some(v) = change.get("pixel-grid-opacity") {
        if v.is_null() {
            page.remove("pixel-grid-opacity");
        } else if let Some(n) = v.as_f64() {
            page.set("pixel-grid-opacity", super::shapes::num(n));
        }
    }
    Ok(())
}

fn op_del_page(data: &mut Tv, change: &Tv) -> OpResult {
    let id = get_id(change, "id")?;
    let id_tv = key(&id);
    if let Some(pages) = data.get_mut("pages").and_then(|p| p.as_arr_mut()) {
        pages.retain(|p| p != &id_tv);
    }
    if let Some(pages_index) = data.get_mut("pages-index") {
        pages_index.remove_any(&id_tv);
    }
    Ok(())
}

fn op_mov_page(data: &mut Tv, change: &Tv) -> OpResult {
    let id = get_id(change, "id")?;
    let index = change.get("index").and_then(|v| v.as_i64()).unwrap_or(0).max(0) as usize;
    if let Some(pages) = data.get_mut("pages").and_then(|p| p.as_arr_mut()) {
        insert_at_index(pages, index, vec![key(&id)]);
    }
    Ok(())
}

fn op_set_plugin_data(data: &mut Tv, change: &Tv) -> OpResult {
    let object_type = change.get("object-type").and_then(|v| v.as_str()).unwrap_or("");
    let object_id = change.get("object-id").and_then(as_id);
    let page_id = get_page_id(change);
    let namespace = change
        .get("namespace")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "set-plugin-data is missing `namespace`".to_string())?
        .to_string();
    let key_name = change
        .get("key")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "set-plugin-data is missing `key`".to_string())?
        .to_string();
    let value = change.get("value").cloned().unwrap_or(Tv::Null);

    let target: Option<&mut Tv> = match object_type {
        "file" => Some(data),
        "page" => object_id.as_deref().and_then(|oid| page_mut(data, oid)),
        // The closure borrows `data` again, so shape lookup is inlined below.
        "shape" => None,
        "color" => object_id
            .as_deref()
            .and_then(|oid| data.get_mut("colors")?.get_any_mut(&key(oid))),
        "typography" => object_id
            .as_deref()
            .and_then(|oid| data.get_mut("typographies")?.get_any_mut(&key(oid))),
        "component" => object_id
            .as_deref()
            .and_then(|oid| data.get_mut("components")?.get_any_mut(&key(oid))),
        _ => None,
    };
    let target = if object_type == "shape" {
        let oid = object_id.ok_or_else(|| "set-plugin-data: missing object-id".to_string())?;
        let pid = page_id.ok_or_else(|| "set-plugin-data: missing page-id".to_string())?;
        let objects = page_mut(data, &pid)
            .and_then(|p| p.get_mut("objects"))
            .ok_or_else(|| "set-plugin-data: page not found".to_string())?;
        objects.get_any_mut(&key(&oid))
    } else {
        target
    };
    let Some(target) = target else { return Ok(()) };

    let plugin_data = ensure_map(target, "plugin-data");
    if value.is_null() {
        if let Some(ns_map) = plugin_data.get_mut(&namespace) {
            ns_map.remove(&key_name);
        }
        if plugin_data.get(&namespace).map(|v| v.is_null()).unwrap_or(false) {
            plugin_data.remove(&namespace);
        }
    } else {
        let ns_map = ensure_map(plugin_data, &namespace);
        ns_map.set(&key_name, value);
    }
    Ok(())
}

fn op_set_guide_flow_grid(data: &mut Tv, change: &Tv, field: &str, params_field: &str) -> OpResult {
    let page_id = match get_page_id(change) {
        Some(p) => p,
        None => return Ok(()),
    };
    let id = match change.get("id").and_then(as_id) {
        Some(i) => i,
        None => return Ok(()),
    };
    let extra = if field == "default-grids" {
        change.get("grid-type").and_then(|v| v.as_str()).map(|s| s.to_string())
    } else {
        None
    };
    let params = change.get(params_field).cloned().unwrap_or(Tv::Null);
    let Some(page) = page_mut(data, &page_id) else {
        return Ok(());
    };
    if params.is_null() {
        if let Some(container) = page.get_mut(field) {
            container.remove(&id);
            if container.as_map().map(|m| m.is_empty()).unwrap_or(false) {
                page.remove(field);
            }
        }
    } else {
        let mut entry = params;
        if let Tv::Map(_) = entry {
            entry.set("id", Tv::uuid(&id));
        }
        let container = ensure_map(page, field);
        let map_key = extra.unwrap_or(id);
        container.set(&map_key, entry);
    }
    Ok(())
}

fn op_set_comment_thread_position(data: &mut Tv, change: &Tv) -> OpResult {
    let page_id = match get_page_id(change) {
        Some(p) => p,
        None => return Ok(()),
    };
    let thread_id = match change.get("comment-thread-id").and_then(as_id) {
        Some(t) => t,
        None => return Ok(()),
    };
    let position = change.get("position").cloned().unwrap_or(Tv::Null);
    let frame_id = change.get("frame-id").and_then(as_id);
    let Some(page) = page_mut(data, &page_id) else {
        return Ok(());
    };
    if !position.is_null() {
        if let Some(fid) = frame_id {
            let positions = ensure_map(page, "comment-thread-positions");
            positions.set(
                &thread_id,
                Tv::obj(vec![
                    ("frame-id", Tv::uuid(&fid)),
                    ("position", position),
                ]),
            );
        }
    } else if let Some(positions) = page.get_mut("comment-thread-positions") {
        positions.remove(&thread_id);
    }
    Ok(())
}

// --- Components ------------------------------------------------------------

fn op_add_component(data: &mut Tv, change: &Tv) -> OpResult {
    let id = get_id(change, "id")?;
    let mut comp = Tv::obj(vec![
        ("id", Tv::uuid(&id)),
        (
            "name",
            Tv::s(change.get("name").and_then(|v| v.as_str()).unwrap_or("")),
        ),
        (
            "path",
            Tv::s(change.get("path").and_then(|v| v.as_str()).unwrap_or("")),
        ),
    ]);
    if let Some(v) = change.get("main-instance-id").and_then(as_id) {
        comp.set("main-instance-id", Tv::uuid(&v));
    }
    if let Some(v) = change.get("main-instance-page").and_then(as_id) {
        comp.set("main-instance-page", Tv::uuid(&v));
    }
    for field in ["annotation", "variant-id", "variant-properties"] {
        if !matches!(change.get(field), None | Some(Tv::Null)) {
            comp.set(field, change.get(field).cloned().unwrap());
        }
    }
    comp.set("modified-at", Tv::inst(now_ms()));
    ensure_map(data, "components").set_any(key(&id), comp);
    Ok(())
}

fn op_mod_component(data: &mut Tv, change: &Tv) -> OpResult {
    let id = get_id(change, "id")?;
    let Some(comp) = data.get_mut("components").and_then(|c| c.get_any_mut(&key(&id))) else {
        return Ok(());
    };
    for field in ["name", "path"] {
        if let Some(v) = change.get(field).and_then(|v| v.as_str()) {
            comp.set(field, Tv::s(v));
        }
    }
    for field in ["main-instance-id", "main-instance-page", "modified-at"] {
        if let Some(v) = change.get(field).and_then(as_id) {
            comp.set(field, Tv::uuid(&v));
        } else if field == "modified-at" {
            if !matches!(change.get(field), None | Some(Tv::Null)) {
                comp.set(field, change.get(field).cloned().unwrap());
            }
        }
    }
    if change.get("objects").is_some() {
        match change.get("objects") {
            Some(Tv::Null) | None => {
                comp.remove("objects");
            }
            Some(v) => comp.set("objects", v.clone()),
        }
    }
    for field in ["annotation", "variant-id", "variant-properties"] {
        if let Some(v) = change.get(field) {
            if v.is_null() {
                comp.remove(field);
            } else {
                comp.set(field, v.clone());
            }
        }
    }
    comp.set("modified-at", Tv::inst(now_ms()));
    Ok(())
}

// --- Registration / component helpers --------------------------------------

fn shift_shape(shape: &mut Tv, dx: f64, dy: f64) {
    if let Some(x) = shape.get("x").and_then(|v| v.as_f64()) {
        shape.set("x", Tv::Float(x + dx));
    }
    if let Some(y) = shape.get("y").and_then(|v| v.as_f64()) {
        shape.set("y", Tv::Float(y + dy));
    }
    if let Some(sel) = shape.get_mut("selrect") {
        if let Some(x) = sel.get("x").and_then(|v| v.as_f64()) {
            sel.set("x", Tv::Float(x + dx));
        }
        if let Some(y) = sel.get("y").and_then(|v| v.as_f64()) {
            sel.set("y", Tv::Float(y + dy));
        }
    }
}

fn op_reg_objects(data: &mut Tv, change: &Tv) -> OpResult {
    let shapes: Vec<String> = change
        .get("shapes")
        .and_then(|s| s.as_arr())
        .map(|a| a.iter().filter_map(as_id).collect())
        .unwrap_or_default();
    if shapes.is_empty() {
        return Ok(());
    }
    let objects = if let Some(pid) = get_page_id(change) {
        page_mut(data, &pid).and_then(|p| p.get_mut("objects"))
    } else if let Some(cid) = get_component_id(change) {
        data.get_mut("components")
            .and_then(|c| c.get_any_mut(&key(&cid)))
            .and_then(|c| c.get_mut("objects"))
    } else {
        None
    };
    let Some(objects) = objects else { return Ok(()) };

    let mut targets: Vec<String> = Vec::new();
    for sid in &shapes {
        let mut cur = Some(sid.clone());
        let mut guard = 0;
        while let Some(id) = cur {
            guard += 1;
            if guard > 256 {
                break;
            }
            if targets.contains(&id) {
                break;
            }
            let Some(shape) = objects.get_any(&key(&id)) else { break };
            let ty = shape.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if ty == "group" || ty == "bool" {
                targets.push(id.clone());
            }
            cur = shape.get("parent-id").and_then(as_id).filter(|p| p != &id);
        }
    }

    for gid in targets {
        recompute_group(objects, &gid);
    }
    Ok(())
}

fn recompute_group(objects: &mut Tv, gid: &str) {
    let (children, is_mask) = match objects.get_any(&key(gid)) {
        Some(g) => (
            child_ids(g),
            g.get("masked-group").and_then(|v| v.as_bool()).unwrap_or(false),
        ),
        None => return,
    };
    if children.is_empty() {
        return;
    }
    let child_shapes: Vec<Tv> = children
        .iter()
        .filter_map(|c| objects.get_any(&key(c)).cloned())
        .collect();
    if child_shapes.is_empty() {
        return;
    }
    let Some(group) = objects.get_any_mut(&key(gid)) else { return };

    if is_mask {
        let mask = &child_shapes[0];
        for field in ["selrect", "points", "x", "y", "width", "height", "flip-x", "flip-y"] {
            if let Some(v) = mask.get(field) {
                group.set(field, v.clone());
            }
        }
        return;
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for s in &child_shapes {
        if let Some(r) = s.get("selrect") {
            if let (Some(x), Some(y), Some(w), Some(h)) = (
                r.get("x").and_then(|v| v.as_f64()),
                r.get("y").and_then(|v| v.as_f64()),
                r.get("width").and_then(|v| v.as_f64()),
                r.get("height").and_then(|v| v.as_f64()),
            ) {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + w);
                max_y = max_y.max(y + h);
            }
        }
    }
    if !min_x.is_finite() {
        return;
    }
    let (x, y) = (min_x, min_y);
    let (w, h) = ((max_x - min_x).max(0.0), (max_y - min_y).max(0.0));
    group.set("x", Tv::Float(x));
    group.set("y", Tv::Float(y));
    group.set("width", Tv::Float(w));
    group.set("height", Tv::Float(h));
    group.set(
        "selrect",
        Tv::obj(vec![
            ("x", Tv::Float(x)),
            ("y", Tv::Float(y)),
            ("width", Tv::Float(w)),
            ("height", Tv::Float(h)),
        ]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::shapes::{make_file_data, ZERO_UUID};

    const FILE_ID: &str = "22222222-2222-4222-8222-222222222222";
    const PAGE_ID: &str = "11111111-1111-4111-8111-111111111111";
    const RECT_ID: &str = "33333333-3333-4333-8333-333333333333";

    fn fresh_data() -> Tv {
        make_file_data(FILE_ID, PAGE_ID)
    }

    fn root_shapes(data: &Tv) -> Vec<String> {
        data.get("pages-index")
            .unwrap()
            .get_any(&key(PAGE_ID))
            .unwrap()
            .get("objects")
            .unwrap()
            .get_any(&key(ZERO_UUID))
            .unwrap()
            .get("shapes")
            .unwrap()
            .as_arr()
            .unwrap()
            .iter()
            .filter_map(as_id)
            .collect()
    }

    fn add_rect_change(index: Option<i64>) -> Tv {
        let mut c = Tv::obj(vec![
            ("type", Tv::kw("add-obj")),
            ("id", Tv::uuid(RECT_ID)),
            ("page-id", Tv::uuid(PAGE_ID)),
            ("frame-id", Tv::uuid(ZERO_UUID)),
            ("parent-id", Tv::uuid(ZERO_UUID)),
            (
                "obj",
                Tv::obj(vec![
                    ("id", Tv::uuid(RECT_ID)),
                    ("type", Tv::kw("rect")),
                    ("name", Tv::s("Rect")),
                    ("x", Tv::Int(10)),
                    ("y", Tv::Int(20)),
                    ("width", Tv::Int(100)),
                    ("height", Tv::Int(50)),
                    ("shapes", Tv::arr(vec![])),
                ]),
            ),
        ]);
        if let Some(i) = index {
            c.set("index", Tv::Int(i));
        }
        c
    }

    #[test]
    fn add_mod_move_delete_shape() {
        let mut data = fresh_data();
        apply_change(&mut data, &add_rect_change(None)).unwrap();
        assert_eq!(root_shapes(&data), vec![RECT_ID.to_string()]);

        // mod-obj with set + assign
        let change = Tv::obj(vec![
            ("type", Tv::kw("mod-obj")),
            ("id", Tv::uuid(RECT_ID)),
            ("page-id", Tv::uuid(PAGE_ID)),
            (
                "operations",
                Tv::arr(vec![
                    Tv::obj(vec![
                        ("type", Tv::kw("set")),
                        ("attr", Tv::kw("x")),
                        ("val", Tv::Int(42)),
                    ]),
                    Tv::obj(vec![
                        ("type", Tv::kw("assign")),
                        ("value", Tv::obj(vec![("name", Tv::s("Renamed"))])),
                    ]),
                ]),
            ),
        ]);
        apply_change(&mut data, &change).unwrap();
        let obj = data
            .get("pages-index")
            .unwrap()
            .get_any(&key(PAGE_ID))
            .unwrap()
            .get("objects")
            .unwrap()
            .get_any(&key(RECT_ID))
            .unwrap();
        assert_eq!(obj.get("x").unwrap().as_i64(), Some(42));
        assert_eq!(obj.get("name").unwrap().as_str(), Some("Renamed"));

        // nested frame + mov-objects to a frame, then delete the frame cascades
        let frame_id = "44444444-4444-4444-8444-444444444444";
        let mut frame = Tv::obj(vec![
            ("type", Tv::kw("add-obj")),
            ("id", Tv::uuid(frame_id)),
            ("page-id", Tv::uuid(PAGE_ID)),
            ("frame-id", Tv::uuid(ZERO_UUID)),
            ("parent-id", Tv::uuid(ZERO_UUID)),
            (
                "obj",
                Tv::obj(vec![
                    ("id", Tv::uuid(frame_id)),
                    ("type", Tv::kw("frame")),
                    ("name", Tv::s("Board")),
                    ("shapes", Tv::arr(vec![])),
                ]),
            ),
        ]);
        apply_change(&mut data, &frame).unwrap();
        frame.set(
            "index",
            Tv::Int(0),
        );
        let move_change = Tv::obj(vec![
            ("type", Tv::kw("mov-objects")),
            ("page-id", Tv::uuid(PAGE_ID)),
            ("parent-id", Tv::uuid(frame_id)),
            ("shapes", Tv::arr(vec![Tv::uuid(RECT_ID)])),
        ]);
        apply_change(&mut data, &move_change).unwrap();
        assert_eq!(root_shapes(&data), vec![frame_id.to_string()]);
        let objects = data
            .get("pages-index")
            .unwrap()
            .get_any(&key(PAGE_ID))
            .unwrap()
            .get("objects")
            .unwrap();
        assert_eq!(
            objects.get_any(&key(RECT_ID)).unwrap().get("parent-id").unwrap(),
            &Tv::uuid(frame_id)
        );

        let del = Tv::obj(vec![
            ("type", Tv::kw("del-obj")),
            ("id", Tv::uuid(frame_id)),
            ("page-id", Tv::uuid(PAGE_ID)),
        ]);
        apply_change(&mut data, &del).unwrap();
        let objects = data
            .get("pages-index")
            .unwrap()
            .get_any(&key(PAGE_ID))
            .unwrap()
            .get("objects")
            .unwrap();
        assert!(objects.get_any(&key(RECT_ID)).is_none(), "delete cascades to children");
        assert_eq!(root_shapes(&data), Vec::<String>::new());
    }

    #[test]
    fn page_ops_keep_pages_and_index_in_sync() {
        let mut data = fresh_data();
        let p2 = "55555555-5555-4555-8555-555555555555";
        let add = Tv::obj(vec![
            ("type", Tv::kw("add-page")),
            ("id", Tv::uuid(p2)),
            ("name", Tv::s("Page 2")),
        ]);
        apply_change(&mut data, &add).unwrap();
        assert_eq!(data.get("pages").unwrap().as_arr().unwrap().len(), 2);
        assert!(data.get("pages-index").unwrap().get_any(&key(p2)).is_some());

        let mov = Tv::obj(vec![
            ("type", Tv::kw("mov-page")),
            ("id", Tv::uuid(p2)),
            ("index", Tv::Int(0)),
        ]);
        apply_change(&mut data, &mov).unwrap();
        let pages: Vec<String> = data
            .get("pages")
            .unwrap()
            .as_arr()
            .unwrap()
            .iter()
            .filter_map(as_id)
            .collect();
        assert_eq!(pages, vec![p2.to_string(), PAGE_ID.to_string()]);

        let del = Tv::obj(vec![("type", Tv::kw("del-page")), ("id", Tv::uuid(p2))]);
        apply_change(&mut data, &del).unwrap();
        assert_eq!(data.get("pages").unwrap().as_arr().unwrap().len(), 1);
        assert!(data.get("pages-index").unwrap().get_any(&key(p2)).is_none());
    }

    #[test]
    fn unknown_change_is_rejected() {
        let mut data = fresh_data();
        let bad = Tv::obj(vec![("type", Tv::kw("no-such-change"))]);
        assert!(apply_change(&mut data, &bad).is_err());
    }

    #[test]
    fn token_set_token_theme_and_moves() {
        let mut data = fresh_data();
        let set_id = "44444444-4444-4444-8444-444444444444";
        let tok_id = "55555555-5555-4555-8555-555555555555";
        let theme_id = "66666666-6666-4666-8666-666666666666";

        let add_set = Tv::obj(vec![
            ("type", Tv::kw("set-token-set")),
            ("id", Tv::uuid(set_id)),
            (
                "attrs",
                Tv::obj(vec![
                    ("name", Tv::s("Group/a")),
                    ("tokens", Tv::Tagged("ordered-map".into(), Box::new(Tv::arr(vec![])))),
                ]),
            ),
        ]);
        apply_change(&mut data, &add_set).unwrap();
        let lib = data.get("tokens-lib").unwrap();
        let sets = tokens::__test_lib_part(lib, "sets");
        let paths = tokens::__test_set_paths(&sets);
        assert!(paths.contains(&"G-Group/S-a".to_string()), "paths: {:?}", paths);

        let add_tok = Tv::obj(vec![
            ("type", Tv::kw("set-token")),
            ("set-id", Tv::uuid(set_id)),
            ("token-id", Tv::uuid(tok_id)),
            (
                "attrs",
                Tv::obj(vec![
                    ("id", Tv::uuid(tok_id)),
                    ("name", Tv::s("color.primary")),
                    ("type", Tv::kw("color")),
                    ("value", Tv::s("#ff0000")),
                ]),
            ),
        ]);
        apply_change(&mut data, &add_tok).unwrap();
        assert_eq!(
            tokens::__test_token_names(&data, set_id),
            vec!["color.primary".to_string()]
        );

        // Update: rename token keeps its entry by id.
        let mut upd = add_tok.clone();
        upd.get_mut("attrs").unwrap().set("name", Tv::s("color.brand"));
        upd.get_mut("attrs").unwrap().set("value", Tv::s("#00ff00"));
        apply_change(&mut data, &upd).unwrap();
        assert_eq!(
            tokens::__test_token_names(&data, set_id),
            vec!["color.brand".to_string()]
        );

        // Delete token (attrs nil).
        let del_tok = Tv::obj(vec![
            ("type", Tv::kw("set-token")),
            ("set-id", Tv::uuid(set_id)),
            ("token-id", Tv::uuid(tok_id)),
            ("attrs", Tv::Null),
        ]);
        apply_change(&mut data, &del_tok).unwrap();
        assert!(tokens::__test_token_names(&data, set_id).is_empty());

        // Theme add + activate.
        let add_theme = Tv::obj(vec![
            ("type", Tv::kw("set-token-theme")),
            ("id", Tv::uuid(theme_id)),
            (
                "attrs",
                Tv::obj(vec![
                    ("id", Tv::uuid(theme_id)),
                    ("name", Tv::s("Dark")),
                    ("group", Tv::s("")),
                    ("sets", Tv::set_of(vec![Tv::s("Group/a")])),
                ]),
            ),
        ]);
        apply_change(&mut data, &add_theme).unwrap();
        let activate = Tv::obj(vec![
            ("type", Tv::kw("set-active-token-themes")),
            ("theme-paths", Tv::set_of(vec![Tv::s("/Dark")])),
        ]);
        apply_change(&mut data, &activate).unwrap();
        let lib = data.get("tokens-lib").unwrap();
        assert_eq!(tokens::__test_active_themes(&data), vec!["/Dark".to_string()]);

        // Rename group, then move the set to another group.
        let rename = Tv::obj(vec![
            ("type", Tv::kw("rename-token-set-group")),
            ("set-group-path", Tv::arr(vec![Tv::s("Group")])),
            ("set-group-fname", Tv::s("Renamed")),
        ]);
        apply_change(&mut data, &rename).unwrap();
        let lib = data.get("tokens-lib").unwrap();
        let sets = tokens::__test_lib_part(lib, "sets");
        assert!(tokens::__test_set_paths(&sets).contains(&"G-Renamed/S-a".to_string()));
        assert_eq!(tokens::__test_set_name(&data, set_id).as_deref(), Some("Renamed/a"));

        let mov = Tv::obj(vec![
            ("type", Tv::kw("move-token-set")),
            ("from-path", Tv::arr(vec![Tv::s("Renamed"), Tv::s("a")])),
            ("to-path", Tv::arr(vec![Tv::s("Other"), Tv::s("b")])),
        ]);
        apply_change(&mut data, &mov).unwrap();
        assert_eq!(tokens::__test_set_name(&data, set_id).as_deref(), Some("Other/b"));
        let lib = data.get("tokens-lib").unwrap();
        let sets = tokens::__test_lib_part(lib, "sets");
        assert!(tokens::__test_set_paths(&sets).contains(&"G-Other/S-b".to_string()));
    }

    #[test]
    fn del_component_captures_objects_and_restore_clears_them() {
        let mut data = fresh_data();
        apply_change(&mut data, &add_rect_change(None)).unwrap();
        let comp_id = "77777777-7777-4777-8777-777777777777";
        data.set(
            "components",
            Tv::Map(vec![(
                key(comp_id),
                Tv::obj(vec![
                    ("id", Tv::uuid(comp_id)),
                    ("name", Tv::s("Button")),
                    ("main-instance-id", Tv::uuid(RECT_ID)),
                    ("main-instance-page", Tv::uuid(PAGE_ID)),
                ]),
            )]),
        );
        let del = Tv::obj(vec![
            ("type", Tv::kw("del-component")),
            ("id", Tv::uuid(comp_id)),
        ]);
        apply_change(&mut data, &del).unwrap();
        let comp = data.get("components").unwrap().get_any(&key(comp_id)).unwrap();
        assert_eq!(comp.get("deleted").and_then(|v| v.as_bool()), Some(true));
        let objs = comp.get("objects").unwrap().as_map().unwrap();
        assert_eq!(objs.len(), 1);
        assert!(objs[0].0 == key(RECT_ID));

        let restore = Tv::obj(vec![
            ("type", Tv::kw("restore-component")),
            ("id", Tv::uuid(comp_id)),
            ("page-id", Tv::uuid(PAGE_ID)),
        ]);
        apply_change(&mut data, &restore).unwrap();
        let comp = data.get("components").unwrap().get_any(&key(comp_id)).unwrap();
        assert!(comp.get("deleted").is_none());
        assert!(comp.get("objects").is_none());
    }

    #[test]
    fn reg_objects_recomputes_group_selrect() {
        let mut data = fresh_data();
        apply_change(&mut data, &add_rect_change(None)).unwrap();
        let group_id = "88888888-8888-4888-8888-888888888888";
        let objects = data
            .get_mut("pages-index")
            .unwrap()
            .get_any_mut(&key(PAGE_ID))
            .unwrap()
            .get_mut("objects")
            .unwrap();
        let rect = objects.get_any_mut(&key(RECT_ID)).unwrap();
        rect.set(
            "selrect",
            Tv::obj(vec![
                ("x", Tv::Int(10)),
                ("y", Tv::Int(20)),
                ("width", Tv::Int(100)),
                ("height", Tv::Int(50)),
            ]),
        );
        rect.set("parent-id", Tv::uuid(group_id));
        objects.set_any(
            key(group_id),
            Tv::obj(vec![
                ("id", Tv::uuid(group_id)),
                ("type", Tv::kw("group")),
                ("parent-id", Tv::uuid(ZERO_UUID)),
                ("shapes", Tv::arr(vec![Tv::uuid(RECT_ID)])),
            ]),
        );
        let reg = Tv::obj(vec![
            ("type", Tv::kw("reg-objects")),
            ("page-id", Tv::uuid(PAGE_ID)),
            ("shapes", Tv::arr(vec![Tv::uuid(RECT_ID)])),
        ]);
        apply_change(&mut data, &reg).unwrap();
        let group = data
            .get("pages-index")
            .unwrap()
            .get_any(&key(PAGE_ID))
            .unwrap()
            .get("objects")
            .unwrap()
            .get_any(&key(group_id))
            .unwrap();
        let sel = group.get("selrect").unwrap();
        assert_eq!(sel.get("x").and_then(|v| v.as_f64()), Some(10.0));
        assert_eq!(sel.get("y").and_then(|v| v.as_f64()), Some(20.0));
        assert_eq!(sel.get("width").and_then(|v| v.as_f64()), Some(100.0));
        assert_eq!(sel.get("height").and_then(|v| v.as_f64()), Some(50.0));
    }

    #[test]
    fn frontend_tagged_shape_maps_are_decoded_and_stored_plain() {
        let shape_id = "99999999-9999-4999-8999-999999999999";
        let raw = format!(
            concat!(
                r#"["^ ","~:type","~:add-obj","~:id","~u{id}","~:page-id","~u{page}","~:frame-id","~u{zero}","~:parent-id","~u{zero}","~:obj",["^ ","~#shape",["^ ","~:id","~u{id}","~:type","~:rect","~:name","Tagged","~:x",10,"~:y",20,"~:width",30,"~:height",40,"~:selrect",["^ ","~#rect",["^ ","~:x",10,"~:y",20,"~:width",30,"~:height",40,"~:x1",10,"~:y1",20,"~:x2",40,"~:y2",60]],"~:points",[["^ ","~#point",["^ ","~:x",10,"~:y",20]]],"~:transform",["^ ","~#matrix",["^ ","~:a",1,"~:b",0,"~:c",0,"~:d",1,"~:e",0,"~:f",0]],"~:shapes",[],"~:strokes",[],"~:fills",["~#set",[]]]]]"#
            ),
            id = shape_id,
            page = PAGE_ID,
            zero = ZERO_UUID
        );
        let change = crate::backend::transit::decode_str(&raw).unwrap();
        let mut data = fresh_data();
        apply_change(&mut data, &change).unwrap();
        let obj = data
            .get("pages-index")
            .unwrap()
            .get_any(&key(PAGE_ID))
            .unwrap()
            .get("objects")
            .unwrap()
            .get_any(&key(shape_id))
            .unwrap();
        assert_eq!(obj.get("type").and_then(|v| v.as_str()), Some("rect"));
        assert!(obj.get("~#shape").is_none());
        let sel = obj.get("selrect").unwrap();
        assert!(sel.get("~#rect").is_none());
        assert_eq!(sel.get("x").and_then(|v| v.as_f64()), Some(10.0));
        let point = obj.get("points").unwrap().as_arr().unwrap()[0].clone();
        assert_eq!(point.get("x").and_then(|v| v.as_f64()), Some(10.0));
        let matrix = obj.get("transform").unwrap();
        assert_eq!(matrix.get("a").and_then(|v| v.as_f64()), Some(1.0));
    }
}
