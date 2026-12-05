// No console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod week;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use calendula_core::api::InfomaniakApi;
use calendula_core::store::Store;
use calendula_core::sync::{SyncEngine, SyncStatus};
use calendula_core::{config, APP_NAME, VERSION};
use chrono::{Datelike, Duration, Local, NaiveDate, Timelike};
use slint::{Color, ModelRc, SharedString, VecModel};

slint::include_modules!();

const NDAYS: usize = 7;

struct State {
    store: Arc<Store>,
    week_start: NaiveDate,
}

fn color((r, g, b): (u8, u8, u8)) -> Color {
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
fn refresh(ui: &AppWindow, state: &State) {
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

    let timed: Vec<EventBox> = timed
        .into_iter()
        .map(|b| EventBox {
            id: b.local_id as i32,
            day: b.day as i32,
            start_h: b.start_h,
            end_h: b.end_h,
            lane: b.lane as i32,
            lanes: b.lanes as i32,
            title: b.title.into(),
            subtitle: b.subtitle.into(),
            color: color(b.color),
            text_color: color(week::text_on(b.color)),
            dirty: b.dirty,
        })
        .collect();
    let allday: Vec<AllDayBox> = allday
        .into_iter()
        .map(|b| AllDayBox {
            id: b.local_id as i32,
            first_day: b.first_day as i32,
            span: b.span as i32,
            row: b.row as i32,
            title: b.title.into(),
            color: color(b.color),
            text_color: color(week::text_on(b.color)),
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
    }));
    refresh(&ui, &state.borrow());

    let nav = |delta: Option<i64>| {
        let (weak, state) = (ui.as_weak(), state.clone());
        move || {
            {
                let mut s = state.borrow_mut();
                s.week_start = match delta {
                    Some(d) => s.week_start + Duration::days(d),
                    None => week::monday_of(Local::now().date_naive()),
                };
            }
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &state.borrow());
            }
        }
    };
    ui.on_previous(nav(Some(-(NDAYS as i64))));
    ui.on_next(nav(Some(NDAYS as i64)));
    ui.on_today(nav(None));
    ui.on_data_changed(nav(Some(0)));
    ui.on_event_clicked(|id| log::info!("event {id} clicked (details popover: to do)"));

    // The sync thread reports through upgrade_in_event_loop, so the UI is only touched on its thread.
    let engine = match config::token() {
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
    };
    ui.on_sync_now(move || {
        if let Some(engine) = &engine {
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
