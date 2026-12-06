// No console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod account;
mod autostart;
mod details;
mod edit_window;
mod editor;
mod instance;
mod minical;
mod month;
mod notify;
mod tray;
mod view;
mod week;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use chrono::{Datelike, Duration, Local, Months, NaiveDate, NaiveDateTime, Timelike};
use edit_window::{OnSave, People, Target};
use editor::Form;
use kcalendar_core::api::InfomaniakApi;
use kcalendar_core::model::Calendar;
use kcalendar_core::model::When;
use kcalendar_core::recur;
use kcalendar_core::reminders;
use kcalendar_core::secrets::Secrets;
use kcalendar_core::store::{PushRequest, Store, StoredEvent};
use kcalendar_core::sync::{SyncEngine, SyncStatus};
use kcalendar_core::{config, APP_NAME, VERSION};
use slint::{Color, ModelRc, SharedString, VecModel};
use view::{first_of_month, Nav, View};
use week::monday_of;

slint::include_modules!();

struct State {
    store: Arc<Store>,
    nav: Nav,
    /// The month the mini calendar shows (any day in it); follows `nav` unless paged on its own.
    mini_month: NaiveDate,
    /// What the boxes show, by the `occ` index Slint gets: (local_id, occurrence).
    shown: Vec<(i64, When)>,
    /// The occurrence whose details card is open.
    selected: Option<(i64, When)>,
}

fn color_of((r, g, b): (u8, u8, u8)) -> Color {
    Color::from_rgb_u8(r, g, b)
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

/// The mini calendar's days, for the month it shows. UI thread only.
fn refresh_mini(ui: &AppWindow, state: &State) {
    let (first, n) = match state.nav.view {
        // the month itself, not the neighbouring days the grid also shows
        View::Month => {
            let first = first_of_month(state.nav.anchor);
            (first, (first + Months::new(1) - first).num_days() as usize)
        }
        _ => state.nav.range(),
    };
    let m = minical::month(state.mini_month, Local::now().date_naive(), first, n);
    ui.set_mini_title(m.title.into());
    ui.set_mini_weeks(model(m.weeks.iter().map(|&w| w as i32).collect()));
    ui.set_mini_days(model(
        m.days
            .iter()
            .map(|d| MiniDay {
                number: d.date.day().to_string().into(),
                in_month: d.in_month,
                today: d.today,
                selected: d.selected,
            })
            .collect(),
    ));
}

/// Fill the window from the store. UI thread only.
fn refresh(ui: &AppWindow, state: &mut State) {
    let (first, ndays) = state.nav.range();
    let today = Local::now().date_naive();
    let (events, cals) = match (state.store.events(), state.store.calendars()) {
        (Ok(e), Ok(c)) => (e, c),
        (Err(e), _) | (_, Err(e)) => {
            log::error!("cannot read the store: {e:#}");
            (vec![], vec![])
        }
    };
    state.shown.clear();
    let shown = &mut state.shown;
    let mut index = |id: i64, occ: When| {
        shown.push((id, occ));
        shown.len() as i32 - 1
    };

    if state.nav.view == View::Month {
        let chips = month::layout(&events, &cals, first, ndays);
        let mut counts = vec![0; ndays];
        for c in &chips {
            counts[c.cell] = c.count;
        }
        let cells: Vec<MonthCell> = (0..ndays)
            .map(|i| {
                let d = first + Duration::days(i as i64);
                MonthCell {
                    number: d.day().to_string().into(),
                    in_month: state.nav.in_focus_month(d),
                    today: d == today,
                    weekend: d.weekday().number_from_monday() >= 6,
                    count: counts[i] as i32,
                }
            })
            .collect();
        let chips: Vec<MonthChip> = chips
            .into_iter()
            .map(|c| MonthChip {
                occ: index(c.local_id, c.occurrence),
                cell: c.cell as i32,
                index: c.index as i32,
                count: c.count as i32,
                title: c.title.into(),
                time: c.time.into(),
                long: c.long,
                color: color_of(c.color),
                text_color: color_of(week::text_on(c.color)),
                dirty: c.dirty,
            })
            .collect();
        ui.set_month_cells(model(cells));
        ui.set_month_chips(model(chips));
    } else {
        let days: Vec<DayHeader> = (0..ndays)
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
        let (timed, allday) = week::layout(&events, &cals, first, ndays);
        let rows = allday.iter().map(|a| a.row + 1).max().unwrap_or(0);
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
        ui.set_now_day(if (0..ndays as i64).contains(&offset) {
            offset as i32
        } else {
            -1
        });
        ui.set_now_h(now.hour() as f32 + now.minute() as f32 / 60.0);
        ui.set_days(model(days));
        ui.set_events(model(timed));
        ui.set_all_day(model(allday));
        ui.set_all_day_rows(rows as i32);
    }
    ui.set_view(state.nav.view.index());
    ui.set_range_title(state.nav.title().into());
    refresh_mini(ui, state);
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
        notify_label: d.notify_label.into(),
    }
}

