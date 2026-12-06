//! Delivers block reminders as desktop notifications while Scrapdeck runs. The desktop service
//! keeps it running with every window closed. Clicking a notification opens its block.

use crate::{activate_workspace, store, workspace};
use chrono::Utc;
use gpui::{App, AppContext as _};
use std::time::Duration;
use uuid::Uuid;

/// The longest wait between checks while a reminder is pending. Timers stop during suspend, so
/// this bounds how late an overdue reminder arrives after resume.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

pub fn start(store: store::Store, cx: &mut App) {
    let (wake, woken) = async_channel::bounded::<()>(1);
    cx.set_global(crate::ui::reminder::Wake(wake.clone()));
    let (opened, clicks) = async_channel::unbounded::<Uuid>();
    let reader = store.clone();
    cx.spawn(async move |cx| {
        loop {
            let checking = reader.clone();
            let now = Utc::now();
            let checked = cx
                .background_spawn(async move { checking.due_reminders(now) })
                .await;
            let next = match checked {
                Ok((due, mut next)) => {
                    for reminder in due {
                        let (card, at) = (reminder.card, reminder.due);
                        let (store, opened) = (reader.clone(), opened.clone());
                        let claimed = cx
                            .background_spawn(async move {
                                let claimed = store.claim_reminder(card, at)?;
                                if claimed {
                                    notify(&reminder, opened);
                                }
                                anyhow::Ok(claimed)
                            })
                            .await;
                        match claimed {
                            Ok(true) => {}
                            Ok(false) => continue,
                            Err(error) => {
                                eprintln!("Scrapdeck: reminder: {error:#}");
                                let retry = Utc::now() + LONGEST_WAIT;
                                next = Some(next.map_or(retry, |next| next.min(retry)));
                                continue;
                            }
                        }
                        cx.update(|cx| {
                            if let Some((window, workspace)) = workspace(cx) {
                                let _ = window.update(cx, |_, _, cx| {
                                    workspace.update(cx, |workspace, cx| {
                                        workspace.reminder_delivered(card, at, cx)
                                    })
                                });
                            }
                        });
                    }
                    next
                }
                Err(error) => {
                    eprintln!("Scrapdeck: reminders: {error:#}");
                    None
                }
            };
            if let Some(next) = next {
                let wait = (next - Utc::now())
                    .to_std()
                    .unwrap_or_default()
                    .min(LONGEST_WAIT);
                let tick = wake.clone();
                let timer = cx.background_executor().timer(wait);
                cx.background_spawn(async move {
                    timer.await;
                    let _ = tick.try_send(());
                })
                .detach();
            }
            if woken.recv().await.is_err() {
                return;
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(card) = clicks.recv().await {
            let opening = cx.update(|cx| activate_workspace(&store, cx));
            if let Err(error) = opening.await {
                eprintln!("Scrapdeck: opening a reminder: {error:#}");
                continue;
            }
            cx.update(|cx| {
                if let Some((window, workspace)) = workspace(cx) {
                    let _ = window.update(cx, |_, window, cx| {
                        workspace.update(cx, |workspace, cx| {
                            workspace.open_reminded_block(card, window, cx)
                        })
                    });
                }
            });
        }
    })
    .detach();
}

/// Shows the reminder and, on a separate thread, waits for a click on it.
fn notify(reminder: &store::DueReminder, opened: async_channel::Sender<Uuid>) {
    let mut command = std::process::Command::new("notify-send");
    command.args([
        "--app-name=Scrapdeck",
        "--icon=scrapdeck",
        "--action=default=Open block",
        "Scrapdeck reminder",
        &reminder.label,
    ]);
    let card = reminder.card;
    std::thread::spawn(move || match command.output() {
        Ok(output) if String::from_utf8_lossy(&output.stdout).trim() == "default" => {
            let _ = opened.send_blocking(card);
        }
        Ok(_) => {}
        Err(error) => eprintln!("Scrapdeck: notify-send: {error}"),
    });
}
