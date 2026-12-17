//! Default Penpot file/page/shape structures, transcribed from the JVM
//! backend sources (`app.common.types.file`, `app.common.types.page`,
//! `app.common.types.shape`, `app.common.files.migrations`).

use super::transit::Tv;
use std::time::{SystemTime, UNIX_EPOCH};

pub const ZERO_UUID: &str = "00000000-0000-0000-0000-000000000000";
pub const FILE_VERSION: i64 = 67;

/// `app.common.features/default-features` for this Penpot version.
pub const DEFAULT_FEATURES: &[&str] = &[
    "fdata/shape-data-type",
    "fdata/path-data",
    "styles/v2",
    "layout/grid",
    "components/v2",
    "plugins/runtime",
    "design-tokens/v1",
    "tokens/numeric-input",
    "variants/v1",
];

/// `app.common.files.migrations/available-migrations` (ordered set).
pub const MIGRATIONS: &[&str] = &[
    "legacy-2",
    "legacy-3",
    "legacy-5",
    "legacy-6",
    "legacy-7",
    "legacy-8",
    "legacy-9",
    "legacy-10",
    "legacy-11",
    "legacy-12",
    "legacy-13",
    "legacy-14",
    "legacy-16",
    "legacy-17",
    "legacy-18",
    "legacy-19",
    "legacy-25",
    "legacy-26",
    "legacy-27",
    "legacy-28",
    "legacy-29",
    "legacy-31",
    "legacy-32",
    "legacy-33",
    "legacy-34",
    "legacy-36",
    "legacy-37",
    "legacy-38",
    "legacy-39",
    "legacy-40",
    "legacy-41",
    "legacy-42",
    "legacy-43",
    "legacy-44",
    "legacy-45",
    "legacy-46",
    "legacy-47",
    "legacy-48",
    "legacy-49",
    "legacy-50",
    "legacy-51",
    "legacy-52",
    "legacy-53",
    "legacy-54",
    "legacy-55",
    "legacy-56",
    "legacy-57",
    "legacy-59",
    "legacy-62",
    "legacy-65",
    "legacy-66",
    "legacy-67",
    "0001-remove-tokens-from-groups",
    "0002-normalize-bool-content-v2",
    "0002-clean-shape-interactions",
    "0003-fix-root-shape",
    "0003-convert-path-content-v2",
    "0005-deprecate-image-type",
    "0006-fix-old-texts-fills",
    "0008-fix-library-colors-v4",
    "0009-clean-library-colors",
    "0009-add-partial-text-touched-flags",
    "0010-fix-swap-slots-pointing-non-existent-shapes",
    "0011-fix-invalid-text-touched-flags",
    "0012-fix-position-data",
    "0013-fix-component-path",
    "0013-clear-invalid-strokes-and-fills",
    "0014-fix-tokens-lib-duplicate-ids",
    "0014-clear-components-nil-objects",
    "0015-fix-text-attrs-blank-strings",
    "0015-clean-shadow-color",
    "0016-copy-fills-from-position-data-to-text-node",
    "0017-fix-layout-flex-dir",
    "0018-remove-unneeded-objects-from-components",
    "0019-fix-missing-swap-slots",
    "0020-sync-component-id-with-near-main",
    "0021-fix-shape-svg-attrs",
    "0022-normalize-component-root-and-resync",
    "0023-repair-token-themes-with-inexistent-sets",
    "0024b-fix-stroke-cap-placement",
    "0025-repair-empty-text-content",
    "0026-fix-svg-raw-shapes-uuids",
];

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub fn features_set() -> Tv {
    Tv::Set(DEFAULT_FEATURES.iter().map(|f| Tv::s(f)).collect())
}

pub fn migrations_set() -> Tv {
    // The JVM encodes migrations as an ordered set (`~#ordered-set`).
    Tv::Tagged(
        "ordered-set".to_string(),
        Box::new(Tv::Arr(MIGRATIONS.iter().map(|m| Tv::s(m)).collect())),
    )
}

fn point(x: f64, y: f64) -> Tv {
    Tv::obj(vec![("x", num(x)), ("y", num(y))])
}

/// Encode a number the way Clojure would: whole numbers as ints, others as floats.
pub fn num(v: f64) -> Tv {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        Tv::Int(v as i64)
    } else {
        Tv::Float(v)
    }
}

fn identity_matrix() -> Tv {
    Tv::obj(vec![
        ("a", Tv::Int(1)),
        ("b", Tv::Int(0)),
        ("c", Tv::Int(0)),
        ("d", Tv::Int(1)),
        ("e", Tv::Int(0)),
        ("f", Tv::Int(0)),
    ])
}