/// Delete from the details card: the whole event, or (`this_and_later`) the series from `occ` on,
/// by ending its rule the day before; `notify` tells the participants. Local only; the sync engine
/// pushes it.
fn delete(store: &Store, id: i64, occ: &When, this_and_later: bool, notify: bool) -> Result<()> {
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
            let req = PushRequest {
                notify,
                kmeet: None,
            };
            store.save_local_with(Some(id), &ev, &req)?;
        }
        None => store.delete_local_with(id, notify)?,
    }
    Ok(())
}

fn status_text(s: &SyncStatus) -> String {
    match s {
        SyncStatus::Syncing => "Syncing…".into(),
        SyncStatus::Synced(at, notes) => std::iter::once(format!("Synced {}", at.format("%H:%M")))
            .chain(notes.iter().cloned())
            .collect::<Vec<_>>()
            .join(" · "),
        SyncStatus::Offline(why) => format!("Offline – changes are kept and sent later ({why})"),
        SyncStatus::AuthFailed => "The API token was refused – check it and its scopes".into(),
        SyncStatus::Error(e) => format!("Sync error: {e}"),
    }
}

const NOT_CONNECTED: &str =
    "kCalendar is not connected to your Infomaniak account yet. Connect it with an API token.";
const REFUSED: &str =
    "Infomaniak refused the API token. It may have expired or lack a scope: connect with a new one.";

