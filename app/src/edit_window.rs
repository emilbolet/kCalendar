//! Opens the editor window and connects it to `editor::Form`. UI thread only.

use std::cell::RefCell;
use std::rc::Rc;

use anyhow::Result;
use calendula_core::model::{Calendar, Event, When};
use calendula_core::reminders;
use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::editor::{repeat_labels, Ends, Form, Repeat};
use crate::view::{first_of_month, Nav, View};
use crate::week::monday_of;
use crate::{color_of, minical, week, Day, EditorWindow, MiniDay};

/// What is being edited: a new event, or a stored one (through one occurrence when it repeats).
pub struct Target {
    pub id: Option<i64>,
    pub orig: Option<Event>,
    pub occurrence: Option<When>,
}

pub struct Editor {
    win: EditorWindow,
    target: Target,
    /// The calendars offered, in the order of the combo box: writable ones only.
    cals: Vec<Calendar>,
    last_start: Option<NaiveDateTime>,
    last_all_day: bool,
    /// The date picker: the month it shows, and the date of the field that opened it.
    picker_month: NaiveDate,
    picker_date: NaiveDate,
}

impl Editor {
    /// The start date, time or all-day changed: move the end by as much, relabel the repeat choices.
    fn start_changed(&mut self) {
        let mut f = read_form(&self.win, &self.cals);
        // switching all-day on or off keeps the end as it is
        if let (Some(old), true) = (self.last_start, f.all_day == self.last_all_day) {
            f.start_moved(old);
        }
        write_end(&self.win, &f);
        if let Some(s) = f.start_point() {
            self.last_start = Some(s);
        }
        self.last_all_day = f.all_day;
    }

    fn show_picker(&self) {
        let m = minical::month(
            self.picker_month,
            Local::now().date_naive(),
            self.picker_date,
            1,
        );
        self.win.set_mini_title(m.title.into());
        self.win.set_mini_weeks(ModelRc::new(VecModel::from(
            m.weeks.iter().map(|&w| w as i32).collect::<Vec<_>>(),
        )));
        self.win.set_mini_days(ModelRc::new(VecModel::from(
            m.days
                .iter()
                .map(|d| MiniDay {
                    number: d.date.day().to_string().into(),
                    in_month: d.in_month,
                    today: d.today,
                    selected: d.selected,
                })
                .collect::<Vec<_>>(),
        )));
    }

    /// The date of field `which` (0 start, 1 end, 2 repeat until).
    fn field(&self, which: i32) -> NaiveDate {
        date(&match which {
            0 => self.win.get_start_day(),
            1 => self.win.get_end_day(),
            _ => self.win.get_until_day(),
        })
    }
}

/// Saves an edited event: `(local_id or None for new, event)`.
pub type OnSave = Rc<dyn Fn(Option<i64>, &Event) -> Result<()>>;

/// The one editor window there is at a time.
#[derive(Clone, Default)]
pub struct Slot(Rc<RefCell<Option<Editor>>>);

/// Hides the window now and drops it on the next turn of the event loop, not inside its own callback.
fn close(ed: Editor) {
    let _ = ed.win.hide();
    slint::Timer::single_shot(std::time::Duration::ZERO, move || drop(ed));
}

fn day(d: NaiveDate) -> Day {
    Day {
        year: d.year(),
        month: d.month() as i32,
        day: d.day() as i32,
    }
}

fn date(d: &Day) -> NaiveDate {
    NaiveDate::from_ymd_opt(d.year, d.month as u32, d.day as u32)
        .unwrap_or_else(|| Local::now().date_naive())
}

fn strings(items: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    let v: Vec<SharedString> = items.into_iter().map(Into::into).collect();
    ModelRc::new(VecModel::from(v))
}

fn read_form(win: &EditorWindow, cals: &[Calendar]) -> Form {
    Form {
        title: win.get_title_text().into(),
        calendar_id: cals
            .get(win.get_calendar_index().max(0) as usize)
            .map(|c| c.id)
            .unwrap_or_default(),
        all_day: win.get_all_day(),
        start_date: date(&win.get_start_day()),
        start_time: win.get_start_time().into(),
        end_date: date(&win.get_end_day()),
        end_time: win.get_end_time().into(),
        repeat: Repeat::from_index(
            win.get_repeat_index().max(0) as usize,
            &win.get_custom_rule(),
        ),
        ends: match win.get_ends_index() {
            1 => Ends::Until(date(&win.get_until_day())),
            2 => Ends::Count(win.get_count().max(1) as u32),
            _ => Ends::Never,
        },
        location: win.get_location().into(),
        notes: win.get_notes().into(),
        reminder: reminder_value(win.get_reminder_index(), &win.get_reminder_options()),
    }
}

/// The reminder chosen: one of `CHOICES`, or the extra value appended after them.
fn reminder_value(index: i32, options: &ModelRc<SharedString>) -> Option<i32> {
    use slint::Model;
    let i = index.max(0) as usize;
    match reminders::CHOICES.get(i) {
        Some((v, _)) => *v,
        // "45 minutes before": read the number back
        None => options
            .row_data(i)
            .and_then(|l| l.split_whitespace().next().and_then(|n| n.parse().ok())),
    }
}

/// The end fields and the repeat labels, which follow the start.
fn write_end(win: &EditorWindow, f: &Form) {
    win.set_end_day(day(f.end_date));
    win.set_end_time(f.end_time.clone().into());
    win.set_repeat_options(strings(repeat_labels(f.start_date)));
}

