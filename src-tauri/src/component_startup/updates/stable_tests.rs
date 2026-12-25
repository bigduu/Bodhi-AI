use super::*;
use crate::bamboo_profile::Profile;
use crate::component_channel::tests::initial_combination;
use crate::component_channel::{
    stable, Asset, BambooRelease, BrowserRuntimeArtifact, LotusRelease,
};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;

async fn direct_profile() -> (tempfile::TempDir, Profile, Combination) {
    let directory = tempfile::tempdir().unwrap();
    let profile = Profile::open(directory.path()).unwrap();
    let mut active = initial_combination().await;
    active.sequence = 200;
    active.bootstrap = false;
    active.producer_release = true;
    active.bamboo = bamboo_release(&active.bamboo, "2026.11.48", "b");
    active.lotus = lotus_release(&active.lotus, "2026.11.34", "c");
    Journal {
        active: Some(active.clone()),
        ..Journal::default()
    }
    .save(&profile)
    .unwrap();
    (directory, profile, active)
}

fn bamboo_release(base: &BambooRelease, version: &str, digest: &str) -> BambooRelease {
    let mut release = base.clone();
    release.version = version.into();
    release.manifest.sha256 = digest.repeat(64);
    for artifact in &mut release.artifacts {
        artifact.browser_runtime = Some(BrowserRuntimeArtifact {
            asset_name: format!("bamboo-browser-runtime-v1-{}.tar.gz", artifact.target),
            archive: Asset {
                sha256: "1".repeat(64),
                size_bytes: 65536,
            },
            receipt_sha256: "2".repeat(64),
        });
    }
    release
}

fn lotus_release(base: &LotusRelease, version: &str, digest: &str) -> LotusRelease {
    let mut release = base.clone();
    release.version = version.into();
    release.manifest_sha256 = digest.repeat(64);
    release
}

fn document<R: Serialize>(revision: u64, recommended: Option<&str>, releases: &[R]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "schemaVersion": 1,
        "revision": revision,
        "recommendedVersion": recommended,
        "releases": releases.iter().map(|release| json!({
            "release": release,
            "changes": ["Approved by Bodhi"]
        })).collect::<Vec<_>>(),
    }))
    .unwrap()
}

#[tokio::test]
async fn native_stable_check_and_apply_confirmation_target_the_raw_catalog_when_unreachable() {
    let (_directory, profile, active) = direct_profile().await;
    let recommended = bamboo_release(&active.bamboo, "2026.11.49", "d");
    let downloaded = producer::bamboo_offer(&active, recommended, Vec::new())
        .unwrap()
        .unwrap();
    journal::save_downloaded(&profile, &downloaded).unwrap();

    // Observe CONNECT targets and simulate transport failure without accessing
    // any external service or relying on the host's proxy or GitHub quota.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let proxy = tokio::spawn(async move {
        while let Ok((connection, _)) = listener.accept().await {
            let mut request_line = String::new();
            BufReader::new(connection)
                .read_line(&mut request_line)
                .await
                .unwrap();
            if let Some(host) = request_line.split_whitespace().nth(1) {
                seen.lock().unwrap().push(host.to_owned());
            }
        }
    });

    let manager = Manager::new(profile.clone()).unwrap();
    manager
        .remember_settings(DownloadSettings {
            proxy_url: Some(proxy_url),
            ..DownloadSettings::default()
        })
        .unwrap();

    assert!(!manager.check().await);
    assert_eq!(
        journal::read_downloaded(&profile).unwrap(),
        Some(downloaded.clone())
    );
    let snapshot = manager.snapshot("0.0.0".into(), Locale::English).unwrap();
    assert!(snapshot
        .offers
        .iter()
        .any(|offer| offer.kind == UpdateKind::Bamboo && offer.downloaded));
    assert_eq!(manager.choose().await.unwrap(), active);

    let update = SelectedUpdate {
        current_sequence: active.sequence,
        current: active.identity(),
        candidate: downloaded,
    };
    assert!(matches!(
        manager
            .reconfirm_selected(&active, &update, Locale::English)
            .await,
        Err(ReleaseCheckError::Unavailable(_))
    ));
    allow_cached_immediate_update(manager.reconfirm_selected(&active, &update, Locale::English))
        .await
        .unwrap();

    let requests = requests.lock().unwrap();
    assert!(requests.len() >= 4, "{requests:?}");
    assert!(
        requests
            .iter()
            .all(|host| host == "raw.githubusercontent.com:443"),
        "{requests:?}"
    );
    proxy.abort();
}

