// No console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod account;
mod autostart;
mod details;
mod drag;
mod edit_window;
mod editor;
mod instance;
mod minical;
mod month;
mod notify;
mod settings_window;
mod task_window;
mod tasks;
mod tray;
mod update;
mod view;
mod week;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use chrono::{Datelike, Duration, Local, Months, NaiveDate, NaiveDateTime, Timelike};
use edit_window::{Hooks, OnDelete, OnSave, OnSaveLater, OnSaveOne, People, Target};
use editor::Form;
use kcalendar_core::api::InfomaniakApi;
use kcalendar_core::model::Calendar;
use kcalendar_core::model::When;
use kcalendar_core::recur;
use kcalendar_core::reminders;
use kcalendar_core::secrets::Secrets;
use kcalendar_core::settings::Settings;
use kcalendar_core::store::{PushRequest, Store, StoredEvent};
use kcalendar_core::sync::{SyncEngine, SyncStatus};
use kcalendar_core::{config, APP_NAME, VERSION};
use slint::{Color, ModelRc, SharedString, VecModel};
use view::{first_of_month, Nav, View};
use week::monday_of;

slint::include_modules!();

struct State {
    store: Arc<Store>,
    /// The sync engine while there is a token (told about months browsed outside its window).
    engine: Rc<RefCell<Option<SyncEngine>>>,
    settings: Rc<RefCell<Settings>>,
    settings_file: std::path::PathBuf,
    /// The sidebar's calendars, in its order (ids).
    calendar_ids: Vec<i64>,
    nav: Nav,
    /// The month the mini calendar shows (any day in it); follows `nav` unless paged on its own.
    mini_month: NaiveDate,
    /// What the boxes show, by the `occ` index Slint gets: (local_id, occurrence).
    shown: Vec<(i64, When)>,
    /// The occurrence whose details card is open.
    selected: Option<(i64, When)>,
    /// A dragged event waiting for the answer to "move all?" / "tell the participants?".
    /// A drag waiting for the answer.
    pending_move: Option<PendingMove>,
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
    if let Ok(engine) = state.engine.try_borrow() {
        if let Some(engine) = engine.as_ref() {
            engine.request_range(first, first + Duration::days(ndays as i64));
        }
    }
    let today = Local::now().date_naive();
    let (mut events, cals) = match (state.store.events(), state.store.calendars()) {
        (Ok(e), Ok(c)) => (e, c),
        (Err(e), _) | (_, Err(e)) => {
            log::error!("cannot read the store: {e:#}");
            (vec![], vec![])
        }
    };
    let all_tasks = state.store.tasks().unwrap_or_else(|e| {
        log::error!("cannot read the tasks: {e:#}");
        vec![]
    });
    let shown_tasks = {
        let settings = state.settings.borrow();
        let shown = tasks::visible(
            &all_tasks,
            |c| settings.is_hidden(c),
            settings.show_done_tasks,
        );
        let done = all_tasks
            .iter()
            .filter(|t| t.task.done && !settings.is_hidden(t.task.calendar_id))
            .count();
        ui.set_task_rows(model(
            tasks::rows(&shown, &cals, today)
                .into_iter()
                .map(|r| TaskRow {
                    id: r.local_id as i32,
                    title: r.title.into(),
                    due: r.due.into(),
                    overdue: r.overdue,
                    done: r.done,
                    color: color_of(r.color),
                    editable: r.editable,
                    error: r.error,
                })
                .collect(),
        ));
        ui.set_show_done(settings.show_done_tasks);
        ui.set_done_count(done as i32);
        shown
    };
    {
        let settings = state.settings.borrow();
        events.retain(|e| !settings.is_hidden(e.event.calendar_id));
        ui.set_calendars(model(
            cals.iter()
                .map(|c| CalendarRow {
                    name: c.display_name().into(),
                    color: color_of(week::parse_color(&c.color)),
                    shown: !settings.is_hidden(c.id),
                })
                .collect(),
        ));
    }
    state.calendar_ids = cals.iter().map(|c| c.id).collect();
    state.shown.clear();
    let shown = &mut state.shown;
    let mut index = |id: i64, occ: When| {
        shown.push((id, occ));
        shown.len() as i32 - 1
    };