/// `(cts/setup-shape {:id root :type :frame :parent-id root :frame-id root :name "Root Frame"})`
pub fn make_root_frame() -> Tv {
    let zero = Tv::uuid(ZERO_UUID);
    Tv::obj(vec![
        ("id", zero.clone()),
        ("type", Tv::kw("frame")),
        ("name", Tv::s("Root Frame")),
        ("frame-id", zero.clone()),
        ("parent-id", zero.clone()),
        ("rotation", Tv::Int(0)),
        ("x", Tv::Int(0)),
        ("y", Tv::Int(0)),
        ("width", Tv::Float(0.01)),
        ("height", Tv::Float(0.01)),
        (
            "selrect",
            Tv::obj(vec![
                ("x1", Tv::Int(0)),
                ("y1", Tv::Int(0)),
                ("x2", Tv::Float(0.01)),
                ("y2", Tv::Float(0.01)),
            ]),
        ),
        (
            "points",
            Tv::arr(vec![
                point(0.0, 0.0),
                point(0.01, 0.0),
                point(0.01, 0.01),
                point(0.0, 0.01),
            ]),
        ),
        ("transform", identity_matrix()),
        ("transform-inverse", identity_matrix()),
        (
            "fills",
            Tv::arr(vec![Tv::obj(vec![
                ("fill-color", Tv::s("#FFFFFF")),
                ("fill-opacity", Tv::Int(1)),
            ])]),
        ),
        ("strokes", Tv::arr(vec![])),
        ("shapes", Tv::arr(vec![])),
        ("r1", Tv::Int(0)),
        ("r2", Tv::Int(0)),
        ("r3", Tv::Int(0)),
        ("r4", Tv::Int(0)),
        ("hide-fill-on-export", Tv::Bool(false)),
        ("proportion", Tv::Float(1.0)),
        ("proportion-lock", Tv::Bool(false)),
    ])
}

/// `ctp/make-empty-page`
pub fn make_empty_page(page_id: &str, name: &str) -> Tv {
    let mut objects = Tv::Map(vec![]);
    objects.set_any(Tv::uuid(ZERO_UUID), make_root_frame());
    Tv::obj(vec![
        ("id", Tv::uuid(page_id)),
        ("name", Tv::s(name)),
        ("objects", objects),
    ])
}

/// `ctf/make-file-data`
pub fn make_file_data(file_id: &str, page_id: &str) -> Tv {
    let mut pages_index = Tv::Map(vec![]);
    pages_index.set_any(Tv::uuid(page_id), make_empty_page(page_id, "Page 1"));
    Tv::obj(vec![
        ("id", Tv::uuid(file_id)),
        ("pages", Tv::arr(vec![Tv::uuid(page_id)])),
        ("pages-index", pages_index),
        (
            "options",
            Tv::obj(vec![
                ("components-v2", Tv::Bool(true)),
                ("base-font-size", Tv::s("16px")),
            ]),
        ),
    ])
}

/// `ctf/make-file` (as returned by `bfc/get-file` after insert).
pub fn make_file(
    id: &str,
    project_id: &str,
    team_id: &str,
    name: &str,
    now: i64,
    features: Tv,
) -> Tv {
    let page_id = new_uuid();
    Tv::obj(vec![
        ("id", Tv::uuid(id)),
        ("project-id", Tv::uuid(project_id)),
        ("team-id", Tv::uuid(team_id)),
        ("name", Tv::s(name)),
        ("revn", Tv::Int(0)),
        ("vern", Tv::Int(0)),
        ("is-shared", Tv::Bool(false)),
        ("version", Tv::Int(FILE_VERSION)),
        ("features", features),
        ("migrations", migrations_set()),
        ("data", make_file_data(id, &page_id)),
        ("created-at", Tv::inst(now)),
        ("modified-at", Tv::inst(now)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_page_has_root_frame() {
        let page = make_empty_page("11111111-1111-4111-8111-111111111111", "Page 1");
        let objects = page.get("objects").unwrap();
        let root = objects.get_any(&Tv::uuid(ZERO_UUID)).unwrap();
        assert_eq!(root.get("type").unwrap().as_str(), Some("frame"));
        assert_eq!(root.get("name").unwrap().as_str(), Some("Root Frame"));
        assert_eq!(root.get("parent-id").unwrap(), &Tv::uuid(ZERO_UUID));
        assert_eq!(root.get("width").unwrap().as_f64(), Some(0.01));
        assert_eq!(root.get("proportion").unwrap().as_f64(), Some(1.0));
    }

    #[test]
    fn file_data_roundtrips_through_transit() {
        let data = make_file_data("22222222-2222-4222-8222-222222222222", "11111111-1111-4111-8111-111111111111");
        let encoded = crate::backend::transit::encode_str(&data);
        let again = crate::backend::transit::decode_str(&encoded).unwrap();
        assert_eq!(data, again);
    }
}