#[tokio::test]
async fn stable_check_offers_each_component_to_a_directly_updated_profile() {
    let (_directory, profile, active) = direct_profile().await;
    let manager = Manager::new(profile.clone()).unwrap();
    let bamboo = bamboo_release(&active.bamboo, "2026.11.49", "d");
    let lotus = lotus_release(&active.lotus, "2026.11.35", "e");
    let bamboo_json = document(1, Some(&bamboo.version), std::slice::from_ref(&bamboo));
    let lotus_json = document(1, Some(&lotus.version), std::slice::from_ref(&lotus));
    assert!(
        manager
            .check_with_catalogs(|_| async {
                (
                    stable::parse_bamboo(&bamboo_json),
                    stable::parse_lotus(&lotus_json),
                )
            })
            .await
    );
    let snapshot = manager.snapshot("0.0.0".into(), Locale::English).unwrap();
    assert_eq!(snapshot.offers.len(), 2);
    assert!(snapshot.display.error.is_none());
    for offer in snapshot.offers {
        let selected = manager
            .updates
            .selected(offer.sequence, &offer.identity, Locale::English)
            .unwrap();
        assert!(selected.candidate.sequence > active.sequence);
        assert!(selected.candidate.producer_release);
        let saved = Journal::read(&profile).unwrap();
        assert_eq!(selected.validate_transition(&saved).unwrap(), &active);
        match offer.kind {
            UpdateKind::Bamboo => {
                assert_eq!(selected.candidate.bamboo, bamboo);
                assert_eq!(selected.candidate.lotus, active.lotus);
                assert_eq!(offer.changes.bamboo, ["Approved by Bodhi"]);
            }
            UpdateKind::Lotus => {
                assert_eq!(selected.candidate.bamboo, active.bamboo);
                assert_eq!(selected.candidate.lotus, lotus);
                assert_eq!(offer.changes.lotus, ["Approved by Bodhi"]);
            }
            UpdateKind::Pair => panic!("independent catalogs offered a pair update"),
        }
    }
    assert_eq!(manager.choose().await.unwrap(), active);

    let older = bamboo_release(&active.bamboo, "2026.11.46", "a");
    let older_json = document(2, Some(&older.version), std::slice::from_ref(&older));
    assert!(
        manager
            .check_with_catalogs(|_| async {
                (
                    stable::parse_bamboo(&older_json),
                    stable::parse_lotus(&lotus_json),
                )
            })
            .await
    );
    let snapshot = manager.snapshot("0.0.0".into(), Locale::English).unwrap();
    assert_eq!(snapshot.offers.len(), 1);
    assert_eq!(snapshot.offers[0].kind, UpdateKind::Lotus);
    assert_eq!(snapshot.offers[0].versions.bamboo, active.bamboo.version);
}

