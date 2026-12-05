// No console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod details;
mod edit_window;
mod editor;
mod week;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use calendula_core::api::InfomaniakApi;
use calendula_core::model::Calendar;
use calendula_core::model::When;
use calendula_core::recur;
use calendula_core::store::{Store, StoredEvent};
use calendula_core::sync::{SyncEngine, SyncStatus};
use calendula_core::{config, APP_NAME, VERSION};
use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, Timelike};
use edit_window::{OnSave, Target};
use editor::Form;
use slint::{Color, ModelRc, SharedString, VecModel};

slint::include_modules!();

const NDAYS: usize = 7;

struct State {
    store: Arc<Store>,
    week_start: NaiveDate,
    /// What the boxes show, by the `occ` index Slint gets: (local_id, occurrence).
    shown: Vec<(i64, When)>,
    /// The occurrence whose details card is open.
    selected: Option<(i64, When)>,
}

fn color_of((r, g, b): (u8, u8, u8)) -> Color {
    Color::from_rgb_u8(r, g, b)
}

fn range_title(first: NaiveDate) -> String {
    let last = first + Duration::days(NDAYS as i64 - 1);
    let week = first.iso_week().week();
    if first.month() == last.month() {
        format!("{} {} · week {week}", first.format("%B"), first.year())
    } else if first.year() == last.year() {
        format!(
            "{} – {} {} · week {week}",
            first.format("%b"),
            last.format("%b"),
            last.year()
        )
    } else {
        format!(
            "{} {} – {} {} · week {week}",
            first.format("%b"),
            first.year(),
            last.format("%b"),
            last.year()
        )
    }
}

/// Fill the window from the store. UI thread only.
fn refresh(ui: &AppWindow, state: &mut State) {
    let first = state.week_start;
    let today = Local::now().date_naive();
    let days: Vec<DayHeader> = (0..NDAYS)
        .map(|i| {
            let d = first + Duration::days(i as i64);
            DayHeader {
                name: d.format("%a").to_string().into(),
                number: d.day().to_string().into(),
                today: d == today,
                weekend: d.weekday().number_from_monday() >= 6,
            }
        })
        .collect();

    let (events, cals) = match (state.store.events(), state.store.calendars()) {
        (Ok(e), Ok(c)) => (e, c),
        (Err(e), _) | (_, Err(e)) => {
            log::error!("cannot read the store: {e:#}");
            (vec![], vec![])
        }
    };
    let (timed, allday) = week::layout(&events, &cals, first, NDAYS);
    let rows = allday.iter().map(|a| a.row + 1).max().unwrap_or(0);

    state.shown.clear();
    let shown = &mut state.shown;
    let mut index = |id: i64, occ: When| {
        shown.push((id, occ));
        shown.len() as i32 - 1
    };
    let timed: Vec<EventBox> = timed
        .into_iter()
        .map(|b| EventBox {
            occ: index(b.local_id, b.occurrence),
            day: b.day as i32,
            start_h: b.start_h,
            end_h: b.end_h,
            lane: b.lane as i32,
            lanes: b.lanes as i32,
            title: b.title.into(),
            subtitle: b.subtitle.into(),
            color: color_of(b.color),
            text_color: color_of(week::text_on(b.color)),
            dirty: b.dirty,
        })
        .collect();
    let allday: Vec<AllDayBox> = allday
        .into_iter()
        .map(|b| AllDayBox {
            occ: index(b.local_id, b.occurrence),
            first_day: b.first_day as i32,
            span: b.span as i32,
            row: b.row as i32,
            title: b.title.into(),
            color: color_of(b.color),
            text_color: color_of(week::text_on(b.color)),
        })
        .collect();

    let now = Local::now().naive_local();
    let offset = (now.date() - first).num_days();
    ui.set_now_day(if (0..NDAYS as i64).contains(&offset) {
        offset as i32
    } else {
        -1
    });
    ui.set_now_h(now.hour() as f32 + now.minute() as f32 / 60.0);

    ui.set_range_title(range_title(first).into());
    ui.set_days(ModelRc::new(VecModel::from(days)));
    ui.set_events(ModelRc::new(VecModel::from(timed)));
    ui.set_all_day(ModelRc::new(VecModel::from(allday)));
    ui.set_all_day_rows(rows as i32);
}