    if state.nav.view == View::Month {
        let chips = month::layout(&events, &shown_tasks, &cals, first, ndays);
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
                // a task: -1 - its id (the click opens the task window)
                occ: if c.task {
                    -1 - c.local_id as i32
                } else {
                    index(c.local_id, c.occurrence)
                },
                cell: c.cell as i32,
                index: c.index as i32,
                count: c.count as i32,
                title: c.title.into(),
                time: c.time.into(),
                long: c.long,
                color: color_of(c.color),
                dirty: c.dirty,
                error: c.error,
                editable: c.editable,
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
        let (timed, allday) = week::layout(&events, &shown_tasks, &cals, first, ndays);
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
                dirty: b.dirty,
                error: b.error,
                editable: b.editable,
            })
            .collect();
        let allday: Vec<AllDayBox> = allday
            .into_iter()
            .map(|b| AllDayBox {
                // a task: -1 - its id (the click opens the task window)
                occ: if b.task {
                    -1 - b.local_id as i32
                } else {
                    index(b.local_id, b.occurrence)
                },
                first_day: b.first_day as i32,
                span: b.span as i32,
                row: b.row as i32,
                title: b.title.into(),
                color: color_of(b.color),
                dirty: b.dirty,
                error: b.error,
                editable: b.editable,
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
    let color = week::event_color(&row.event, color);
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
        reminder: d.reminder.into(),
        location: d.location.into(),
        meet_url: d.meet_url.into(),
        people: ModelRc::new(VecModel::from(people)),
        description: d.description.into(),
        status: d.status.into(),
        status_is_error: d.status_is_error,
        can_edit: d.can_edit,
        can_discard: d.can_discard,
        recurring: d.recurring,
        can_end_series_here: d.can_end_series_here,
        notify_label: d.notify_label.into(),
    }
}

/// A drag waiting for the answer: the event moved as a whole, and for a series the dragged
/// occurrence moved alone (`one`) or with the later ones (`later`).
struct PendingMove {
    id: i64,
    all: kcalendar_core::model::Event,
    one: Option<kcalendar_core::model::OccurrenceOp>,
    later: Option<recur::Split>,
}

/// Which occurrences a move or a delete is for (the `int` of the questions; 0 is every one).
const THIS_AND_LATER: i32 = 1;
const ONLY_THIS: i32 = 2;

/// "This and later": the series ends before the occurrence, a new one (and the later occurrences'
/// own changes) starts there. Local only; the sync engine pushes it.
/// "This and later": the series `id` ends before the split, the new series is stored with `req`
/// (the old one with its `notify` only), the later exceptions are queued on it.
fn save_split(store: &Store, id: i64, split: &recur::Split, req: &PushRequest) -> Result<()> {
    let before = PushRequest {
        notify: req.notify,
        kmeet: None,
    };
    store.save_local_with(Some(id), &split.before, &before)?;
    let new_id = store.save_local_with(None, &split.after, req)?;
    for op in &split.after_ops {
        store.change_occurrence(new_id, op, false)?;
    }
    Ok(())
}