#[tokio::test]
async fn first_catalog_cannot_pin_a_changed_active_release() {
    let (_directory, profile, active) = direct_profile().await;
    let manager = Manager::new(profile.clone()).unwrap();
    let rewritten = bamboo_release(&active.bamboo, &active.bamboo.version, "d");
    let newer = bamboo_release(&active.bamboo, "2026.11.49", "e");
    let lotus = document(
        1,
        Some(&active.lotus.version),
        std::slice::from_ref(&active.lotus),
    );
    let conflicting = document(9, Some(&newer.version), &[rewritten, newer.clone()]);
    assert!(
        !manager
            .check_with_catalogs(|_| async {
                (
                    stable::parse_bamboo(&conflicting),
                    stable::parse_lotus(&lotus),
                )
            })
            .await
    );
    let rejected = manager.snapshot("0.0.0".into(), Locale::English).unwrap();
    assert!(rejected
        .display
        .error
        .unwrap()
        .contains("changed the identity of an admitted version"));
    assert_eq!(manager.choose().await.unwrap(), active);

    let corrected = document(
        9,
        Some(&newer.version),
        &[active.bamboo.clone(), newer.clone()],
    );
    let reopened = Manager::new(profile).unwrap();
    assert!(
        reopened
            .check_with_catalogs(|_| async {
                (
                    stable::parse_bamboo(&corrected),
                    stable::parse_lotus(&lotus),
                )
            })
            .await
    );
    let accepted = reopened.snapshot("0.0.0".into(), Locale::English).unwrap();
    assert_eq!(accepted.offers.len(), 1);
    assert_eq!(accepted.offers[0].versions.bamboo, newer.version);
    assert!(accepted.display.error.is_none());
}

#[tokio::test]
async fn stable_check_withdraws_changed_or_removed_downloads_and_keeps_the_other_offer() {
    let (_directory, profile, active) = direct_profile().await;
    let manager = Manager::new(profile.clone()).unwrap();
    let bamboo = bamboo_release(&active.bamboo, "2026.11.49", "d");
    let mut rewritten = bamboo.clone();
    rewritten.artifacts[0].executable.sha256 = "9".repeat(64);
    let downloaded = producer::bamboo_offer(&active, bamboo.clone(), Vec::new())
        .unwrap()
        .unwrap();
    let lotus = lotus_release(&active.lotus, "2026.11.35", "e");
    let lotus_json = document(1, Some(&lotus.version), std::slice::from_ref(&lotus));

    let original = stable::parse_bamboo(&document(
        1,
        Some(&bamboo.version),
        std::slice::from_ref(&bamboo),
    ))
    .unwrap();
    producer::reconfirm(&original, &bamboo.version, &bamboo).unwrap();

    for (revision, recommendation, releases) in [
        (2, Some(rewritten.version.as_str()), vec![rewritten.clone()]),
        (3, None, Vec::new()),
    ] {
        journal::save_downloaded(&profile, &downloaded).unwrap();
        let bamboo_json = document(revision, recommendation, &releases);
        let rejected = stable::parse_bamboo(&bamboo_json).unwrap();
        assert!(matches!(
            producer::reconfirm(&rejected, &bamboo.version, &bamboo),
            Err(ReleaseCheckError::Rejected(_))
        ));
        assert!(
            manager
                .check_with_catalogs(|_| async {
                    (
                        stable::parse_bamboo(&bamboo_json),
                        stable::parse_lotus(&lotus_json),
                    )
                })
                .await
        );
        assert!(journal::read_downloaded(&profile).unwrap().is_none());
        let snapshot = manager.snapshot("0.0.0".into(), Locale::English).unwrap();
        assert_eq!(snapshot.offers.len(), 1);
        assert_eq!(snapshot.offers[0].kind, UpdateKind::Lotus);
        assert!(snapshot.display.error.unwrap().contains("Bamboo"));

        if recommendation.is_some() {
            // Removing the old download must never make this rewritten
            // version a fresh offer on a later check of the same catalog.
            assert!(
                manager
                    .check_with_catalogs(|_| async {
                        (
                            stable::parse_bamboo(&bamboo_json),
                            stable::parse_lotus(&lotus_json),
                        )
                    })
                    .await
            );
            let rechecked = manager.snapshot("0.0.0".into(), Locale::English).unwrap();
            assert_eq!(rechecked.offers.len(), 1);
            assert_eq!(rechecked.offers[0].kind, UpdateKind::Lotus);
        }
    }

    assert!(
        manager
            .check_with_catalogs(|_| async {
                (
                    Err(ReleaseCheckError::Unavailable("catalog unavailable".into())),
                    stable::parse_lotus(&lotus_json),
                )
            })
            .await
    );
    let snapshot = manager.snapshot("0.0.0".into(), Locale::English).unwrap();
    assert_eq!(snapshot.offers.len(), 1);
    assert_eq!(snapshot.offers[0].kind, UpdateKind::Lotus);
    assert!(snapshot.display.error.unwrap().contains("Bamboo"));
}

