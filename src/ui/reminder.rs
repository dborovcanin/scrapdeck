//! Block reminders: a picker for the date and time, the bell shown on a block, and the calls that
//! save them. The picker's value and month grid follow Slate's date picker.

use super::{IconName, Workspace, button};
use crate::store::Timestamp;
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveTime, TimeZone, Timelike, Utc};
use gpui::prelude::*;
use gpui::*;
use gpui_component::{ActiveTheme as _, Icon};
use uuid::Uuid;

/// Wakes the reminder delivery loop after a reminder is set, moved, or cancelled.
pub struct Wake(pub async_channel::Sender<()>);

impl Global for Wake {}

fn wake(cx: &App) {
    if let Some(wake) = cx.try_global::<Wake>() {
        let _ = wake.0.try_send(());
    }
}

/// The picker's value: a day and a time of day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DatePicker {
    pub date: NaiveDate,
    pub hour: u32,
    pub minute: u32,
}

impl DatePicker {
    fn at(at: DateTime<Local>) -> Self {
        Self {
            date: at.date_naive(),
            hour: at.hour(),
            minute: at.minute(),
        }
    }

    /// The next full hour.
    fn next_hour(now: DateTime<Local>) -> Self {
        let next = now + Duration::hours(1);
        Self::at(next.with_minute(0).unwrap_or(next))
    }

    fn add_months(&mut self, months: i32) {
        let index = self.date.year() * 12 + self.date.month0() as i32 + months;
        let (year, month) = (index.div_euclid(12), index.rem_euclid(12) as u32 + 1);
        let mut day = self.date.day();
        while NaiveDate::from_ymd_opt(year, month, day).is_none() {
            day -= 1;
        }
        self.date = NaiveDate::from_ymd_opt(year, month, day).unwrap_or(self.date);
    }

    /// Moves the time, rolling into the next or previous day.
    fn add_minutes(&mut self, minutes: i64) {
        let total = i64::from(self.hour * 60 + self.minute) + minutes;
        self.date += Duration::days(total.div_euclid(24 * 60));
        let total = total.rem_euclid(24 * 60);
        (self.hour, self.minute) = ((total / 60) as u32, (total % 60) as u32);
    }

    /// Moves to the next or previous five minutes, so 9:58 steps to 10:00 and 9:55.
    fn step_minutes(&mut self, forward: bool) {
        let offset = i64::from(self.minute % 5);
        let step = match (forward, offset) {
            (true, _) => 5 - offset,
            (false, 0) => -5,
            (false, _) => -offset,
        };
        self.add_minutes(step);
    }

    fn datetime(&self) -> Option<DateTime<Local>> {
        let time = NaiveTime::from_hms_opt(self.hour, self.minute, 0)?;
        Local
            .from_local_datetime(&self.date.and_time(time))
            .earliest()
    }

    fn day_at(date: NaiveDate, hour: u32) -> Self {
        Self {
            date,
            hour,
            minute: 0,
        }
    }
}

/// The reminder being chosen for a block.
pub(super) struct ReminderEditor {
    card: Uuid,
    space: Uuid,
    picker: DatePicker,
    /// Any day of the month the calendar shows.
    month: NaiveDate,
    existing: bool,
}

/// "Today 18:00", "Tomorrow 09:00", or "Fri 12 Dec 09:00".
pub(super) fn describe(at: DateTime<Local>) -> String {
    let today = Local::now().date_naive();
    let day = match (at.date_naive() - today).num_days() {
        0 => "Today".to_owned(),
        1 => "Tomorrow".to_owned(),
        _ if at.year() == today.year() => at.format("%a %-d %b").to_string(),
        _ => at.format("%a %-d %b %Y").to_string(),
    };
    format!("{day} {}", at.format("%H:%M"))
}

/// The bell and time shown on a block with a pending reminder.
pub(super) fn badge(due: Timestamp, zoom: f32, cx: &App) -> Div {
    let colors = cx.theme().colors;
    div()
        .absolute()
        .bottom(px(5. * zoom))
        .left(px(8. * zoom))
        .flex()
        .items_center()
        .gap_1()
        .text_size(px((11. * zoom).max(9.)))
        .text_color(colors.warning)
        .child(Icon::new(IconName::Bell).size(px((12. * zoom).max(9.))))
        .child(describe(due.with_timezone(&Local)))
}

impl Workspace {
    pub(super) fn edit_reminder(&mut self, card: Uuid, cx: &mut Context<Self>) {
        let existing = self.reminders.get(&card).copied();
        let picker = existing.map_or_else(
            || DatePicker::next_hour(Local::now()),
            |due| DatePicker::at(due.with_timezone(&Local)),
        );
        self.reminder_edit = Some(ReminderEditor {
            card,
            space: self.space().id,
            picker,
            month: picker.date,
            existing: existing.is_some(),
        });
        cx.notify();
    }