/// The details card's data for one occurrence.
fn card(row: &StoredEvent, occ: &When, cals: &[Calendar]) -> Details {
    let color = cals
        .iter()
        .find(|c| c.id == row.event.calendar_id)
        .map(|c| week::parse_color(&c.color))
        .unwrap_or(week::FALLBACK_COLOR);
    let d = details::details(row, occ, cals, color);
    let people: Vec<Person> = d
        .people
        .into_iter()
        .map(|p| Person {
            symbol: p.symbol.into(),
            name: p.name.into(),
            note: p.note.into(),
        })
        .collect();
    Details {
        title: d.title.into(),
        color: color_of(d.color),
        when: d.when.into(),
        repeat: d.repeat.into(),
        calendar: d.calendar.into(),
        location: d.location.into(),
        meet_url: d.meet_url.into(),
        people: ModelRc::new(VecModel::from(people)),
        description: d.description.into(),
        status: d.status.into(),
        status_is_error: d.status_is_error,
        can_edit: d.can_edit,
        recurring: d.recurring,
        can_end_series_here: d.can_end_series_here,
    }
}

/// Delete from the details card: the whole event, or (`this_and_later`) the series from `occ` on,
/// by ending its rule the day before. Local only; the sync engine pushes it.
fn delete(store: &Store, id: i64, occ: &When, this_and_later: bool) -> Result<()> {
    let Some(row) = store.event(id)? else {
        return Ok(());
    };
    let cut = this_and_later
        .then(|| recur::end_before(&row.event, details::occurrence_day(occ)))
        .flatten();
    match cut {
        Some(rule) => {
            let mut ev = row.event;
            ev.rrule = Some(rule);
            store.save_local(Some(id), &ev)?;
        }
        None => store.delete_local(id)?,
    }
    Ok(())
}

