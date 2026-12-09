//! Opens the editor window and connects it to `editor::Form`. UI thread only.

use std::cell::RefCell;
use std::rc::Rc;

use anyhow::Result;
use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime};
use kcalendar_core::model::{Calendar, Contact, Event, KmeetOptions, OccurrenceOp, Profile, When};
use kcalendar_core::recur;
use kcalendar_core::store::PushRequest;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::editor::{
    alarms_of, color_choices, color_name, guest_line, repeat_labels, suggestions, typed_addresses,
    AlarmField, Ends, Form, Repeat, ALARM_KINDS, ALARM_REPEATS, ALARM_UNITS,
};
use crate::view::{first_of_month, Nav, View};
use crate::week::monday_of;
use crate::{color_of, minical, week, Day, EditorWindow, Guest, MiniDay, ReminderRow};

/// What is being edited: a new event, or a stored one (through one occurrence when it repeats).
pub struct Target {
    pub id: Option<i64>,
    pub orig: Option<Event>,
    pub occurrence: Option<When>,
}

/// The address book and the account, for participants.
#[derive(Default)]
pub struct People {
    pub contacts: Vec<Contact>,
    pub me: Option<Profile>,
}

pub struct Editor {
    win: EditorWindow,
    target: Target,
    /// The form as it was opened: what changed, and for "only this one" what may.
    opened: Form,
    people: People,
    /// Participants' addresses as shown, and the contact suggestions shown (addresses).
    guests: Vec<String>,
    suggested: Vec<String>,
    /// The reminder lines as typed.
    alarms: Vec<AlarmField>,
    /// The calendars offered, in the order of the combo box: writable ones only.
    cals: Vec<Calendar>,
    /// The colour swatches, in order (`editor::color_choices`).
    colors: Vec<Option<String>>,
    last_start: Option<NaiveDateTime>,
    last_all_day: bool,
    /// The date picker: the month it shows, and the date of the field that opened it.
    picker_month: NaiveDate,
    picker_date: NaiveDate,
}

impl Editor {
    /// The form as filled in, a typed address not added yet included; `None` (and the message
    /// shown) when that address is not one.
    fn read(&mut self) -> Option<Form> {
        if !self.win.get_guest_text().trim().is_empty() {
            self.add_typed();
            if !self.win.get_error().is_empty() {
                return None;
            }
        }
        let mut f = read_form(&self.win, &self.cals);
        f.guests = self.guests.clone();
        f.color = self
            .colors
            .get(self.win.get_color_index().max(0) as usize)
            .cloned()
            .flatten();
        match alarms_of(&self.alarms) {
            Ok(a) => f.alarms = a,
            Err(msg) => {
                self.win.set_error(msg.into());
                return None;
            }
        }
        Some(f)
    }

    /// The reminder lines, after one came or went (typing changes only `alarms`: a new model would
    /// take the focus away).
    fn show_alarms(&self) {
        self.win.set_reminders(reminder_rows(&self.alarms));
        self.win
            .set_can_add_reminder(self.alarms.len() < kcalendar_core::reminders::MAX_ALARMS);
    }

    /// Saves `f` as the event (for a series: every occurrence). Nothing changed: nothing saved.
    fn save_all(&self, f: Form, on_save: &OnSave) -> Result<(), String> {
        let t = &self.target;
        let ev = f.to_event(t.orig.as_ref(), t.occurrence.as_ref(), &Local)?;
        let (ev, req) = f.finish(
            ev,
            t.orig.as_ref(),
            &self.people.contacts,
            self.people.me.as_ref(),
        );
        if t.orig.as_ref() == Some(&ev) && req == PushRequest::default() {
            return Ok(());
        }
        on_save(t.id, &ev, &req).map_err(|e| format!("Could not save: {e:#}"))
    }

    fn show_guests(&self) {
        let known = self
            .target
            .orig
            .as_ref()
            .map(|o| o.attendees.as_slice())
            .unwrap_or(&[]);
        let rows: Vec<Guest> = self
            .guests
            .iter()
            .map(|g| {
                let (name, address, state) = guest_line(g, known, &self.people.contacts);
                Guest {
                    name: name.into(),
                    address: address.into(),
                    state: state.into(),
                }
            })
            .collect();
        self.win.set_guests(ModelRc::new(VecModel::from(rows)));
    }

    fn suggest(&mut self) {
        let found = suggestions(
            &self.win.get_guest_text(),
            &self.people.contacts,
            &self.guests,
        );
        self.win
            .set_suggestions(strings(found.iter().map(|(label, _)| label.clone())));
        self.suggested = found.into_iter().map(|(_, e)| e).collect();
    }

    fn add_guests(&mut self, addresses: Vec<String>) {
        let mut added = false;
        for a in addresses {
            if !self.guests.iter().any(|g| g.eq_ignore_ascii_case(&a)) {
                self.guests.push(a);
                added = true;
            }
        }
        if added {
            // someone new: they probably want to hear about it
            self.win.set_notify(true);
            self.show_guests();
        }
        self.win.set_guest_text("".into());
        self.suggest();
    }

