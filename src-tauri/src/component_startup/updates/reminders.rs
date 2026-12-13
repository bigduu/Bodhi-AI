//! Remember offers independently of the update journal, skipped versions and installed peer.
use super::*;
use serde::Deserialize;
use std::collections::BTreeSet;
use tauri_plugin_dialog::{MessageDialogButtons, MessageDialogKind};

const REMINDERS: &str = "component-reminders-v1.json";

pub(super) enum Presentation {
    Background,
    UpdatesWindow,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Announced {
    bamboo: BTreeSet<String>,
    lotus: BTreeSet<String>,
}

impl Announced {
    fn add(&mut self, offers: Vec<Offer>) -> Vec<String> {
        let mut new = Vec::new();
        for offer in offers.into_iter().filter(|o| !o.downloaded && !o.skipped) {
            let Versions { bamboo, lotus } = offer.versions;
            if matches!(offer.kind, UpdateKind::Bamboo | UpdateKind::Pair)
                && self.bamboo.insert(bamboo.clone())
            {
                new.push(format!("Bamboo {bamboo}"));
            }
            if matches!(offer.kind, UpdateKind::Lotus | UpdateKind::Pair)
                && self.lotus.insert(lotus.clone())
            {
                new.push(format!("Lotus Next {lotus}"));
            }
        }
        new
    }
}

impl Manager {
    // Call under the action lock after checking and any automatic Lotus staging.
    // Reserve before showing the native dialog so a restart cannot replay it.
    fn record_reminders(
        &self,
        locale: Locale,
        presentation: Presentation,
    ) -> Result<Vec<String>, String> {
        let _lock = self.profile.update_lock()?;
        // Honor an older shell's snooze without hiding results the user is viewing.
        if matches!(presentation, Presentation::Background)
            && Journal::read(&self.profile)?
                .remind_after
                .is_some_and(|until| until > Utc::now().timestamp())
        {
            return Ok(Vec::new());
        }
        let offers = self.snapshot(String::new(), locale)?.offers;
        let mut announced: Announced =
            journal::read_json(&self.profile, REMINDERS)?.unwrap_or_default();
        let new = announced.add(offers);
        if !new.is_empty() {
            journal::save_json(&self.profile, REMINDERS, &announced)?;
        }
        match presentation {
            Presentation::Background => Ok(new),
            Presentation::UpdatesWindow => Ok(Vec::new()),
        }
    }

    pub(super) fn take_new_reminders(
        &self,
        locale: Locale,
        presentation: Presentation,
    ) -> Vec<String> {
        self.record_reminders(locale, presentation)
            .unwrap_or_else(|error| {
                // A reminder failure must not prevent checking, installing or skipping an offer.
                log::warn!("Cannot record component update reminders: {error}");
                Vec::new()
            })
    }

    pub(super) fn remind<R: Runtime>(&self, app: &AppHandle<R>) {
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        if self.updates.dialog_open.swap(true, Ordering::AcqRel) {
            return;
        }
        let locale = i18n::active(app);
        let presentation = if app.get_webview_window(MENU_ID).is_some() {
            Presentation::UpdatesWindow
        } else {
            Presentation::Background
        };
        let new = self.take_new_reminders(locale, presentation);
        if new.is_empty() {
            self.updates.dialog_open.store(false, Ordering::Release);
            return;
        }
        let handle = app.clone();
        app.dialog()
            .message(format!(
                "{}\n\n{}",
                new.join("\n"),
                locale.text("updates.availableBody")
            ))
            .title(locale.text("updates.availableTitle"))
            .parent(&window)
            .kind(MessageDialogKind::Info)
            .buttons(MessageDialogButtons::OkCancelCustom(
                locale.text("updates.view").into(),
                locale.text("updates.dismiss").into(),
            ))
            .show(move |view| {
                tauri::async_runtime::spawn(async move {
                    let manager = handle.state::<Manager>();
                    if let Some(Err(error)) = view.then(|| open(&handle)) {
                        log::warn!("Cannot open component updates: {error}");
                    }
                    manager.updates.dialog_open.store(false, Ordering::Release);
                });
            });
    }
}