/// Starts the sync thread. It reports through upgrade_in_event_loop, so the UI is only touched on
/// its own thread.
fn start_sync(ui: &AppWindow, store: Arc<Store>, api: InfomaniakApi) -> SyncEngine {
    let weak = ui.as_weak();
    SyncEngine::spawn(store, api, move |status| {
        let text = status_text(&status);
        let done = !matches!(status, SyncStatus::Syncing);
        let refused = matches!(status, SyncStatus::AuthFailed);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_status(SharedString::from(text));
            if refused {
                ui.set_banner(REFUSED.into());
            } else if done {
                ui.set_banner("".into());
            }
            if done {
                ui.invoke_data_changed();
            }
        });
    })
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info,zbus=warn,tracing=warn"),
    )
    .init();
    if std::env::args().any(|a| a == "--version") {
        println!("{APP_NAME} {VERSION}");
        return Ok(());
    }

    // started at login: no window until asked for one
    let background = std::env::args().any(|a| a == autostart::BACKGROUND_ARG);

    let paths = config::Paths::new()?;
    // one kCalendar per data folder: a second start shows the first one's window and ends
    let Some(first) = instance::claim(&paths.data) else {
        return Ok(());
    };
    let store = Arc::new(Store::open(&paths.database())?);
    log::info!("data in {}", paths.data.display());

    let ui = AppWindow::new()?;
    let state = Rc::new(RefCell::new(State {
        store: store.clone(),
        nav: Nav {
            view: View::Week,
            anchor: Local::now().date_naive(),
        },
        mini_month: Local::now().date_naive(),
        shown: Vec::new(),
        selected: None,
    }));
    refresh(&ui, &mut state.borrow_mut());

    // The sync engine runs while there is a token; the account window can start, switch or stop it.
    let api_base = config::api_base();
    let secrets = Arc::new(Secrets::for_api(&api_base, &paths.config, &paths.data));
    let engine: Rc<RefCell<Option<SyncEngine>>> = Rc::new(RefCell::new(None));
    let use_token: Rc<dyn Fn()> = {
        let (weak, store, engine, secrets, base) = (
            ui.as_weak(),
            store.clone(),
            engine.clone(),
            secrets.clone(),
            api_base.clone(),
        );
        Rc::new(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut slot = engine.borrow_mut();
            match secrets.token() {
                Some(token) => {
                    ui.set_banner("".into());
                    let api = InfomaniakApi::new(base.as_str(), token);
                    match slot.as_ref() {
                        Some(running) => running.set_api(api),
                        None => *slot = Some(start_sync(&ui, store.clone(), api)),
                    }
                }
                None => {
                    *slot = None;
                    ui.set_banner(NOT_CONNECTED.into());
                    ui.set_status("Not connected – showing what is on this computer.".into());
                }
            }
        })
    };
    use_token();
    let account = account::Account::new(secrets.clone(), api_base, use_token.clone());
    ui.on_account({
        let account = account.clone();
        move || {
            if let Err(e) = account.open() {
                log::error!("cannot open the account window: {e:#}");
            }
        }
    });
    if engine.borrow().is_none() && !background {
        ui.invoke_account();
    }

    // change what is shown, then redraw; the mini calendar follows the main view
    let navigate = |change: fn(&mut Nav, i32), arg: i32| {
        let (weak, state) = (ui.as_weak(), state.clone());
        move || {
            let mut s = state.borrow_mut();
            change(&mut s.nav, arg);
            s.mini_month = s.nav.anchor;
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &mut s);
            }
        }
    };
    ui.on_previous(navigate(Nav::step, -1));
    ui.on_next(navigate(Nav::step, 1));
    ui.on_today(navigate(|n, _| n.anchor = Local::now().date_naive(), 0));
    ui.on_set_view({
        let (weak, state) = (ui.as_weak(), state.clone());
        move |v| {
            let mut s = state.borrow_mut();
            s.nav.view = View::from_index(v);
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &mut s);
            }
        }
    });
    ui.on_data_changed({
        let (weak, state) = (ui.as_weak(), state.clone());
        move || {
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &mut state.borrow_mut());
            }
        }
    });

    // mini calendar: page its months on its own; a picked day becomes the main view's date
    let mini_page = |months: i32| {
        let (weak, state) = (ui.as_weak(), state.clone());
        move || {
            let mut s = state.borrow_mut();
            let mut paged = Nav {
                view: View::Month,
                anchor: s.mini_month,
            };
            paged.step(months);
            s.mini_month = paged.anchor;
            if let Some(ui) = weak.upgrade() {
                refresh_mini(&ui, &s);
            }
        }
    };
    ui.on_mini_prev(mini_page(-1));
    ui.on_mini_next(mini_page(1));
    ui.on_mini_picked({
        let (weak, state) = (ui.as_weak(), state.clone());
        move |i| {
            let mut s = state.borrow_mut();
            let first = monday_of(first_of_month(s.mini_month));
            s.nav.anchor = first + Duration::days(i as i64);
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &mut s);
            }
        }
    });
    // month view: a day number or "+n more" opens that day
    ui.on_show_day({
        let (weak, state) = (ui.as_weak(), state.clone());
        move |i| {
            let mut s = state.borrow_mut();
            let (first, _) = s.nav.range();
            s.nav = Nav {
                view: View::Day,
                anchor: first + Duration::days(i as i64),
            };
            s.mini_month = s.nav.anchor;
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &mut s);
            }
        }
    });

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
        move |this_and_later, notify| {
            let mut s = state.borrow_mut();
            let Some((id, occ)) = s.selected.take() else {
                return;
            };
            if let Err(e) = delete(&s.store, id, &occ, this_and_later, notify) {
                log::error!("cannot delete event {id}: {e:#}");
                return;
            }
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &mut s);
            }
            if let Some(engine) = engine.borrow().as_ref() {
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
            if let Some(engine) = engine.borrow().as_ref() {
                engine.request();
            }
        })
    };
    let on_save: OnSave = {
        let (store, changed) = (store.clone(), changed.clone());
        Rc::new(move |id, ev, req| {
            store.save_local_with(id, ev, req)?;
            changed();
            Ok(())
        })
    };
    // the address book and the account, for the editor's participants
    let people = {
        let store = store.clone();
        Rc::new(move || People {
            contacts: store.contacts().unwrap_or_default(),
            me: store.profile().ok().flatten(),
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
        let (weak, editors, on_save, writable, people) = (
            ui.as_weak(),
            editors.clone(),
            on_save.clone(),
            writable.clone(),
            people.clone(),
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
            if let Err(e) = editors.open(
                Form::new_at(start, cal.id),
                target,
                cals,
                people(),
                on_save.clone(),
            ) {
                log::error!("cannot open the editor: {e:#}");
            }
        })
    };
    ui.on_new_event({
        let (state, create) = (state.clone(), create.clone());
        move || {
            let nav = state.borrow().nav;
            // in a month view: inside that month
            let (first, n) = match nav.view {
                View::Month => {
                    let first = first_of_month(nav.anchor);
                    (first, (first + Months::new(1) - first).num_days() as usize)
                }
                _ => nav.range(),
            };
            create(editor::new_event_start(
                Local::now().naive_local(),
                first,
                n as i64,
            ));
        }
    });
    ui.on_create_at({
        let (state, create) = (state.clone(), create.clone());
        move |day, hour| {
            let (first, _) = state.borrow().nav.range();
            create(editor::slot_start(first, day as i64, hour));
        }
    });
    ui.on_create_on_cell({
        let (state, create) = (state.clone(), create.clone());
        move |cell| {
            let (first, _) = state.borrow().nav.range();
            create(editor::slot_start(first, cell as i64, 9.0));
        }
    });

    ui.on_edit_selected({
        let (state, editors, on_save, writable, people) = (
            state.clone(),
            editors.clone(),
            on_save.clone(),
            writable.clone(),
            people.clone(),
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
            if let Err(e) = editors.open(form, target, writable(), people(), on_save.clone()) {
                log::error!("cannot open the editor: {e:#}");
            }
        }
    });

    ui.on_sync_now(move || {
        if let Some(engine) = engine.borrow().as_ref() {
            engine.request();
        }
    });

    // a reminder's "Open": that day, in the window brought back
    ui.on_reveal_day({
        let (weak, state) = (ui.as_weak(), state.clone());
        move |y, m, d| {
            let Some(day) = NaiveDate::from_ymd_opt(y, m as u32, d as u32) else {
                return;
            };
            let Some(ui) = weak.upgrade() else { return };
            let mut s = state.borrow_mut();
            s.nav.anchor = day;
            s.mini_month = day;
            refresh(&ui, &mut s);
            let _ = ui.show();
        }
    });

    // reminders: a first look soon after the start, then every half minute
    let _ = store.prune_fired(Local::now().timestamp() - 14 * 24 * 3600);
    let check: Rc<dyn Fn()> = {
        let (weak, store) = (ui.as_weak(), store.clone());
        Rc::new(move || check_reminders(&store, &weak))
    };
    slint::Timer::single_shot(std::time::Duration::from_secs(3), {
        let check = check.clone();
        move || check()
    });
    let reminder_timer = slint::Timer::default();
    reminder_timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(30),
        move || check(),
    );

    // Tray, later starts and closing the window. kCalendar runs on with its window closed (for
    // reminders) where it can be found again: a tray icon, or on Linux by starting it again.
    // `tray` lives until main returns: dropping it removes the icon.
    let tray = tray::start(ui.as_weak(), tray_icon());
    let keep_running = tray.is_some() || cfg!(all(unix, not(target_os = "macos")));
    ui.on_tray_command({
        let weak = ui.as_weak();
        move |cmd| {
            let Some(ui) = weak.upgrade() else { return };
            match tray::Command::from_index(cmd) {
                Some(tray::Command::Open) => bring_up(&ui),
                Some(tray::Command::NewEvent) => {
                    bring_up(&ui);
                    ui.invoke_new_event();
                }
                Some(tray::Command::SyncNow) => ui.invoke_sync_now(),
                Some(tray::Command::Quit) => ui.invoke_quit(),
                None => {}
            }
        }
    });
    ui.on_quit(|| {
        let _ = slint::quit_event_loop();
    });
    if let Some(first) = first {
        let weak = ui.as_weak();
        instance::listen(first, move || {
            let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_tray_command(0));
        });
    }
    ui.window().on_close_requested(move || {
        if !keep_running {
            let _ = slint::quit_event_loop();
        }
        slint::CloseRequestResponse::HideWindow
    });

    if !background {
        ui.show()?;
    }
    slint::run_event_loop_until_quit()?;
    Ok(())
}