#[tokio::test]
async fn reopened_updater_rejects_replayed_and_rewritten_catalog_revisions() {
    let (_directory, profile, active) = direct_profile().await;
    let approved = document(
        4,
        Some(&active.bamboo.version),
        std::slice::from_ref(&active.bamboo),
    );
    let lotus = lotus_release(&active.lotus, "2026.11.35", "e");
    let lotus_json = document(1, Some(&lotus.version), std::slice::from_ref(&lotus));
    let manager = Manager::new(profile.clone()).unwrap();
    assert!(
        manager
            .check_with_catalogs(|_| async {
                (
                    stable::parse_bamboo(&approved),
                    stable::parse_lotus(&lotus_json),
                )
            })
            .await
    );
    let snapshot = manager.snapshot("0.0.0".into(), Locale::English).unwrap();
    assert!(snapshot.display.error.is_none());
    let approved_lotus = &snapshot.offers[0];
    let downloaded = manager
        .updates
        .selected(
            approved_lotus.sequence,
            &approved_lotus.identity,
            Locale::English,
        )
        .unwrap()
        .candidate
        .clone();
    journal::save_downloaded(&profile, &downloaded).unwrap();

    let reopened = Manager::new(profile.clone()).unwrap();
    let bamboo = bamboo_release(&active.bamboo, "2026.11.49", "d");
    let rewritten = bamboo_release(&active.bamboo, &active.bamboo.version, "d");
    for (revision, release, expected_error) in [
        (3, &bamboo, "older revision"),
        (4, &bamboo, "changed an existing revision"),
        (5, &rewritten, "changed the identity of an admitted version"),
    ] {
        let conflicting = document(
            revision,
            Some(&release.version),
            std::slice::from_ref(release),
        );
        assert!(
            !reopened
                .check_with_catalogs(|_| async {
                    (
                        stable::parse_bamboo(&conflicting),
                        stable::parse_lotus(&lotus_json),
                    )
                })
                .await
        );
        let snapshot = reopened.snapshot("0.0.0".into(), Locale::English).unwrap();
        assert_eq!(snapshot.offers.len(), 1);
        assert_eq!(snapshot.offers[0].kind, UpdateKind::Lotus);
        assert!(snapshot.offers[0].downloaded);
        assert!(snapshot.display.error.unwrap().contains(expected_error));
        assert_eq!(
            journal::read_downloaded(&profile).unwrap().as_ref(),
            Some(&downloaded)
        );
    }
}

#[tokio::test]
async fn apply_reconfirmation_invalidates_a_withdrawn_download_before_an_offline_retry() {
    let (_directory, profile, active) = direct_profile().await;
    let manager = Manager::new(profile.clone()).unwrap();
    let bamboo = bamboo_release(&active.bamboo, "2026.11.49", "d");
    let approved = document(1, Some(&bamboo.version), std::slice::from_ref(&bamboo));
    let no_lotus = document::<LotusRelease>(1, None, &[]);
    assert!(
        manager
            .check_with_catalogs(|_| async {
                (
                    stable::parse_bamboo(&approved),
                    stable::parse_lotus(&no_lotus),
                )
            })
            .await
    );
    let snapshot = manager.snapshot("0.0.0".into(), Locale::English).unwrap();
    let offer = &snapshot.offers[0];
    let update = manager
        .updates
        .selected(offer.sequence, &offer.identity, Locale::English)
        .unwrap();
    journal::save_downloaded(&profile, &update.candidate).unwrap();
    let journal = Journal::read(&profile).unwrap();
    assert!(manager
        .downloaded_update(offer.sequence, &offer.identity, &journal, Locale::English)
        .is_ok());

    let withdrawn = document::<BambooRelease>(2, None, &[]);
    assert!(matches!(
        manager
            .reconfirm_stable(
                &update,
                &active,
                Locale::English,
                |_| async { stable::parse_bamboo(&withdrawn) },
                |_| async { panic!("Bamboo apply queried the Lotus catalog") },
            )
            .await,
        Err(ReleaseCheckError::Rejected(_))
    ));
    assert!(journal::read_downloaded(&profile).unwrap().is_none());
    assert_eq!(
        manager
            .downloaded_update(offer.sequence, &offer.identity, &journal, Locale::English)
            .err()
            .as_deref(),
        Some(Locale::English.text("updates.downloadRequired")),
    );
}