    fn change_picker(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut ReminderEditor)) {
        if let Some(editor) = &mut self.reminder_edit {
            change(editor);
            cx.notify();
        }
    }

    fn save_reminder(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.reminder_edit else {
            return;
        };
        let (card, space) = (editor.card, editor.space);
        let Some(due) = editor.picker.datetime().map(|at| at.with_timezone(&Utc)) else {
            return self.report(true, "That time does not exist here.", cx);
        };
        if due <= Utc::now() {
            return self.report(true, "Choose a time in the future.", cx);
        }
        self.reminder_edit = None;
        let saved = self
            .writer
            .submit(move |store| store.set_reminder(space, card, due));
        cx.spawn_in(window, async move |this, cx| {
            let result = saved.recv().await.unwrap_or_else(|error| Err(error.into()));
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.reminders.insert(card, due);
                    wake(cx);
                    let when = describe(due.with_timezone(&Local));
                    this.report(false, format!("Reminder set for {when}"), cx);
                }
                Err(error) => this.report(true, format!("{error:#}"), cx),
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn cancel_reminder(&mut self, card: Uuid, cx: &mut Context<Self>) {
        self.reminder_edit = None;
        if self.reminders.remove(&card).is_some() {
            self.writer.write(move |store| store.cancel_reminder(card));
            wake(cx);
            self.report(false, "Reminder cancelled", cx);
        }
        cx.notify();
    }

    /// Opens the block a clicked reminder points at.
    pub fn open_reminded_block(&mut self, card: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open_block(card, window, cx) {
            self.report(true, "That block is no longer on a canvas.", cx);
        }
    }

    /// A reminder was shown. One moved to another time meanwhile stays.
    pub fn reminder_delivered(&mut self, card: Uuid, due: Timestamp, cx: &mut Context<Self>) {
        if self.reminders.get(&card) == Some(&due) {
            self.reminders.remove(&card);
            cx.notify();
        }
    }

    pub(super) fn render_reminder_editor(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let editor = self.reminder_edit.as_ref()?;
        let colors = cx.theme().colors;
        let picker = editor.picker;
        let now = Local::now();
        let today = now.date_naive();
        let preset = |id: &'static str, label: &'static str, value: DatePicker| {
            button(cx, id, label, false).on_click(cx.listener(move |this, _, _, cx| {
                this.change_picker(cx, |editor| {
                    editor.picker = value;
                    editor.month = value.date;
                })
            }))
        };
        let next_monday =
            today + Duration::days(7 - i64::from(today.weekday().num_days_from_monday()));
        let presets = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(preset(
                "remind-hour",
                "In 1 hour",
                DatePicker::at(now + Duration::hours(1)),
            ))
            .child(preset(
                "remind-tomorrow",
                "Tomorrow 9:00",
                DatePicker::day_at(today + Duration::days(1), 9),
            ))
            .child(preset(
                "remind-monday",
                "Monday 9:00",
                DatePicker::day_at(next_monday, 9),
            ));
        let step = |id: &'static str, icon: IconName, change: fn(&mut ReminderEditor)| {
            div()
                .id(id)
                .size_7()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .hover(|style| style.bg(colors.secondary))
                .child(Icon::new(icon).size_4().text_color(colors.muted_foreground))
                .on_click(cx.listener(move |this, _, _, cx| this.change_picker(cx, change)))
        };
        let month = editor.month;
        let header = div()
            .flex()
            .items_center()
            .child(step("remind-previous", IconName::ChevronLeft, |editor| {
                editor.month = shift_month(editor.month, -1)
            }))
            .child(
                div()
                    .flex_1()
                    .text_center()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(month.format("%B %Y").to_string()),
            )
            .child(step("remind-next", IconName::ChevronRight, |editor| {
                editor.month = shift_month(editor.month, 1)
            }));
        let first = month.with_day(1).unwrap_or(month);
        let start = first - Duration::days(i64::from(first.weekday().num_days_from_monday()));
        let weekdays = div()
            .flex()
            .children(["M", "T", "W", "T", "F", "S", "S"].map(|day| {
                div()
                    .flex_1()
                    .text_center()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(day)
            }));
        let weeks = (0..6).map(|week| {
            div().flex().children((0..7).map(|weekday| {
                let date = start + Duration::days(week * 7 + weekday);
                let selected = date == picker.date;
                let past = date < today;
                div().flex_1().flex().justify_center().child(
                    div()
                        .id(("remind-day", (week * 7 + weekday) as u64))
                        .size_8()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .border_1()
                        .border_color(if date == today && !selected {
                            colors.primary
                        } else {
                            gpui::transparent_black()
                        })
                        .text_sm()
                        .text_color(if selected {
                            colors.primary_foreground
                        } else if past || date.month() != month.month() {
                            colors.muted_foreground.opacity(0.6)
                        } else {
                            colors.foreground
                        })
                        .when(selected, |day| day.bg(colors.primary))
                        .when(!selected && !past, |day| {
                            day.cursor_pointer()
                                .hover(|style| style.bg(colors.secondary))
                        })
                        .child(date.day().to_string())
                        .when(!past, |day| {
                            day.on_click(cx.listener(move |this, _, _, cx| {
                                this.change_picker(cx, |editor| editor.picker.date = date)
                            }))
                        }),
                )
            }))
        });
        type Change = fn(&mut ReminderEditor);
        let clock = |label: String, ids: [&'static str; 2], less: Change, more: Change| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(step(ids[0], IconName::Minus, less))
                .child(div().w_8().text_center().text_lg().child(label))
                .child(step(ids[1], IconName::Plus, more))
        };
        let time = div()
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .child(clock(
                format!("{:02}", picker.hour),
                ["hour-less", "hour-more"],
                |editor| editor.picker.add_minutes(-60),
                |editor| editor.picker.add_minutes(60),
            ))
            .child(div().text_lg().child(":"))
            .child(clock(
                format!("{:02}", picker.minute),
                ["minute-less", "minute-more"],
                |editor| editor.picker.step_minutes(false),
                |editor| editor.picker.step_minutes(true),
            ));
        let chosen = picker.datetime();
        let summary = match chosen {
            Some(at) if at > now => (false, describe(at)),
            Some(_) => (true, "Choose a time in the future".to_owned()),
            None => (true, "That time does not exist here".to_owned()),
        };
        let card = editor.card;
        let actions = div()
            .flex()
            .gap_2()
            .when(editor.existing, |row| {
                row.child(
                    button(cx, "remove-reminder", "Remove", false).on_click(
                        cx.listener(move |this, _, _, cx| this.cancel_reminder(card, cx)),
                    ),
                )
            })
            .child(div().flex_1())
            .child(
                button(cx, "close-reminder", "Cancel", false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.reminder_edit = None;
                        cx.notify();
                    },
                )),
            )
            .child(
                button(cx, "save-reminder", "Set reminder", true)
                    .on_click(cx.listener(|this, _, window, cx| this.save_reminder(window, cx))),
            );
        Some(
            div()
                .id("reminder-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(0.3))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.reminder_edit = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .id("reminder-editor")
                        .w(px(380.))
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(colors.border)
                        .bg(colors.popover)
                        .text_color(colors.foreground)
                        .shadow_lg()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Remind me"))
                        .child(presets)
                        .child(header)
                        .child(weekdays)
                        .children(weeks)
                        .child(time)
                        .child(
                            div()
                                .text_center()
                                .text_sm()
                                .text_color(if summary.0 {
                                    colors.danger
                                } else {
                                    colors.muted_foreground
                                })
                                .child(summary.1),
                        )
                        .child(actions),
                ),
        )
    }
}