    /// Enter or "Add": what was typed; else the only suggestion.
    fn add_typed(&mut self) {
        let text = self.win.get_guest_text();
        let mut found = typed_addresses(&text, &self.people.contacts, &self.guests);
        if found.is_empty() && self.suggested.len() == 1 {
            found = self.suggested.clone();
        }
        if found.is_empty() && !text.trim().is_empty() {
            self.win
                .set_error("Type an e-mail address, or pick a contact from the list.".into());
            return;
        }
        self.win.set_error("".into());
        self.add_guests(found);
    }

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
pub type OnSave = Rc<dyn Fn(Option<i64>, &Event, &PushRequest) -> Result<()>>;
/// Deletes a stored event (all of it, when it repeats): `(local_id, tell the participants)`.
pub type OnDelete = Rc<dyn Fn(i64, bool) -> Result<()>>;
/// One occurrence of a series saved alone (the series' id, the change, tell the participants).
pub type OnSaveOne = Rc<dyn Fn(i64, &OccurrenceOp, bool) -> Result<()>>;

/// A series split at an occurrence ("this and later"): the series' id, the split (the new series
/// as the form says), what its push should also do.
pub type OnSaveLater = Rc<dyn Fn(i64, &recur::Split, &PushRequest) -> Result<()>>;

/// What the editor needs from the app besides the event.
#[derive(Clone)]
pub struct Hooks {
    pub on_save: OnSave,
    pub on_save_one: OnSaveOne,
    pub on_save_later: OnSaveLater,
    pub on_delete: OnDelete,
}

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

/// Reminder lines for Slint (the editor's and Settings' default reminders).
pub fn reminder_rows(fields: &[AlarmField]) -> ModelRc<ReminderRow> {
    let rows: Vec<ReminderRow> = fields
        .iter()
        .map(|a| ReminderRow {
            number: a.number.clone().into(),
            unit: a.unit as i32,
            kind: a.kind as i32,
            repeat: a.repeat as i32,
            fixed: a.fixed().unwrap_or_default().into(),
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

pub fn strings(items: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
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
        guests: vec![], // kept by the Editor
        kmeet: win.get_kmeet(),
        kmeet_options: KmeetOptions {
            lobby: win.get_k_lobby(),
            password: win.get_k_password(),
            muted: win.get_k_muted(),
            e2ee: win.get_k_e2ee(),
        },
        notify: win.get_notify(),
        alarms: vec![], // kept by the Editor
        color: None,    // kept by the Editor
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
    win.set_kmeet(f.kmeet);
    win.set_notify(f.notify);
    win.set_k_lobby(f.kmeet_options.lobby);
    win.set_k_password(f.kmeet_options.password);
    win.set_k_muted(f.kmeet_options.muted);
    win.set_k_e2ee(f.kmeet_options.e2ee);
    win.set_reminder_units(strings(ALARM_UNITS.iter().map(|(l, _)| l.to_string())));
    win.set_reminder_kinds(strings(ALARM_KINDS.iter().map(|l| l.to_string())));
    win.set_reminder_repeats(strings(ALARM_REPEATS.iter().map(|(l, _)| l.to_string())));
}

impl Slot {
    /// Shows the editor for `form`. An editor that is already open is closed first (its changes are
    /// dropped, as with Cancel).
    pub fn open(
        &self,
        form: Form,
        target: Target,
        cals: Vec<Calendar>,
        people: People,
        hooks: Hooks,
    ) -> Result<()> {
        let Hooks {
            on_save,
            on_save_one,
            on_save_later,
            on_delete,
        } = hooks;
        if let Some(old) = self.0.borrow_mut().take() {
            close(old);
        }
        let win = EditorWindow::new()?;
        win.set_is_new(target.id.is_none());
        win.set_recurring(target.orig.as_ref().is_some_and(Event::is_recurring));
        win.set_notify_label(
            target
                .orig
                .as_ref()
                .map(|o| crate::details::notify_label(&o.attendees))
                .unwrap_or_default()
                .into(),
        );
        win.set_note(
            if target.orig.as_ref().is_some_and(Event::is_recurring) {
                "This is a repeating event: on Save you choose this occurrence only, this and later \
                 ones, or all."
            } else {
                ""
            }
            .into(),
        );
        write_form(&win, &form, &cals);
        let (colors, color_at) = color_choices(form.color.as_deref());
        win.set_color_choices(ModelRc::new(VecModel::from(
            colors
                .iter()
                .map(|c| color_of(c.as_deref().map(week::parse_color).unwrap_or_default()))
                .collect::<Vec<_>>(),
        )));
        win.set_color_names(strings(colors.iter().map(|c| color_name(c.as_deref()))));
        win.set_color_index(color_at as i32);
        win.set_meet_url(
            target
                .orig
                .as_ref()
                .and_then(|o| o.meet_url.clone())
                .unwrap_or_default()
                .into(),
        );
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
        win.on_guest_edited(move || {
            if let Some(ed) = slot.0.borrow_mut().as_mut() {
                ed.suggest();
            }
        });
        let slot = self.clone();
        win.on_guest_add(move || {
            if let Some(ed) = slot.0.borrow_mut().as_mut() {
                ed.add_typed();
            }
        });
        let slot = self.clone();
        win.on_guest_picked(move |i| {
            if let Some(ed) = slot.0.borrow_mut().as_mut() {
                if let Some(a) = ed.suggested.get(i as usize).cloned() {
                    ed.add_guests(vec![a]);
                }
            }
        });
        let slot = self.clone();
        win.on_reminder_changed(move |i, number, unit, kind, repeat| {
            if let Some(ed) = slot.0.borrow_mut().as_mut() {
                if let Some(a) = ed.alarms.get_mut(i as usize) {
                    a.number = number.into();
                    a.unit = unit.max(0) as usize;
                    a.kind = kind.max(0) as usize;
                    a.repeat = repeat.max(0) as usize;
                }
            }
        });
        let slot = self.clone();
        win.on_reminder_added(move || {
            if let Some(ed) = slot.0.borrow_mut().as_mut() {
                ed.alarms.push(AlarmField::new());
                ed.show_alarms();
            }
        });
        let slot = self.clone();
        win.on_reminder_removed(move |i| {
            if let Some(ed) = slot.0.borrow_mut().as_mut() {
                if (i as usize) < ed.alarms.len() {
                    ed.alarms.remove(i as usize);
                    ed.show_alarms();
                }
            }
        });
        let slot = self.clone();
        win.on_guest_removed(move |i| {
            if let Some(ed) = slot.0.borrow_mut().as_mut() {
                if (i as usize) < ed.guests.len() {
                    ed.guests.remove(i as usize);
                    ed.show_guests();
                    ed.suggest();
                }
            }
        });

        let (slot, save) = (self.clone(), on_save.clone());
        win.on_save(move || {
            let mut guard = slot.0.borrow_mut();
            let Some(ed) = guard.as_mut() else { return };
            let Some(f) = ed.read() else { return };
            let t = &ed.target;
            if let (Some(orig), Some(occ)) = (&t.orig, &t.occurrence) {
                // a repeating event: which occurrences? (nothing changed: nothing to ask)
                if f == ed.opened {
                    close(guard.take().expect("checked above"));
                    return;
                }
                let one = f.only_this(&ed.opened, orig, occ, &Local);
                ed.win.set_can_one(one.is_ok());
                let later = f.this_and_later(
                    &ed.opened,
                    orig,
                    occ,
                    &Local,
                    &ed.people.contacts,
                    ed.people.me.as_ref(),
                );
                ed.win.set_can_later(later.is_ok());
                ed.win.set_error("".into());
                ed.win.set_ask_scope(true);
                return;
            }
            match ed.save_all(f, &save) {
                Ok(()) => close(guard.take().expect("checked above")),
                Err(msg) => ed.win.set_error(msg.into()),
            }
        });

        let slot = self.clone();
        win.on_save_as(move |which| {
            let mut guard = slot.0.borrow_mut();
            let Some(ed) = guard.as_mut() else { return };
            ed.win.set_ask_scope(false);
            let Some(mut f) = ed.read() else { return };
            let t = &ed.target;
            let result = match (t.id, &t.orig, &t.occurrence) {
                (Some(id), Some(orig), Some(occ)) if which == 2 => {
                    f.only_this(&ed.opened, orig, occ, &Local).and_then(|op| {
                        let notify = f.notify && !orig.attendees.is_empty();
                        on_save_one(id, &op, notify).map_err(|e| format!("Could not save: {e:#}"))
                    })
                }
                (Some(id), Some(orig), Some(occ)) if which == 1 => f
                    .this_and_later(
                        &ed.opened,
                        orig,
                        occ,
                        &Local,
                        &ed.people.contacts,
                        ed.people.me.as_ref(),
                    )
                    .and_then(|(split, req)| {
                        on_save_later(id, &split, &req)
                            .map_err(|e| format!("Could not save: {e:#}"))
                    }),
                (_, Some(orig), _) => {
                    f.keep_series_texts(&ed.opened, orig);
                    ed.save_all(f, &on_save)
                }
                _ => ed.save_all(f, &on_save),
            };
            match result {
                Ok(()) => close(guard.take().expect("checked above")),
                Err(msg) => ed.win.set_error(msg.into()),
            }
        });

        let slot = self.clone();
        win.on_delete(move |notify| {
            let mut guard = slot.0.borrow_mut();
            let Some(ed) = guard.as_mut() else { return };
            let Some(id) = ed.target.id else { return };
            match on_delete(id, notify) {
                Ok(()) => close(guard.take().expect("checked above")),
                Err(e) => ed.win.set_error(format!("Could not delete: {e:#}").into()),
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
        let guests = form.guests.clone();
        let editor = Editor {
            win,
            opened: form.clone(),
            target,
            people,
            guests,
            suggested: vec![],
            alarms: form.alarms.iter().map(AlarmField::from_alarm).collect(),
            cals,
            colors,
            last_start,
            last_all_day: form.all_day,
            picker_month: form.start_date,
            picker_date: form.start_date,
        };
        editor.show_guests();
        editor.show_alarms();
        *self.0.borrow_mut() = Some(editor);
        Ok(())
    }
}
