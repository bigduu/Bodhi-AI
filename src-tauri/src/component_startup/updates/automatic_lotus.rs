//! The scheduler owns the action lock. Never queue a restart or switch a kernel here.
use super::*;

impl Manager {
    pub(super) fn automatic_selection(&self) -> Result<Option<Arc<SelectedUpdate>>, String> {
        let policy = *self.check_policy.borrow();
        let journal = Journal::read(&self.profile)?;
        if !policy.auto_lotus
            || policy.hours == 0
            || !self.check_allowed(&journal)?
            || self.restart_in_progress()
            || self.updates.unconfirmed_handoff.load(Ordering::Acquire)
            || journal
                .remind_after
                .is_some_and(|until| until > Utc::now().timestamp())
        {
            return Ok(None);
        }
        let display = self
            .updates
            .display
            .lock()
            .map_err(|e| e.to_string())?
            .clone();
        if !matches!(display.phase, Phase::Available | Phase::Verified) {
            return Ok(None);
        }
        let Some(recommended) = display.recommended_lotus else {
            return Ok(None);
        };
        let downloaded = journal::read_downloaded(&self.profile)?;
        let skipped = journal::read_skipped(&self.profile)?;
        Ok(display.selections.into_iter().find(|update| {
            let candidate = &update.candidate;
            candidate.producer_release
                && candidate.lotus == recommended
                && !skipped.contains(&candidate.identity())
                && downloaded.as_ref().is_none_or(|saved| saved == candidate)
                && update.validate_transition(&journal).is_ok_and(|current| {
                    candidate.update_kind(current) == Some(UpdateKind::Lotus)
                        && producer::retain_download(
                            current,
                            candidate,
                            journal.suppressed_lotus.as_deref(),
                        )
                })
        }))
    }

    pub(super) fn has_other_updates(&self) -> bool {
        self.snapshot(String::new(), Locale::English)
            .map_or(true, |snapshot| {
                snapshot.offers.iter().any(|offer| {
                    offer.kind != UpdateKind::Lotus && !offer.skipped && !offer.downloaded
                })
            })
    }

    pub(super) async fn stage_automatic_lotus<R: Runtime>(
        &self,
        app: &AppHandle<R>,
    ) -> Result<Option<Arc<SelectedUpdate>>, String> {
        let Some(update) = self.automatic_selection()? else {
            return Ok(None);
        };
        if app.get_webview_window(MENU_ID).is_some() {
            return Ok(None);
        }
        let candidate = &update.candidate;
        self.download_locked(
            candidate.sequence,
            &artifact_identity(candidate)?,
            i18n::active(app),
        )
        .await?;
        Ok(
            (journal::read_downloaded(&self.profile)?.as_ref() == Some(candidate))
                .then_some(update),
        )
    }

    pub(in crate::component_startup) fn can_refresh_in_background<R: Runtime>(
        &self,
        app: &AppHandle<R>,
    ) -> bool {
        let policy = *self.check_policy.borrow();
        policy.auto_lotus
            && policy.hours != 0
            && !self.updates.dialog_open.load(Ordering::Acquire)
            && app.get_webview_window(MENU_ID).is_none()
            && app.get_webview_window("main").is_some_and(|window| {
                matches!(window.is_visible(), Ok(false))
                    || matches!(window.is_minimized(), Ok(true))
            })
    }

    // Return false only while waiting on the local window. Checking its state never calls a registry.
    pub(super) async fn apply_background_lotus<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        update: &SelectedUpdate,
    ) -> Result<bool, String> {
        if self.automatic_selection()?.as_deref() != Some(update)
            || journal::read_downloaded(&self.profile)?.as_ref() != Some(&update.candidate)
        {
            return Ok(true);
        }
        if !self.can_refresh_in_background(app) {
            return Ok(false);
        }
        let journal = Journal::read(&self.profile)?;
        let active = update.validate_transition(&journal)?;
        let settings = self.settings.borrow().clone();
        // A still-listed, paused version can be installed manually, but must never be auto-applied.
        let catalog =
            stable::load_lotus(&settings, |notice| self.updates.report_npm_fallback(notice))
                .await
                .map_err(String::from)?;
        if *self.settings.borrow() != settings {
            return Ok(true);
        }
        let catalog = self
            .record_catalog(UpdateKind::Lotus, catalog, active, Some(&update.candidate))
            .map_err(String::from)?;
        if catalog.recommended().map(|entry| &entry.release) != Some(&update.candidate.lotus)
            || self.automatic_selection()?.as_deref() != Some(update)
        {
            return Ok(true);
        }
        if !self.can_refresh_in_background(app) {
            return Ok(false);
        }
        self.updates.status(Phase::Saving, None);
        if let Err(error) = self
            .refresh_lotus(app, update, i18n::active(app), true)
            .await
        {
            self.updates.status(Phase::Verified, Some(error.clone()));
            return Err(error);
        }
        self.updates.set_selections(Vec::new(), None, &[], None)?;
        self.check().await;
        Ok(true)
    }
}