fn shift_month(month: NaiveDate, months: i32) -> NaiveDate {
    let mut picker = DatePicker::day_at(month.with_day(1).unwrap_or(month), 0);
    picker.add_months(months);
    picker.date
}

#[cfg(test)]
mod tests {
    use super::DatePicker;
    use chrono::{Datelike, NaiveDate};

    #[test]
    fn picker_steps_through_months_and_time() {
        let mut picker = DatePicker::day_at(NaiveDate::from_ymd_opt(2026, 1, 31).unwrap(), 23);
        picker.add_months(1);
        assert_eq!(picker.date, NaiveDate::from_ymd_opt(2026, 2, 28).unwrap());
        picker.minute = 30;
        picker.add_minutes(45);
        assert_eq!(
            (picker.date.day0() + 1, picker.hour, picker.minute),
            (1, 0, 15)
        );
        picker.add_minutes(-30);
        assert_eq!(
            (picker.date, picker.hour, picker.minute),
            (NaiveDate::from_ymd_opt(2026, 2, 28).unwrap(), 23, 45)
        );
        picker.step_minutes(true);
        assert_eq!((picker.hour, picker.minute), (23, 50));
        picker.minute = 58;
        picker.step_minutes(false);
        assert_eq!(picker.minute, 55);
        picker.add_months(-14);
        assert_eq!(picker.date, NaiveDate::from_ymd_opt(2024, 12, 28).unwrap());
    }
}
