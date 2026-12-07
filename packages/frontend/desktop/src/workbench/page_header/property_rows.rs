//! Rows of the workspace properties table in the order and visibility of
//! `modules/workspace-property` and `WorkspacePropertyTypes` in JS `0.27.5`.

use affine_store::{directory::DocId, workspace_db::DocCustomPropertyInfoRow};
use blocksuite_editor::block_flow::civil_from_days;
use ui_tokens::icons::{self, IconDef};

use crate::{
    doc_store::{CustomPropertyRowsCache, DesktopDocStore},
    state::parse_day,
    views_extra::normalize_timestamp,
};

const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Debug, Hash, PartialEq)]
pub(super) enum RowValue {
    Tags,
    DocMode,
    Journal(Option<String>),
    Template(bool),
    Text(String),
    PageWidth,
    Checkbox(bool),
    /// A custom text, number, or date value, which the properties sidebar edits.
    Custom(String),
}

pub(super) struct PropertyRow {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) icon: IconDef,
    pub(super) value: RowValue,
    pub(super) hidden: bool,
}

/// `(id, label, icon, index, always hidden by default)` of `BUILT_IN_CUSTOM_PROPERTY_TYPE`.
/// The desktop store has no data for `createdBy` and `edgelessTheme`.
const BUILTINS: [(&str, &str, IconDef, &str, bool); 7] = [
    ("tags", "Tags", icons::TAG, "a0000001", false),
    ("docPrimaryMode", "Doc mode", icons::FILE, "a0000002", true),
    ("journal", "Journal", icons::TODAY, "a0000003", true),
    ("template", "Template", icons::TEMPLATE, "a00000031", true),
    ("createdAt", "Created", icons::HISTORY, "a0000004", false),
    ("updatedAt", "Updated", icons::DATE_TIME, "a0000005", false),
    (
        "pageWidth",
        "Page width",
        icons::PAGE_WIDTH,
        "a0000008",
        true,
    ),
];

/// `today` is the local calendar day. `offset_minutes` gives the minutes that the local time
/// zone runs ahead of UTC at a time.
pub(super) fn property_rows(
    store: &DesktopDocStore,
    cache: &mut CustomPropertyRowsCache,
    doc_id: &str,
    today: &str,
    offset_minutes: &dyn Fn(i64) -> i32,
) -> (Vec<PropertyRow>, bool) {
    let (definitions, settled) = cache.resolve(store, doc_id);
    let Some(entry) = store.get_doc(doc_id) else {
        return (Vec::new(), settled);
    };
    let meta = &entry.meta;
    let created = DocId::new(doc_id)
        .ok()
        .and_then(|id| store.directory.get_doc(&id).ok().flatten())
        .and_then(|entry| normalize_timestamp(entry.create_date_ms));
    let date = |ms: Option<i64>| {
        RowValue::Text(ms.map_or_else(String::new, |ms| relative_date(ms, today, offset_minutes)))
    };
    let mut rows: Vec<(String, PropertyRow)> = BUILTINS
        .into_iter()
        .filter_map(|(id, label, icon, index, hidden)| {
            let stored = definitions
                .iter()
                .map(|(row, _)| row)
                .find(|row| row.id == id);
            if stored.is_some_and(|row| row.is_deleted == Some(true)) {
                return None;
            }
            let value = match id {
                "tags" => RowValue::Tags,
                "docPrimaryMode" => RowValue::DocMode,
                "journal" => RowValue::Journal(meta.journal_date.clone()),
                "template" => RowValue::Template(store.doc_is_template(doc_id)),
                "createdAt" => date(created),
                "updatedAt" => date(normalize_timestamp(meta.updated_at_ms)),
                _ => RowValue::PageWidth,
            };
            let empty = match &value {
                RowValue::Tags => meta.tags.is_empty(),
                RowValue::Text(text) => text.is_empty(),
                _ => false,
            };
            Some((
                stored.map_or_else(
                    || index.to_owned(),
                    |row| row.index.clone().unwrap_or_default(),
                ),
                PropertyRow {
                    id: id.to_owned(),
                    label: stored.map_or(label, |row| name_or(row, label)).to_owned(),
                    icon,
                    value,
                    hidden: stored.map_or(hidden, |row| is_hidden(row, empty)),
                },
            ))
        })
        .collect();
    rows.extend(definitions.iter().filter_map(|(row, value)| {
        if row.is_deleted == Some(true) {
            return None;
        }
        let (label, icon) = match row.property_type.as_str() {
            "text" => ("Text", icons::TEXT),
            "number" => ("Number", icons::NUMBER),
            "checkbox" => ("Checkbox", icons::CHECKBOX_CHECKED_LINEAR),
            "date" => ("Date", icons::DATE_TIME),
            _ => return None,
        };
        let checkbox = row.property_type == "checkbox";
        Some((
            row.index.clone().unwrap_or_default(),
            PropertyRow {
                id: row.id.clone(),
                label: name_or(row, label).to_owned(),
                icon,
                value: if checkbox {
                    RowValue::Checkbox(value == "true")
                } else {
                    RowValue::Custom(value.clone())
                },
                hidden: is_hidden(row, !checkbox && value.is_empty()),
            },
        ))
    }));
    rows.sort_by(|(a_index, a), (b_index, b)| (a_index, &a.id).cmp(&(b_index, &b.id)));
    (rows.into_iter().map(|(_, row)| row).collect(), settled)
}