#[tokio::test]
async fn automatic_lotus_is_opt_in_and_only_stages_the_active_recommendation() {
    let (_directory, profile, active) = direct_profile().await;
    std::fs::write(
        profile.state_dir.join("component-check-interval-v1.json"),
        "7",
    )
    .unwrap();
    let manager = Manager::new(profile.clone()).unwrap();
    let legacy = manager.snapshot("0.0.0".into(), Locale::English).unwrap();
    assert_eq!(legacy.auto_check_hours, 7);
    assert!(!legacy.auto_lotus);
    let bamboo = bamboo_release(&active.bamboo, "2026.11.49", "d");
    let lotus = lotus_release(&active.lotus, "2026.11.35", "e");
    let bamboo_json = document(1, Some(&bamboo.version), std::slice::from_ref(&bamboo));
    let lotus_json = document(1, Some(&lotus.version), std::slice::from_ref(&lotus));
    manager
        .check_with_catalogs(|_| async {
            (
                stable::parse_bamboo(&bamboo_json),
                stable::parse_lotus(&lotus_json),
            )
        })
        .await;
    assert!(manager.automatic_selection().unwrap().is_none());
    manager.remember_check_policy(1, true).unwrap();
    assert!(
        Manager::new(profile.clone())
            .unwrap()
            .check_policy
            .borrow()
            .auto_lotus
    );
    let update = manager.automatic_selection().unwrap().unwrap();
    assert_eq!(update.candidate.bamboo, active.bamboo);
    assert_eq!(update.candidate.lotus, lotus);
    assert_eq!(
        manager
            .snapshot(String::new(), Locale::English)
            .unwrap()
            .offers
            .len(),
        2
    );
    let other = producer::bamboo_offer(&active, bamboo, vec![])
        .unwrap()
        .unwrap();
    journal::save_downloaded(&profile, &other).unwrap();
    assert!(manager.automatic_selection().unwrap().is_none());
    assert_eq!(journal::read_downloaded(&profile).unwrap(), Some(other));
    journal::save_downloaded(&profile, &update.candidate).unwrap();
    assert_eq!(
        manager.take_new_reminders(Locale::English, Presentation::Background),
        ["Bamboo 2026.11.49"]
    );
    assert!(manager.automatic_selection().unwrap().is_some());
    journal::save_skipped(&profile, &[update.candidate.identity()]).unwrap();
    assert!(manager.automatic_selection().unwrap().is_none());
    journal::save_skipped(&profile, &[]).unwrap();
    assert!(manager.automatic_selection().unwrap().is_some());
    let paused = document(2, None, std::slice::from_ref(&lotus));
    manager
        .check_with_catalogs(|_| async {
            (
                stable::parse_bamboo(&bamboo_json),
                stable::parse_lotus(&paused),
            )
        })
        .await;
    assert!(manager.automatic_selection().unwrap().is_none());
    assert_eq!(
        journal::read_downloaded(&profile).unwrap().as_ref(),
        Some(&update.candidate)
    );
    manager.remember_check_policy(0, true).unwrap();
    let reopened = Manager::new(profile.clone()).unwrap();
    let manual = reopened.snapshot("0.0.0".into(), Locale::English).unwrap();
    assert!(!manual.auto_lotus);
    assert_eq!(manual.auto_check_hours, 0);
    assert_eq!(Journal::read(&profile).unwrap().active, Some(active));
}

