//! The task window: opens TaskWindow for a new or stored task and moves values between it and
//! [`Task`]. One at a time; opening another drops the first (as Cancel).

use std::cell::RefCell;
use std::rc::Rc;

use anyhow::Result;
use chrono::{Datelike, Local, NaiveDate};
use kcalendar_core::model::Calendar;
use kcalendar_core::task::Task;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::view::{first_of_month, Nav, View};
use crate::week::{monday_of, parse_color};
use crate::{color_of, minical, tasks, MiniDay, TaskWindow};

/// Saves a task (`None`: a new one) to the store; deletes one.
pub type OnSaveTask = Rc<dyn Fn(Option<i64>, &Task) -> Result<()>>;
pub type OnDeleteTask = Rc<dyn Fn(i64) -> Result<()>>;

struct Open {
    win: TaskWindow,
    id: Option<i64>,
    orig: Task,
    /// The calendars offered, in the order of the combo box.
    cals: Vec<Calendar>,
    due: NaiveDate,
    picker_month: NaiveDate,
}

#[derive(Clone, Default)]
pub struct TaskSlot(Rc<RefCell<Option<Open>>>);

impl Open {
    fn show_due(&self) {
        self.win
            .set_due_text(self.due.format("%a %-d %b %Y").to_string().into());
    }

    fn show_picker(&self) {
        let m = minical::month(self.picker_month, Local::now().date_naive(), self.due, 1);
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

    /// The task as the window says.
    fn read(&self) -> Task {
        let w = &self.win;
        let mut t = self.orig.clone();
        t.title = w.get_title_text().trim().to_string();
        if t.title.is_empty() {
            t.title = "New task".into();
        }
        if let Some(c) = self.cals.get(w.get_calendar_index().max(0) as usize) {
            t.calendar_id = c.id;
        }
        t.due = w.get_has_due().then_some(self.due);
        t.priority = tasks::priority_of(w.get_priority_index());
        if w.get_done() != self.orig.done {
            t.set_done(w.get_done());
        }
        t.description = w.get_notes().to_string();
        t
    }
}

fn close(open: Open) {
    let _ = open.win.hide();
    slint::Timer::single_shot(std::time::Duration::ZERO, move || drop(open));
}

impl TaskSlot {
    /// Shows `task` (stored as `id`, or new). `cals` are the calendars it may be saved to;
    /// `read_only` shows it without changing it.
    pub fn open(
        &self,
        id: Option<i64>,
        task: Task,
        cals: Vec<Calendar>,
        read_only: bool,
        on_save: OnSaveTask,
        on_delete: OnDeleteTask,
    ) -> Result<()> {
        if let Some(old) = self.0.borrow_mut().take() {
            close(old);
        }
        let win = TaskWindow::new()?;
        win.set_is_new(id.is_none());
        win.set_read_only(read_only);
        win.set_title_text(task.title.clone().into());
        win.set_calendars(ModelRc::new(VecModel::from(
            cals.iter()
                .map(|c| SharedString::from(c.display_name()))
                .collect::<Vec<_>>(),
        )));
        win.set_calendar_colors(ModelRc::new(VecModel::from(
            cals.iter()
                .map(|c| color_of(parse_color(&c.color)))
                .collect::<Vec<_>>(),
        )));
        win.set_calendar_index(
            cals.iter()
                .position(|c| c.id == task.calendar_id)
                .unwrap_or(0) as i32,
        );
        win.set_has_due(task.due.is_some());
        win.set_priority_index(tasks::priority_index(task.priority));
        win.set_done(task.done);
        win.set_notes(task.description.clone().into());

        let slot = self.clone();
        win.on_picker_opened(move || {
            if let Some(o) = slot.0.borrow_mut().as_mut() {
                o.picker_month = o.due;
                o.show_picker();
            }
        });
        let page = |months: i32| {
            let slot = self.clone();
            move || {
                if let Some(o) = slot.0.borrow_mut().as_mut() {
                    let mut nav = Nav {
                        view: View::Month,
                        anchor: o.picker_month,
                    };
                    nav.step(months);
                    o.picker_month = nav.anchor;
                    o.show_picker();
                }
            }
        };
        win.on_picker_prev(page(-1));
        win.on_picker_next(page(1));
        let slot = self.clone();
        win.on_picker_picked(move |i| {
            if let Some(o) = slot.0.borrow_mut().as_mut() {
                o.due =
                    monday_of(first_of_month(o.picker_month)) + chrono::Duration::days(i as i64);
                o.show_due();
            }
        });

        let slot = self.clone();
        win.on_save(move || {
            let mut guard = slot.0.borrow_mut();
            let Some(o) = guard.as_mut() else { return };
            let t = o.read();
            if o.id.is_some() && t == o.orig {
                close(guard.take().expect("checked above"));
                return;
            }
            match on_save(o.id, &t) {
                Ok(()) => close(guard.take().expect("checked above")),
                Err(e) => o.win.set_error(format!("Could not save: {e:#}").into()),
            }
        });
        let slot = self.clone();
        win.on_delete(move || {
            let mut guard = slot.0.borrow_mut();
            let Some(o) = guard.as_mut() else { return };
            let Some(id) = o.id else { return };
            match on_delete(id) {
                Ok(()) => close(guard.take().expect("checked above")),
                Err(e) => o.win.set_error(format!("Could not delete: {e:#}").into()),
            }
        });
        let slot = self.clone();
        win.on_cancel(move || {
            if let Some(o) = slot.0.borrow_mut().take() {
                close(o);
            }
        });

        win.show()?;
        let due = task.due.unwrap_or_else(|| Local::now().date_naive());
        let open = Open {
            win,
            id,
            orig: task,
            cals,
            due,
            picker_month: due,
        };
        open.show_due();
        *self.0.borrow_mut() = Some(open);
        Ok(())
    }
}