fn status_text(s: &SyncStatus) -> String {
    match s {
        SyncStatus::Syncing => "Syncing…".into(),
        SyncStatus::Synced(at) => format!("Synced {}", at.format("%H:%M")),
        SyncStatus::Offline(why) => format!("Offline – changes are kept and sent later ({why})"),
        SyncStatus::AuthFailed => "The API token was refused – check it and its scopes".into(),
        SyncStatus::Error(e) => format!("Sync error: {e}"),
    }
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if std::env::args().any(|a| a == "--version") {
        println!("{APP_NAME} {VERSION}");
        return Ok(());
    }

    let paths = config::Paths::new()?;
    let store = Arc::new(Store::open(&paths.database())?);
    log::info!("data in {}", paths.data.display());

    let ui = AppWindow::new()?;
    let state = Rc::new(RefCell::new(State {
        store: store.clone(),
        week_start: week::monday_of(Local::now().date_naive()),
        shown: Vec::new(),
        selected: None,
    }));
    refresh(&ui, &mut state.borrow_mut());

    // The sync thread reports through upgrade_in_event_loop, so the UI is only touched on its thread.
    let engine: Rc<Option<SyncEngine>> = Rc::new(match config::token() {
        Some(token) => {
            let weak = ui.as_weak();
            let api = InfomaniakApi::new(config::api_base(), token);
            Some(SyncEngine::spawn(store.clone(), api, move |status| {
                let text = status_text(&status);
                let done = !matches!(status, SyncStatus::Syncing);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_status(SharedString::from(text));
                    if done {
                        ui.invoke_data_changed();
                    }
                });
            }))
        }
        None => {
            ui.set_status(
                "No API token – set CALENDULA_TOKEN (see README). Showing local data only.".into(),
            );
            None
        }
    });

    let nav = |delta: Option<i64>| {
        let (weak, state) = (ui.as_weak(), state.clone());
        move || {
            let mut s = state.borrow_mut();
            s.week_start = match delta {
                Some(d) => s.week_start + Duration::days(d),
                None => week::monday_of(Local::now().date_naive()),
            };
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &mut s);
            }
        }
    };
    ui.on_previous(nav(Some(-(NDAYS as i64))));
    ui.on_next(nav(Some(NDAYS as i64)));
    ui.on_today(nav(None));
    ui.on_data_changed(nav(Some(0)));

    ui.on_event_clicked({
        let (weak, state) = (ui.as_weak(), state.clone());
        move |occ| {
            let mut s = state.borrow_mut();
            s.selected = s.shown.get(occ as usize).cloned();
            let Some(ui) = weak.upgrade() else { return };
            let Some((id, when)) = s.selected.clone() else {
                return;
            };
            match (s.store.event(id), s.store.calendars()) {
                (Ok(Some(row)), Ok(cals)) => ui.set_details(card(&row, &when, &cals)),
                (Err(e), _) | (_, Err(e)) => log::error!("cannot read event {id}: {e:#}"),
                (Ok(None), _) => log::warn!("event {id} is gone"),
            }
        }
    });

    ui.on_join_meeting(|url| {
        if let Err(e) = open::that_detached(url.as_str()) {
            log::error!("cannot open {url}: {e}");
        }
    });

    ui.on_delete_occurrence({
        let (weak, state, engine) = (ui.as_weak(), state.clone(), engine.clone());
        move |this_and_later| {
            let mut s = state.borrow_mut();
            let Some((id, occ)) = s.selected.take() else {
                return;
            };
            if let Err(e) = delete(&s.store, id, &occ, this_and_later) {
                log::error!("cannot delete event {id}: {e:#}");
                return;
            }
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &mut s);
            }
            if let Some(engine) = engine.as_ref() {
                engine.request();
            }
        }
    });

    // after a local change: redraw from the store and have the engine push it
    let changed: Rc<dyn Fn()> = {
        let (weak, state, engine) = (ui.as_weak(), state.clone(), engine.clone());
        Rc::new(move || {
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &mut state.borrow_mut());
            }
            if let Some(engine) = engine.as_ref() {
                engine.request();
            }
        })
    };
    let on_save: OnSave = {
        let (store, changed) = (store.clone(), changed.clone());
        Rc::new(move |id, ev| {
            store.save_local(id, ev)?;
            changed();
            Ok(())
        })
    };
    let editors = edit_window::Slot::default();
    let writable = {
        let store = store.clone();
        Rc::new(move || -> Vec<Calendar> {
            store
                .calendars()
                .unwrap_or_default()
                .into_iter()
                .filter(|c| !c.read_only)
                .collect()
        })
    };

    let create: Rc<dyn Fn(NaiveDateTime)> = {
        let (weak, editors, on_save, writable) = (
            ui.as_weak(),
            editors.clone(),
            on_save.clone(),
            writable.clone(),
        );
        Rc::new(move |start| {
            let cals = writable();
            let Some(cal) = cals.iter().find(|c| c.is_default).or(cals.first()) else {
                if let Some(ui) = weak.upgrade() {
                    ui.set_status(
                        "No calendar to add events to yet – it comes with the first sync.".into(),
                    );
                }
                return;
            };
            let target = Target {
                id: None,
                orig: None,
                occurrence: None,
            };
            if let Err(e) = editors.open(Form::new_at(start, cal.id), target, cals, on_save.clone())
            {
                log::error!("cannot open the editor: {e:#}");
            }
        })
    };
    ui.on_new_event({
        let (state, create) = (state.clone(), create.clone());
        move || {
            let first = state.borrow().week_start;
            create(editor::new_event_start(
                Local::now().naive_local(),
                first,
                NDAYS as i64,
            ));
        }
    });
    ui.on_create_at({
        let (state, create) = (state.clone(), create.clone());
        move |day, hour| {
            let first = state.borrow().week_start;
            create(editor::slot_start(first, day as i64, hour));
        }
    });

    ui.on_edit_selected({
        let (state, editors, on_save, writable) = (
            state.clone(),
            editors.clone(),
            on_save.clone(),
            writable.clone(),
        );
        move || {
            let Some((id, occ)) = state.borrow().selected.clone() else {
                return;
            };
            let row = match state.borrow().store.event(id) {
                Ok(Some(row)) => row,
                Ok(None) => return,
                Err(e) => {
                    log::error!("cannot read event {id}: {e:#}");
                    return;
                }
            };
            let form = Form::from_event(&row.event, Some(&occ), &Local);
            let target = Target {
                id: Some(id),
                occurrence: row.event.is_recurring().then_some(occ),
                orig: Some(row.event),
            };
            if let Err(e) = editors.open(form, target, writable(), on_save.clone()) {
                log::error!("cannot open the editor: {e:#}");
            }
        }
    });

    ui.on_sync_now(move || {
        if let Some(engine) = engine.as_ref() {
            engine.request();
        }
    });

    ui.run()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        assert_eq!(range_title(d(12, 7)), "December 2026 · week 50");
        assert_eq!(range_title(d(11, 30)), "Nov – Dec 2026 · week 49");
    }
}