#[tokio::test]
async fn automatic_lotus_never_uses_a_withdrawn_or_offline_offer() {
    let (_directory, profile, active) = direct_profile().await;
    let manager = Manager::new(profile.clone()).unwrap();
    manager.remember_check_policy(1, true).unwrap();
    let lotus = lotus_release(&active.lotus, "2026.11.35", "e");
    let lotus_json = document(1, Some(&lotus.version), std::slice::from_ref(&lotus));
    let bamboo_json = document(1, None, std::slice::from_ref(&active.bamboo));
    manager
        .check_with_catalogs(|_| async {
            (
                stable::parse_bamboo(&bamboo_json),
                stable::parse_lotus(&lotus_json),
            )
        })
        .await;
    let update = manager.automatic_selection().unwrap().unwrap();
    journal::save_downloaded(&profile, &update.candidate).unwrap();
    manager
        .check_with_catalogs(|_| async {
            (
                stable::parse_bamboo(&bamboo_json),
                Err(ReleaseCheckError::Unavailable("offline".into())),
            )
        })
        .await;
    assert!(manager.automatic_selection().unwrap().is_none());
    let withdrawn = document(2, None, std::slice::from_ref(&active.lotus));
    manager
        .check_with_catalogs(|_| async {
            (
                stable::parse_bamboo(&bamboo_json),
                stable::parse_lotus(&withdrawn),
            )
        })
        .await;
    assert!(manager.automatic_selection().unwrap().is_none());
    assert!(journal::read_downloaded(&profile).unwrap().is_none());
    assert!(Journal::read(&profile).unwrap().queued.is_none());
}

#[tokio::test]
async fn reminder_same_offer_after_restart() {
    let (_directory, profile, active) = direct_profile().await;
    let bamboo = bamboo_release(&active.bamboo, "2026.11.49", "d");
    let lotus = lotus_release(&active.lotus, "2026.11.35", "e");
    let bamboo_json = document(1, Some(&bamboo.version), std::slice::from_ref(&bamboo));
    let lotus_json = document(1, Some(&lotus.version), std::slice::from_ref(&lotus));
    let mut reminders = 0;
    for _ in 0..3 {
        let manager = Manager::new(profile.clone()).unwrap();
        let remind = manager
            .check_with_catalogs(|_| async {
                (
                    stable::parse_bamboo(&bamboo_json),
                    stable::parse_lotus(&lotus_json),
                )
            })
            .await;
        assert!(remind);
        let new = manager.take_new_reminders(Locale::English, Presentation::Background);
        if !new.is_empty() {
            assert_eq!(new, ["Bamboo 2026.11.49", "Lotus Next 2026.11.35"]);
            reminders += 1;
        }
        assert!(manager
            .take_new_reminders(Locale::English, Presentation::Background)
            .is_empty());
        let snapshot = manager.snapshot("0.0.0".into(), Locale::English).unwrap();
        assert_eq!(snapshot.offers.len(), 2);
    }
    assert_eq!(reminders, 1);
}