fn name_or<'a>(row: &'a DocCustomPropertyInfoRow, label: &'a str) -> &'a str {
    row.name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(label)
}

fn is_hidden(row: &DocCustomPropertyInfoRow, empty: bool) -> bool {
    match row.show.as_deref() {
        Some("always-hide") => true,
        Some("hide-when-empty") => empty,
        _ => false,
    }
}

/// `i18nTime` with `relative: { max: [1, 'day'], accuracy: 'day' }` and `absolute: { accuracy:
/// 'day' }`: `today` on the local calendar day of `today`, else the local day as `Nov 24, 2026`.
fn relative_date(ms: i64, today: &str, offset_minutes: &dyn Fn(i64) -> i32) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let day = (ms + i64::from(offset_minutes(ms)) * 60_000).div_euclid(DAY_MS);
    if parse_day(today) == Some(day) {
        return "today".into();
    }
    let (year, month, day) = civil_from_days(day);
    let month = MONTHS[(month.clamp(1, 12) - 1) as usize];
    format!("{month} {day}, {year}")
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::DesktopAppState;

    const DOC: &str = "doc-arch";

    fn rows(store: &DesktopDocStore) -> Vec<(String, bool)> {
        let mut cache = CustomPropertyRowsCache::default();
        property_rows(store, &mut cache, DOC, "2026-12-07", &|_| 0)
            .0
            .into_iter()
            .map(|row| (row.id, row.hidden))
            .collect()
    }

    #[test]
    fn builtin_rows_follow_the_web_order_and_visibility_and_custom_rows_follow_them() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-07");
        let defaults = [
            ("tags", false),
            ("docPrimaryMode", true),
            ("journal", true),
            ("template", true),
            ("createdAt", false),
            ("updatedAt", false),
            ("pageWidth", true),
        ]
        .map(|(id, hidden)| (id.to_owned(), hidden));
        let custom = store.workspace_custom_properties().len();
        let before = rows(&mut store);
        assert_eq!(before.len(), defaults.len() + custom);
        let builtin: Vec<_> = before
            .iter()
            .filter(|(id, _)| defaults.iter().any(|(known, _)| known == id))
            .cloned()
            .collect();
        assert_eq!(builtin, defaults);

        let id = store
            .create_custom_property(DOC, "Reviewed", "checkbox")
            .expect("create property");
        assert_eq!(rows(&mut store).last(), Some(&(id.clone(), false)));
        assert!(store.edit_custom_property(DOC, &id, None, Some("always-hide"), false));
        assert_eq!(rows(&mut store).last(), Some(&(id, true)));
    }

    const TOKYO: i32 = 9 * 60;

    /// UTC milliseconds of the local `YYYY-MM-DDTHH:MM` in a zone `zone` minutes ahead of UTC.
    fn local_ms(local: &str, zone: i32) -> i64 {
        let (date, time) = local.split_once('T').expect("date and time");
        let (hour, minute) = time.split_once(':').expect("hour and minute");
        let minutes =
            hour.parse::<i64>().expect("hour") * 60 + minute.parse::<i64>().expect("minute");
        parse_day(date).expect("valid day") * DAY_MS + (minutes - i64::from(zone)) * 60_000
    }

    #[test]
    fn dates_split_on_the_local_day_and_only_today_is_relative() {
        const NEW_YORK: i32 = -5 * 60;
        // `dayjs` in the zone of the row, with now at 2026-12-07 12:00 local time.
        for (zone, local, expected) in [
            (TOKYO, "2026-12-07T00:30", "today"),
            (TOKYO, "2026-12-07T14:00", "today"),
            (TOKYO, "2026-12-06T12:00", "Dec 6, 2026"),
            (TOKYO, "2026-12-06T23:59", "Dec 6, 2026"),
            (TOKYO, "2026-12-08T12:00", "Dec 8, 2026"),
            (TOKYO, "2026-11-24T00:30", "Nov 24, 2026"),
            (NEW_YORK, "2026-12-07T23:30", "today"),
            (NEW_YORK, "2026-12-06T23:30", "Dec 6, 2026"),
            (0, "2026-12-07T00:00", "today"),
            (0, "2026-12-06T23:59", "Dec 6, 2026"),
        ] {
            assert_eq!(
                relative_date(local_ms(local, zone), "2026-12-07", &|_| zone),
                expected,
                "{local} at {zone}"
            );
        }
        assert_eq!(relative_date(0, "invalid", &|_| 0), "Jan 1, 1970");
    }

    #[test]
    fn a_clock_past_local_midnight_moves_today_for_the_dates() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
        let tokyo: &dyn Fn(i64) -> i32 = &|_| TOKYO;
        assert!(!state.follow_local_date(local_ms("2026-12-07T23:50", TOKYO), tokyo));
        assert!(state.follow_local_date(local_ms("2026-12-08T00:10", TOKYO), tokyo));
        assert_eq!(state.today_date, "2026-12-08");
        for (local, expected) in [
            ("2026-12-08T00:05", "today"),
            ("2026-12-07T20:00", "Dec 7, 2026"),
        ] {
            let ms = local_ms(local, TOKYO);
            assert_eq!(
                relative_date(ms, &state.today_date, tokyo),
                expected,
                "{local}"
            );
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn property_rows_does_not_block_when_writer_locks_the_session_directory() {
        use std::{
            sync::{Arc, Mutex, mpsc},
            thread,
            time::Duration,
        };

        use affine_client::WorkspaceSession;

        use crate::doc_store::SessionWriter;

        const NOW: i64 = 1_764_301_000;
        let (mut state, sessions) =
            DesktopAppState::open_local(&Default::default(), ThemeMode::Light, "2026-12-07", NOW)
                .expect("workspace");
        let store = &mut state.store;
        let workspace = store.active_workspace().id.clone();
        let (_, session) = sessions
            .into_iter()
            .find(|(id, _)| id == &workspace)
            .expect("active session");
        let directory = session.directory().shared_directory();
        store.bind_writer(SessionWriter::new(
            workspace,
            Arc::new(Mutex::new(session)),
            Default::default(),
            NOW,
        ));
        let id = store
            .create_custom_property(DOC, "Estimate", "number")
            .expect("property");
        assert!(store.set_custom_property_value(DOC, &id, "7"));

        let mut cache = CustomPropertyRowsCache::default();
        let (initial, settled) = property_rows(store, &mut cache, DOC, "2026-12-07", &|_| 0);
        assert!(settled);
        assert!(
            initial
                .iter()
                .any(|row| row.id == id && row.value == RowValue::Custom("7".into()))
        );

        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let writer_id = id.clone();
        let writer = thread::spawn(move || {
            let mut guard = directory.lock().expect("directory");
            locked_tx.send(()).expect("locked");
            let _ = release_rx.recv_timeout(Duration::from_millis(80));
            WorkspaceSession::set_custom_property_value_in(guard.db_mut(), DOC, &writer_id, "42")
                .expect("update")
                .expect("changed");
        });

        locked_rx.recv().expect("writer locked");
        let start = ui::clock_now();
        let (cached, settled) = property_rows(store, &mut cache, DOC, "2026-12-07", &|_| 0);
        let elapsed = start.elapsed();
        let _ = release_tx.send(());
        writer.join().expect("writer join");

        assert!(elapsed < Duration::from_millis(5), "{elapsed:?}");
        assert!(!settled);
        assert!(
            cached
                .iter()
                .any(|row| row.id == id && row.value == RowValue::Custom("7".into()))
        );

        let (updated, settled) = property_rows(store, &mut cache, DOC, "2026-12-07", &|_| 0);
        assert!(settled);
        assert!(
            updated
                .iter()
                .any(|row| row.id == id && row.value == RowValue::Custom("42".into()))
        );
    }
}