/// Delete from the details card: the whole event; the series from `occ` on (ending its rule the
/// day before); or only `occ`. `notify` tells the participants. Local only; the sync engine pushes
/// it.
fn delete(store: &Store, id: i64, occ: &When, which: i32, notify: bool) -> Result<()> {
    let Some(row) = store.event(id)? else {
        return Ok(());
    };
    if which == ONLY_THIS && row.event.is_recurring() {
        if let Some(op) = recur::only_this(&row.event, occ, None) {
            return store.change_occurrence(id, &op, notify);
        }
    }
    let cut = (which == THIS_AND_LATER)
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

const USAGE: &str = "\
kcalendar                 open the window
kcalendar --background    start hidden (reminders only), as at login
kcalendar --probe         write kcalendar-probe.json in your home folder: the API's answers,
                          anonymised, to diagnose a problem with your account
kcalendar --forget-token  remove the saved API token
kcalendar --version
";

/// `--probe`: the anonymised answers into ~/kcalendar-probe.json.
fn probe(base: &str, secrets: &Secrets) -> Result<()> {
    let Some(token) = secrets.token() else {
        println!("No token saved yet: open kCalendar and connect your account first.");
        return Ok(());
    };
    let api = InfomaniakApi::new(base, token);
    let out = kcalendar_core::probe::collect(&api);
    let home = directories::BaseDirs::new()
        .map(|d| d.home_dir().to_path_buf())
        .ok_or_else(|| anyhow::anyhow!("no home folder"))?;
    let path = home.join("kcalendar-probe.json");
    std::fs::write(&path, serde_json::to_string_pretty(&out)?)
        .map_err(|e| anyhow::anyhow!("cannot write {}: {e}", path.display()))?;
    println!(
        "Wrote {} (titles, names, places and e-mail addresses are replaced by <redacted>).",
        path.display()
    );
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

/// Started by "Update now" in the version before (`update.rs`).
pub const AFTER_UPDATE_ARG: &str = "--after-update";

fn main() -> Result<()> {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info,zbus=warn,tracing=warn"),
    )
    .init();
    let has = |flag: &str| std::env::args().skip(1).any(|a| a == flag);
    if has("--version") {
        println!("{APP_NAME} {VERSION}");
        return Ok(());
    }
    if has("--help") || has("-h") {
        print!("{USAGE}");
        return Ok(());
    }
    if has("--probe") || has("--forget-token") {
        let paths = config::Paths::new()?;
        let base = config::api_base();
        let secrets = Secrets::for_api(&base, &paths.config, &paths.data);
        if has("--forget-token") {
            secrets.forget();
            println!("The saved token is removed ({}).", secrets.place());
            return Ok(());
        }
        return probe(&base, &secrets);
    }

    // started at login: no window until asked for one
    let background = std::env::args().any(|a| a == autostart::BACKGROUND_ARG);

    let paths = config::Paths::new()?;
    if let Ok(exe) = std::env::current_exe() {
        kcalendar_core::selfupdate::clean_up(&exe);
    }
    if has(AFTER_UPDATE_ARG) {
        // started by the version before, which is quitting: let it go first
        instance::wait_until_free(&paths.data, std::time::Duration::from_secs(20));
    }
    // one kCalendar per data folder: a second start shows the first one's window and ends
    let Some(first) = instance::claim(&paths.data) else {
        return Ok(());
    };
    let store = Arc::new(Store::open(&paths.database())?);
    log::info!("data in {}", paths.data.display());

    let settings_file = Settings::file(&paths.config);
    let settings = Rc::new(RefCell::new(Settings::load(&settings_file)));
    let engine: Rc<RefCell<Option<SyncEngine>>> = Rc::new(RefCell::new(None));

    let ui = AppWindow::new()?;
    let state = Rc::new(RefCell::new(State {
        store: store.clone(),
        engine: engine.clone(),
        settings: settings.clone(),
        settings_file: settings_file.clone(),
        calendar_ids: Vec::new(),
        nav: Nav {
            view: View::from_name(&settings.borrow().view),
            anchor: Local::now().date_naive(),
        },
        mini_month: Local::now().date_naive(),
        shown: Vec::new(),
        selected: None,
        pending_move: None,
    }));
    refresh(&ui, &mut state.borrow_mut());

    // The sync engine runs while there is a token; the account window can start, switch or stop it.
    let api_base = config::api_base();
    let secrets = Arc::new(Secrets::for_api(&api_base, &paths.config, &paths.data));
    let use_token: Rc<dyn Fn()> = {
        let (weak, store, engine, secrets, base, settings) = (
            ui.as_weak(),
            store.clone(),
            engine.clone(),
            secrets.clone(),
            api_base.clone(),
            settings.clone(),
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
                        None => {
                            let started = start_sync(&ui, store.clone(), api);
                            started.set_interval(sync_interval(&settings.borrow()));
                            *slot = Some(started);
                        }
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
    let account =
        account::Account::new(secrets.clone(), store.clone(), api_base, use_token.clone());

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
    ui.on_today({
        let to_today = navigate(|n, _| n.anchor = Local::now().date_naive(), 0);
        let weak = ui.as_weak();
        move || {
            to_today();
            // the time grid scrolls to the current hour as well
            if let Some(ui) = weak.upgrade() {
                ui.set_scroll_now(ui.get_scroll_now() + 1);
            }
        }
    });
    ui.on_set_view({
        let (weak, state) = (ui.as_weak(), state.clone());
        move |v| {
            let mut s = state.borrow_mut();
            s.nav.view = View::from_index(v);
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &mut s);
            }
            // shown again at the next start
            let name = s.nav.view.name();
            if s.settings.borrow().view != name {
                let mut settings = s.settings.borrow_mut();
                settings.view = name.into();
                if let Err(e) = settings.save(&s.settings_file) {
                    log::warn!("view not saved: {e:#}");
                }
            }
        }
    });
    ui.on_calendar_toggled({
        let (weak, state) = (ui.as_weak(), state.clone());
        move |i, shown| {
            let mut s = state.borrow_mut();
            let Some(&id) = s.calendar_ids.get(i as usize) else {
                return;
            };
            {
                let mut settings = s.settings.borrow_mut();
                settings.set_hidden(id, !shown);
                if let Err(e) = settings.save(&s.settings_file) {
                    log::error!("cannot save the preferences: {e:#}");
                }
            }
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
        let Some(url) = kcalendar_core::model::meet_link(url.as_str()) else {
            log::warn!("not opened: not an https link");
            return;
        };
        if let Err(e) = open::that_detached(url) {
            log::error!("cannot open {url}: {e}");
        }
    });

    ui.on_delete_occurrence({
        let (weak, state, engine) = (ui.as_weak(), state.clone(), engine.clone());
        move |which, notify| {
            let mut s = state.borrow_mut();
            let Some((id, occ)) = s.selected.take() else {
                return;
            };
            if let Err(e) = delete(&s.store, id, &occ, which, notify) {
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
    let on_delete: OnDelete = {
        let (store, changed) = (store.clone(), changed.clone());
        Rc::new(move |id, notify| {
            store.delete_local_with(id, notify)?;
            changed();
            Ok(())
        })
    };
    let on_save_one: OnSaveOne = {
        let (store, changed) = (store.clone(), changed.clone());
        Rc::new(move |id, op, notify| {
            store.change_occurrence(id, op, notify)?;
            changed();
            Ok(())
        })
    };
    let on_save_later: OnSaveLater = {
        let (store, changed) = (store.clone(), changed.clone());
        Rc::new(move |id, split, req| {
            save_split(&store, id, split, req)?;
            changed();
            Ok(())
        })
    };
    let hooks = Rc::new(move || Hooks {
        on_save: on_save.clone(),
        on_save_one: on_save_one.clone(),
        on_save_later: on_save_later.clone(),
        on_delete: on_delete.clone(),
    });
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

    // a new event from `start` to `end` (None: the default length); `meeting`: with a kMeet room
    let create: Rc<dyn Fn(NaiveDateTime, Option<NaiveDateTime>, bool)> = {
        let (weak, editors, hooks, writable, people, store) = (
            ui.as_weak(),
            editors.clone(),
            hooks.clone(),
            writable.clone(),
            people.clone(),
            store.clone(),
        );
        Rc::new(move |start, end, meeting| {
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
            let mut form = Form::new_at(start, cal.id);
            // the account's default reminders (kSuite settings), as the web app does
            form.alarms = store.default_alarms().unwrap_or_else(|e| {
                log::error!("cannot read the default reminders: {e:#}");
                vec![]
            });
            if let Some(end) = end.filter(|e| *e > start) {
                form.end_date = end.date();
                form.end_time = editor::fmt_time(end.time());
            }
            form.kmeet = meeting;
            if let Err(e) = editors.open(form, target, cals, people(), hooks()) {
                log::error!("cannot open the editor: {e:#}");
            }
        })
    };
    let new_event = |meeting: bool| {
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
            create(
                editor::new_event_start(Local::now().naive_local(), first, n as i64),
                None,
                meeting,
            );
        }
    };
    ui.on_new_event(new_event(false));
    ui.on_new_meeting(new_event(true));

    // -- tasks --------------------------------------------------------------------------------
    let task_windows = task_window::TaskSlot::default();
    let on_save_task: task_window::OnSaveTask = {
        let (store, changed) = (store.clone(), changed.clone());
        Rc::new(move |id, t| {
            store.save_task_local(id, t)?;
            changed();
            Ok(())
        })
    };
    let on_delete_task: task_window::OnDeleteTask = {
        let (store, changed) = (store.clone(), changed.clone());
        Rc::new(move |id| {
            store.delete_task_local(id)?;
            changed();
            Ok(())
        })
    };
    ui.on_new_task({
        let (weak, task_windows, writable) = (ui.as_weak(), task_windows.clone(), writable.clone());
        let (on_save, on_delete) = (on_save_task.clone(), on_delete_task.clone());
        move || {
            let cals = writable();
            let Some(cal) = cals.iter().find(|c| c.is_default).or(cals.first()) else {
                if let Some(ui) = weak.upgrade() {
                    ui.set_status(
                        "No calendar to add tasks to yet – it comes with the first sync.".into(),
                    );
                }
                return;
            };
            let task = kcalendar_core::task::Task::new(cal.id);
            let opened =
                task_windows.open(None, task, cals, false, on_save.clone(), on_delete.clone());
            if let Err(e) = opened {
                log::error!("cannot open the task window: {e:#}");
            }
        }
    });
    ui.on_open_task({
        let (store, task_windows, writable) =
            (store.clone(), task_windows.clone(), writable.clone());
        let (on_save, on_delete) = (on_save_task.clone(), on_delete_task.clone());
        move |id| {
            let row = match store.task(id as i64) {
                Ok(Some(row)) => row,
                Ok(None) => return,
                Err(e) => {
                    log::error!("cannot read task {id}: {e:#}");
                    return;
                }
            };
            let mut cals = writable();
            let read_only = !cals.iter().any(|c| c.id == row.task.calendar_id);
            if read_only {
                // shown with its own calendar, not changed
                cals = store
                    .calendars()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|c| c.id == row.task.calendar_id)
                    .collect();
            }
            let opened = task_windows.open(
                Some(row.local_id),
                row.task,
                cals,
                read_only,
                on_save.clone(),
                on_delete.clone(),
            );
            if let Err(e) = opened {
                log::error!("cannot open the task window: {e:#}");
            }
        }
    });
    ui.on_task_toggled({
        let (store, changed) = (store.clone(), changed.clone());
        move |id, done| {
            let Ok(Some(row)) = store.task(id as i64) else {
                return;
            };
            let mut t = row.task;
            t.set_done(done);
            if let Err(e) = store.save_task_local(Some(row.local_id), &t) {
                log::error!("cannot save task {id}: {e:#}");
            }
            changed();
        }
    });
    ui.set_sidebar_shown(state.borrow().settings.borrow().sidebar);
    ui.on_sidebar_toggled({
        let state = state.clone();
        move |shown| {
            let s = state.borrow();
            let mut settings = s.settings.borrow_mut();
            settings.sidebar = shown;
            if let Err(e) = settings.save(&s.settings_file) {
                log::warn!("setting not saved: {e:#}");
            }
        }
    });
    ui.on_show_done_toggled({
        let (state, changed) = (state.clone(), changed.clone());
        move |show| {
            {
                let s = state.borrow();
                let mut settings = s.settings.borrow_mut();
                settings.show_done_tasks = show;
                if let Err(e) = settings.save(&s.settings_file) {
                    log::warn!("setting not saved: {e:#}");
                }
            }
            changed();
        }
    });
    ui.on_create_at({
        let (state, create) = (state.clone(), create.clone());
        move |day, hour| {
            let (first, _) = state.borrow().nav.range();
            create(editor::slot_start(first, day as i64, hour), None, false);
        }
    });
    ui.on_create_on_cell({
        let (state, create) = (state.clone(), create.clone());
        move |cell| {
            let (first, _) = state.borrow().nav.range();
            create(editor::slot_start(first, cell as i64, 9.0), None, false);
        }
    });

    ui.on_create_range({
        let (state, create) = (state.clone(), create.clone());
        move |day, a, b| {
            let (first, _) = state.borrow().nav.range();
            let at = |h: f32| {
                (first + Duration::days(day as i64)).and_time(chrono::NaiveTime::MIN)
                    + Duration::minutes((h * 60.0).round() as i64)
            };
            create(at(a), Some(at(b)), false);
        }
    });

    // a drag in a view: move or resize at once, or ask first (a series, participants)
    ui.on_move_event({
        let (weak, state, changed) = (ui.as_weak(), state.clone(), changed.clone());
        move |occ, days, start_min, end_min| {
            let Some(ui) = weak.upgrade() else { return };
            let mut s = state.borrow_mut();
            if occ < 0 {
                // a task's chip (-1 - its id): a new due day
                let id = (-1 - occ) as i64;
                match s.store.task(id) {
                    Ok(Some(row)) => {
                        if let Some(t) = tasks::moved(&row.task, days as i64) {
                            if let Err(e) = s.store.save_task_local(Some(id), &t) {
                                log::error!("cannot move task {id}: {e:#}");
                            }
                            drop(s);
                            changed();
                        }
                    }
                    Ok(None) => {}
                    Err(e) => log::error!("cannot read task {id}: {e:#}"),
                }
                return;
            }
            let Some((id, when)) = s.shown.get(occ as usize).cloned() else {
                return;
            };
            let row = match s.store.event(id) {
                Ok(Some(row)) => row,
                Ok(None) => return,
                Err(e) => {
                    log::error!("cannot read event {id}: {e:#}");
                    return;
                }
            };
            let Some(new) =
                drag::moved(&when, days as i64, start_min as i64, end_min as i64, &Local)
            else {
                return;
            };
            let ev = drag::apply(&row.event, &when, &new);
            let one = ev
                .is_recurring()
                .then(|| recur::only_this(&row.event, &when, Some(&new)))
                .flatten();
            let later = ev
                .is_recurring()
                .then(|| recur::split(&row.event, &when, &new))
                .flatten();
            let notify_label = details::notify_label(&ev.attendees);
            if ev.is_recurring() || !notify_label.is_empty() {
                let title = if ev.title.trim().is_empty() {
                    "(no title)"
                } else {
                    ev.title.trim()
                };
                ui.set_move_question(MoveQuestion {
                    text: if ev.is_recurring() {
                        format!("“{title}” repeats. Which occurrences move?")
                    } else {
                        format!("Move “{title}”?")
                    }
                    .into(),
                    notify_label: notify_label.into(),
                    action: if ev.is_recurring() { "All" } else { "Move" }.into(),
                    one: if one.is_some() { "Only this one" } else { "" }.into(),
                    later: if later.is_some() {
                        "This and later"
                    } else {
                        ""
                    }
                    .into(),
                });
                s.pending_move = Some(PendingMove {
                    id,
                    all: ev,
                    one,
                    later,
                });
                ui.set_move_asking(true);
                return;
            }
            if let Err(e) = s.store.save_local(Some(id), &ev) {
                log::error!("cannot move event {id}: {e:#}");
            }
            drop(s);
            changed();
        }
    });
    ui.on_move_confirmed({
        let (state, changed) = (state.clone(), changed.clone());
        move |notify, which| {
            let Some(p) = state.borrow_mut().pending_move.take() else {
                return;
            };
            let (id, store) = (p.id, state.borrow().store.clone());
            let done = match (which, p.one, p.later) {
                (ONLY_THIS, Some(op), _) => store.change_occurrence(id, &op, notify),
                (THIS_AND_LATER, _, Some(split)) => {
                    let req = PushRequest {
                        notify,
                        kmeet: None,
                    };
                    save_split(&store, id, &split, &req)
                }
                _ => {
                    let req = PushRequest {
                        notify,
                        kmeet: None,
                    };
                    store.save_local_with(Some(id), &p.all, &req).map(|_| ())
                }
            };
            if let Err(e) = done {
                log::error!("cannot move event {id}: {e:#}");
            }
            changed();
        }
    });
    ui.on_move_cancelled({
        let state = state.clone();
        move || state.borrow_mut().pending_move = None
    });

    ui.on_edit_selected({
        let (state, editors, hooks, writable, people) = (
            state.clone(),
            editors.clone(),
            hooks.clone(),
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
            // an occurrence changed on its own shows its own texts
            let form = Form::from_event(&editor::as_shown(&row.event, &occ), Some(&occ), &Local);
            let target = Target {
                id: Some(id),
                occurrence: row.event.is_recurring().then_some(occ),
                orig: Some(row.event),
            };
            if let Err(e) = editors.open(form, target, writable(), people(), hooks()) {
                log::error!("cannot open the editor: {e:#}");
            }
        }
    });

    ui.on_discard_selected({
        let (state, changed) = (state.clone(), changed.clone());
        move || {
            let Some((id, _)) = state.borrow_mut().selected.take() else {
                return;
            };
            if let Err(e) = state.borrow().store.discard_local_change(id) {
                log::error!("cannot discard the change of event {id}: {e:#}");
                return;
            }
            changed();
        }
    });

    ui.on_sync_now({
        let engine = engine.clone();
        move || {
            if let Some(engine) = engine.borrow().as_ref() {
                engine.request();
            }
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

    // new versions: the notice in the status line, checks while the preference is on
    let (updates, _update_timer) = update::Updates::start(&ui, store.clone(), settings.clone());

    // Tray, later starts and closing the window. kCalendar runs on with its window closed (for
    // reminders) where it can be found again: a tray icon, or on Linux by starting it again.
    // `tray` lives until main returns: dropping it removes the icon.
    let tray = Rc::new(tray::start(ui.as_weak(), tray_icon()));
    let can_keep_running = tray.is_some() || cfg!(all(unix, not(target_os = "macos")));
    let panel = settings_window::SettingsPanel::new(settings_window::Parts {
        settings: settings.clone(),
        file: settings_file,
        can_keep_running,
        on_change: {
            let (engine, settings, tray) = (engine.clone(), settings.clone(), tray.clone());
            let updates = updates.clone();
            Rc::new(move || {
                if let Some(engine) = engine.borrow().as_ref() {
                    engine.set_interval(sync_interval(&settings.borrow()));
                }
                updates.refresh();
                updates.check(false);
                if let Some(tray) = tray.as_ref() {
                    tray.refresh();
                }
            })
        },
        account,
        updates,
        data_folder: paths.data.clone(),
        store: store.clone(),
        request_sync: {
            let engine = engine.clone();
            Rc::new(move || {
                if let Some(engine) = engine.borrow().as_ref() {
                    engine.request();
                }
            })
        },
    });
    ui.on_settings({
        let panel = panel.clone();
        move || {
            if let Err(e) = panel.open(None) {
                log::error!("cannot open the settings: {e:#}");
            }
        }
    });
    ui.on_account(move || {
        if let Err(e) = panel.open(Some(settings_window::Page::Account)) {
            log::error!("cannot open the settings: {e:#}");
        }
    });
    // not connected yet: straight to the Account page
    if engine.borrow().is_none() && !background {
        ui.invoke_account();
    }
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
        if !(can_keep_running && settings.borrow().keep_running) {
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

/// The background sync interval the preferences ask for.
fn sync_interval(s: &Settings) -> std::time::Duration {
    std::time::Duration::from_secs(60 * s.sync_minutes as u64)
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