/// Shows the main window and brings it to the front.
fn bring_up(ui: &AppWindow) {
    use slint::winit_030::WinitWindowAccessor;
    if let Err(e) = ui.show() {
        log::error!("cannot show the window: {e}");
    }
    ui.window().with_winit_window(|w| {
        w.set_minimized(false);
        w.focus_window();
    });
}

/// The app icon in pixels for the tray, from the same SVG as the window icon.
fn tray_icon() -> Option<tray::Icon> {
    let img = slint::Image::load_from_svg_data(include_bytes!("../ui/kcalendar.svg")).ok()?;
    let Some(px) = img.to_rgba8() else {
        log::debug!("the app icon has no pixels for the tray");
        return None;
    };
    log::debug!("tray icon {}x{}", px.width(), px.height());
    Some(tray::Icon::from_rgba(
        px.width(),
        px.height(),
        px.as_bytes(),
    ))
}

/// Shows the reminders that are due and not shown yet.
fn check_reminders(store: &Store, ui: &slint::Weak<AppWindow>) {
    let events = match store.events() {
        Ok(e) => e,
        Err(e) => {
            log::error!("reminders: cannot read events: {e:#}");
            return;
        }
    };
    let now = chrono::Utc::now();
    // a database error counts as "shown": better a missed reminder than one every half minute
    let due = reminders::due(&events, now, &Local, |k| store.was_fired(k).unwrap_or(true));
    for d in due {
        if let Err(e) = store.set_fired(&d.key, now.timestamp()) {
            log::error!("reminders: {e:#}");
            continue;
        }
        notify::show(d, ui.clone());
    }
}