#[tokio::test]
async fn reminder_tracks_the_offered_component_across_peer_changes_and_offline_checks() {
    let (_dir, profile, mut active) = direct_profile().await;
    let manager = Manager::new(profile.clone()).unwrap();
    let bamboo = bamboo_release(&active.bamboo, "2026.11.49", "d");
    let bamboo_json = document(1, Some(&bamboo.version), std::slice::from_ref(&bamboo));
    let lotus = lotus_release(&active.lotus, "2026.11.35", "e");
    let lotus_json = document(1, Some(&lotus.version), std::slice::from_ref(&lotus));
    let check_bamboo = |_| async {
        (
            stable::parse_bamboo(&bamboo_json),
            Err(ReleaseCheckError::Unavailable("offline".into())),
        )
    };
    assert!(manager.check_with_catalogs(check_bamboo).await);
    assert_eq!(
        manager.take_new_reminders(Locale::English, Presentation::Background),
        ["Bamboo 2026.11.49"]
    );
    manager
        .check_with_catalogs(|_| async {
            (
                stable::parse_bamboo(&bamboo_json),
                stable::parse_lotus(&lotus_json),
            )
        })
        .await;
    assert_eq!(
        manager.take_new_reminders(Locale::English, Presentation::Background),
        ["Lotus Next 2026.11.35"]
    );
    active.lotus = lotus;
    active.sequence += 2;
    Journal {
        active: Some(active),
        ..Journal::default()
    }
    .save(&profile)
    .unwrap();
    assert!(manager.check_with_catalogs(check_bamboo).await);
    assert!(manager
        .take_new_reminders(Locale::English, Presentation::Background)
        .is_empty());

    let newer = bamboo_release(&bamboo, "2026.11.50", "f");
    let revision = document(2, Some(&newer.version), &[bamboo, newer.clone()]);
    assert!(
        manager
            .check_with_catalogs(|_| async {
                (
                    stable::parse_bamboo(&revision),
                    stable::parse_lotus(&lotus_json),
                )
            })
            .await
    );
    assert_eq!(
        manager.take_new_reminders(Locale::English, Presentation::Background),
        ["Bamboo 2026.11.50"]
    );
}

#[tokio::test]
async fn reminder_respects_skips_and_keeps_the_offer_available_on_storage_error() {
    let (_dir, profile, active) = direct_profile().await;
    let manager = Manager::new(profile.clone()).unwrap();
    let bamboo = bamboo_release(&active.bamboo, "2026.11.49", "d");
    let candidate = producer::bamboo_offer(&active, bamboo.clone(), vec![])
        .unwrap()
        .unwrap();
    let bamboo_json = document(1, Some(&bamboo.version), std::slice::from_ref(&bamboo));
    let check = |_| async {
        (
            stable::parse_bamboo(&bamboo_json),
            Err(ReleaseCheckError::Unavailable("offline".into())),
        )
    };
    journal::save_skipped(&profile, &[candidate.identity()]).unwrap();
    assert!(!manager.check_with_catalogs(check).await);
    assert!(manager
        .take_new_reminders(Locale::English, Presentation::Background)
        .is_empty());
    journal::save_skipped(&profile, &[]).unwrap();
    assert!(manager.check_with_catalogs(check).await);
    let notice_file = profile.state_dir.join("component-reminders-v1.json");
    std::fs::write(&notice_file, b"bad json").unwrap();
    assert!(manager
        .take_new_reminders(Locale::English, Presentation::Background)
        .is_empty());
    let snapshot = manager.snapshot(String::new(), Locale::English).unwrap();
    assert_eq!(snapshot.offers.len(), 1);
    assert!(!snapshot.offers[0].skipped);
    std::fs::remove_file(notice_file).unwrap();
    assert_eq!(
        manager.take_new_reminders(Locale::English, Presentation::Background),
        ["Bamboo 2026.11.49"]
    );
    assert!(journal::read_skipped(&profile).unwrap().is_empty());
    assert!(journal::read_downloaded(&profile).unwrap().is_none());
}

#[tokio::test]
async fn viewing_an_offer_during_a_legacy_snooze_prevents_a_later_popup() {
    let (_directory, profile, active) = direct_profile().await;
    let mut journal = Journal::read(&profile).unwrap();
    journal.remind_after = Some(Utc::now().timestamp() + 1800);
    journal.save(&profile).unwrap();
    let bamboo = bamboo_release(&active.bamboo, "2026.11.49", "d");
    let catalog = document(1, Some(&bamboo.version), std::slice::from_ref(&bamboo));
    let check = |_| async {
        (
            stable::parse_bamboo(&catalog),
            Err(ReleaseCheckError::Unavailable("offline".into())),
        )
    };
    let manager = Manager::new(profile.clone()).unwrap();
    assert!(manager.check_with_catalogs(check).await);
    assert!(manager
        .take_new_reminders(Locale::English, Presentation::Background)
        .is_empty());
    assert!(!profile
        .state_dir
        .join("component-reminders-v1.json")
        .exists());
    assert!(manager
        .take_new_reminders(Locale::English, Presentation::UpdatesWindow)
        .is_empty());
    journal.remind_after = None;
    journal.save(&profile).unwrap();
    let reopened = Manager::new(profile).unwrap();
    assert!(reopened.check_with_catalogs(check).await);
    assert!(reopened
        .take_new_reminders(Locale::English, Presentation::Background)
        .is_empty());
    assert_eq!(
        reopened
            .snapshot(String::new(), Locale::English)
            .unwrap()
            .offers
            .len(),
        1
    );
}