fn write_form(win: &EditorWindow, f: &Form, cals: &[Calendar]) {
    win.set_calendars(strings(cals.iter().map(|c| c.display_name())));
    win.set_calendar_colors(ModelRc::new(VecModel::from(
        cals.iter()
            .map(|c| color_of(week::parse_color(&c.color)))
            .collect::<Vec<_>>(),
    )));
    win.set_calendar_index(cals.iter().position(|c| c.id == f.calendar_id).unwrap_or(0) as i32);
    win.set_title_text(f.title.clone().into());
    win.set_all_day(f.all_day);
    win.set_start_day(day(f.start_date));
    win.set_start_time(f.start_time.clone().into());
    write_end(win, f);
    win.set_repeat_index(f.repeat.index() as i32);
    win.set_custom_rule(match &f.repeat {
        Repeat::Custom(r) => r.clone().into(),
        _ => SharedString::new(),
    });
    let (ends, until, count) = match f.ends {
        Ends::Never => (0, f.start_date + Duration::days(90), 10),
        Ends::Until(d) => (1, d, 10),
        Ends::Count(n) => (2, f.start_date + Duration::days(90), n as i32),
    };
    win.set_ends_index(ends);
    win.set_until_day(day(until));
    win.set_count(count);
    win.set_location(f.location.clone().into());
    win.set_notes(f.notes.clone().into());
    // the choices, plus the event's own value when it is not one of them
    let mut values: Vec<Option<i32>> = reminders::CHOICES.iter().map(|(v, _)| *v).collect();
    if !values.contains(&f.reminder) {
        values.push(f.reminder);
    }
    // all-day events have no reminder by default
    win.set_reminder_options(strings(values.iter().map(|v| match v {
        None if f.all_day => "Default (none)".to_string(),
        v => reminders::label(*v),
    })));
    win.set_reminder_index(values.iter().position(|v| *v == f.reminder).unwrap_or(0) as i32);
}

impl Slot {
    /// Shows the editor for `form`. An editor that is already open is closed first (its changes are
    /// dropped, as with Cancel).
    pub fn open(
        &self,
        form: Form,
        target: Target,
        cals: Vec<Calendar>,
        on_save: OnSave,
    ) -> Result<()> {
        if let Some(old) = self.0.borrow_mut().take() {
            close(old);
        }
        let win = EditorWindow::new()?;
        win.set_is_new(target.id.is_none());
        win.set_note(
            if target.orig.as_ref().is_some_and(Event::is_recurring) {
                "This is a repeating event: changes apply to all its occurrences."
            } else {
                ""
            }
            .into(),
        );
        write_form(&win, &form, &cals);
        win.on_format_day(|d| date(&d).format("%a %-d %b %Y").to_string().into());

        let slot = self.clone();
        win.on_start_changed(move || {
            if let Some(ed) = slot.0.borrow_mut().as_mut() {
                ed.start_changed();
            }
        });

        let slot = self.clone();
        win.on_picker_opened(move |which| {
            if let Some(ed) = slot.0.borrow_mut().as_mut() {
                ed.picker_date = ed.field(which);
                ed.picker_month = ed.picker_date;
                ed.show_picker();
            }
        });
        let page = |months: i32| {
            let slot = self.clone();
            move || {
                if let Some(ed) = slot.0.borrow_mut().as_mut() {
                    let mut nav = Nav {
                        view: View::Month,
                        anchor: ed.picker_month,
                    };
                    nav.step(months);
                    ed.picker_month = nav.anchor;
                    ed.show_picker();
                }
            }
        };
        win.on_picker_prev(page(-1));
        win.on_picker_next(page(1));
        let slot = self.clone();
        win.on_picker_picked(move |which, i| {
            if let Some(ed) = slot.0.borrow_mut().as_mut() {
                let d = day(monday_of(first_of_month(ed.picker_month)) + Duration::days(i as i64));
                match which {
                    0 => {
                        ed.win.set_start_day(d);
                        ed.start_changed();
                    }
                    1 => ed.win.set_end_day(d),
                    _ => ed.win.set_until_day(d),
                }
            }
        });

        let slot = self.clone();
        win.on_save(move || {
            let mut guard = slot.0.borrow_mut();
            let Some(ed) = guard.as_mut() else { return };
            let f = read_form(&ed.win, &ed.cals);
            let t = &ed.target;
            let result = f
                .to_event(t.orig.as_ref(), t.occurrence.as_ref(), &Local)
                .and_then(|ev| {
                    if t.orig.as_ref() == Some(&ev) {
                        return Ok(()); // nothing changed
                    }
                    on_save(t.id, &ev).map_err(|e| format!("Could not save: {e:#}"))
                });
            match result {
                Ok(()) => close(guard.take().expect("checked above")),
                Err(msg) => ed.win.set_error(msg.into()),
            }
        });

        let slot = self.clone();
        win.on_cancel(move || {
            if let Some(ed) = slot.0.borrow_mut().take() {
                close(ed);
            }
        });

        win.show()?;
        let last_start = form.start_point();
        *self.0.borrow_mut() = Some(Editor {
            win,
            target,
            cals,
            last_start,
            last_all_day: form.all_day,
            picker_month: form.start_date,
            picker_date: form.start_date,
        });
        Ok(())
    }
}