#[tokio::test]
async fn npm_offers_pin_identities_across_restarts_without_advancing_legacy_revisions() {
    let (_dir, profile, active) = direct_profile().await;
    let lotus = lotus_release(&active.lotus, "2026.11.35", "d");
    let version = semver::Version::parse(&lotus.version).unwrap();
    let manager = Manager::new(profile.clone()).unwrap();
    let record = |manager: &Manager, catalog| {
        manager.record_catalog(UpdateKind::Lotus, catalog, &active, None)
    };
    let legacy = |revision| {
        stable::parse_lotus(&document(
            revision,
            None,
            std::slice::from_ref(&active.lotus),
        ))
        .unwrap()
    };
    record(&manager, legacy(7)).unwrap();
    let npm = |release| {
        StableCatalog::from_npm(
            (
                version.clone(),
                stable::StableEntry {
                    release,
                    changes: vec!["From npm".into()],
                },
            ),
            None,
        )
        .unwrap()
    };
    record(&manager, npm(lotus.clone())).unwrap();
    let reopened = Manager::new(profile).unwrap();
    assert!(record(&reopened, legacy(6)).is_err());
    record(&reopened, legacy(7)).unwrap();
    let changed = lotus_release(&lotus, &lotus.version, "e");
    assert!(record(&reopened, npm(changed)).is_err());
    record(&reopened, npm(lotus)).unwrap();
}

#[tokio::test]
#[ignore = "requires npm and an older installed combination in BODHI_NPM_PROOF/active.json"]
async fn live_npm_independent_offers_pass_native_compatibility() {
    let dir = PathBuf::from(std::env::var_os("BODHI_NPM_PROOF").unwrap());
    let active: Combination =
        serde_json::from_slice(&std::fs::read(dir.join("active.json")).unwrap()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let profile = Profile::open(root.path()).unwrap();
    Journal {
        active: Some(active.clone()),
        ..Default::default()
    }
    .save(&profile)
    .unwrap();
    let manager = Manager::new(profile).unwrap();
    manager
        .remember_settings(DownloadSettings {
            source: DownloadSource::Npm,
            proxy_url: std::env::var("BODHI_NPM_TEST_PROXY").ok(),
            ..Default::default()
        })
        .unwrap();
    manager.check().await;
    let snapshot = manager.snapshot("0.0.0".into(), Locale::English).unwrap();
    assert!(
        snapshot.display.error.is_none(),
        "{:?}",
        snapshot.display.error
    );
    assert_eq!(snapshot.offers.len(), 2);
    manager.prepare(&active).await.unwrap();
    for offer in snapshot.offers {
        let update = manager
            .updates
            .selected(offer.sequence, &offer.identity, Locale::English)
            .unwrap();
        match offer.kind {
            UpdateKind::Bamboo => assert_eq!(update.candidate.lotus, active.lotus),
            UpdateKind::Lotus => assert_eq!(update.candidate.bamboo, active.bamboo),
            UpdateKind::Pair => panic!("Expected independent offers"),
        }
        manager
            .reconfirm_selected(&active, &update, Locale::English)
            .await
            .unwrap();
        manager
            .prepare_update(&active, &update.candidate)
            .await
            .unwrap();
        eprintln!(
            "Verified Bamboo {} and Lotus {}",
            update.candidate.bamboo.version, update.candidate.lotus.version
        );
    }
}
