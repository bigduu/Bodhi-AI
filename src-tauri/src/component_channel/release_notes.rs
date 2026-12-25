//! Optional presentation data. Never mutate the selected update or its checkpoints.
use super::{
    hex, npm, producer_client, read_limited, stable, Combination, DownloadSettings, UpdateKind,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Notes {
    changes: Vec<String>,
    comparison: Option<String>,
    total: Option<usize>,
}

struct Comparison<'a> {
    repository: &'static str,
    from: &'a str,
    to: &'a str,
}

impl<'a> Comparison<'a> {
    fn new(active: &'a Combination, target: &'a Combination) -> Result<Self, String> {
        let (repository, from, to) = match target.update_kind(active) {
            Some(UpdateKind::Bamboo) => (
                "Bamboo-agent",
                &active.bamboo.source_revision,
                &target.bamboo.source_revision,
            ),
            Some(UpdateKind::Lotus) => (
                "lotus-next",
                &active.lotus.source_revision,
                &target.lotus.source_revision,
            ),
            _ => return Err("Expected a single component update".into()),
        };
        if !hex(from, 40) || !hex(to, 40) || from == to {
            return Err("No distinct release revisions".into());
        }
        Ok(Self {
            repository,
            from,
            to,
        })
    }

    fn path(&self) -> String {
        format!(
            "bigduu/{}/compare/{}...{}",
            self.repository, self.from, self.to
        )
    }

    async fn fetch(&self, settings: &DownloadSettings) -> Option<Summary> {
        // Anonymous, fixed-origin read. The Bamboo credential is scoped to its
        // own connection test and must never accompany comparisons.
        let client = producer_client(settings, "Release notes").ok()?;
        let url = format!("https://api.github.com/repos/{}", self.path())
            .parse()
            .ok()?;
        let bytes = read_limited(&client, url, 4 * 1024 * 1024, "Release notes")
            .await
            .ok()?;
        self.summarize(&bytes)
    }

    fn summarize(&self, bytes: &[u8]) -> Option<Summary> {
        let data: Response = serde_json::from_slice(bytes).ok()?;
        if data.base_commit.sha != self.from
            || data.commits.last()?.sha != self.to
            || data.total_commits < data.commits.len()
        {
            return None;
        }
        let changes = data
            .commits
            .iter()
            .rev()
            .filter(|entry| entry.parents.len() <= 1)
            .filter_map(|entry| entry.commit.message.lines().next())
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(20)
            .map(|line| line.chars().take(400).collect())
            .collect();
        Some(Summary {
            changes,
            total: data.total_commits,
        })
    }
}

#[derive(Deserialize)]
struct Response {
    base_commit: Revision,
    total_commits: usize,
    commits: Vec<Commit>,
}

#[derive(Deserialize)]
struct Revision {
    sha: String,
}

#[derive(Deserialize)]
struct Commit {
    sha: String,
    parents: Vec<serde::de::IgnoredAny>,
    commit: Message,
}

#[derive(Deserialize)]
struct Message {
    message: String,
}

struct Summary {
    changes: Vec<String>,
    total: usize,
}

fn matching_changes<T: PartialEq>(
    catalog: &stable::StableCatalog<T>,
    version: &str,
    release: &T,
) -> Option<Vec<String>> {
    let entry = catalog.find(version)?;
    (&entry.release == release && !entry.changes.is_empty()).then(|| entry.changes.clone())
}

async fn catalog_notes(
    settings: &DownloadSettings,
    target: &Combination,
    kind: UpdateKind,
) -> Option<Vec<String>> {
    let file = match kind {
        UpdateKind::Bamboo => stable::NPM_BAMBOO,
        UpdateKind::Lotus => stable::NPM_LOTUS,
        UpdateKind::Pair => return None,
    };
    let [bytes] = npm::load_catalog_files(settings, [file], |_| {})
        .await
        .ok()??;
    match kind {
        UpdateKind::Bamboo => matching_changes(
            &stable::parse_bamboo(&bytes).ok()?,
            &target.bamboo.version,
            &target.bamboo,
        ),
        UpdateKind::Lotus => matching_changes(
            &stable::parse_lotus(&bytes).ok()?,
            &target.lotus.version,
            &target.lotus,
        ),
        UpdateKind::Pair => None,
    }
}

pub(crate) async fn load(
    settings: &DownloadSettings,
    active: &Combination,
    target: &Combination,
) -> Result<Notes, String> {
    let kind = target.update_kind(active).ok_or("No component update")?;
    let catalog = tokio::time::timeout(
        Duration::from_secs(4),
        catalog_notes(settings, target, kind),
    )
    .await;
    if let Ok(Some(changes)) = catalog {
        return Ok(Notes {
            changes,
            comparison: None,
            total: None,
        });
    }
    let comparison = Comparison::new(active, target)?;
    let summary = tokio::time::timeout(Duration::from_secs(10), comparison.fetch(settings))
        .await
        .ok()
        .flatten();
    Ok(Notes {
        comparison: Some(format!("https://github.com/{}", comparison.path())),
        total: summary.as_ref().map(|s| s.total),
        changes: summary.map(|s| s.changes).unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component_channel::tests::initial_combination;
    use serde_json::json;

    #[tokio::test]
    async fn only_compare_the_selected_component_and_its_exact_revisions() {
        let active = initial_combination().await;
        let mut target = active.clone();
        assert!(Comparison::new(&active, &target).is_err());
        target.lotus.source_revision = "b".repeat(40);
        let lotus = Comparison::new(&active, &target).unwrap();
        assert_eq!(
            lotus.path(),
            format!(
                "bigduu/lotus-next/compare/{}...{}",
                active.lotus.source_revision,
                "b".repeat(40)
            )
        );
        target.bamboo.source_revision = "a".repeat(40);
        assert!(Comparison::new(&active, &target).is_err());
        target.lotus = active.lotus.clone();
        let bamboo = Comparison::new(&active, &target).unwrap();
        assert_eq!(
            bamboo.path(),
            format!(
                "bigduu/Bamboo-agent/compare/{}...{}",
                active.bamboo.source_revision,
                "a".repeat(40)
            )
        );
        target.bamboo.source_revision = "../main".into();
        assert!(Comparison::new(&active, &target).is_err());
    }

    #[tokio::test]
    async fn npm_notes_require_the_exact_release_even_when_retained() {
        let [mut older, latest] = crate::component_channel::tests::lotus_fixtures().await;
        let document = json!({
            "schemaVersion": 1, "revision": 1, "recommendedVersion": latest.version,
            "releases": [
                {"release": older, "changes": ["Retained change"]},
                {"release": latest, "changes": []}
            ]
        });
        let catalog = stable::parse_lotus(&serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(
            matching_changes(&catalog, &older.version, &older).unwrap(),
            ["Retained change"]
        );
        assert!(matching_changes(&catalog, &latest.version, &latest).is_none());
        older.manifest_sha256 = "d".repeat(64);
        assert!(matching_changes(&catalog, &older.version, &older).is_none());
    }

    #[test]
    fn bound_recent_subjects_and_reject_mismatched_results() {
        let comparison = Comparison {
            repository: "lotus-next",
            from: "base",
            to: "tip",
        };
        let mut commits: Vec<_> = (1..=25).map(|n| json!({
            "sha": n.to_string(), "parents":[{}], "commit":{"message":format!("Change {n}\n\nBody")}
        })).collect();
        commits.push(json!({"sha":"tip","parents":[{},{}],"commit":{"message":"Merge"}}));
        let mut response =
            json!({"base_commit":{"sha":"base"},"total_commits":70,"commits":commits});
        let read = |v: &serde_json::Value| comparison.summarize(&serde_json::to_vec(v).unwrap());
        let summary = read(&response).unwrap();
        assert_eq!(summary.total, 70);
        assert_eq!(summary.changes.len(), 20);
        assert_eq!(summary.changes[0], "Change 25");
        response["commits"][25]["sha"] = json!("other");
        assert!(read(&response).is_none());
        response["commits"][25]["sha"] = json!("tip");
        response["base_commit"]["sha"] = json!("other");
        assert!(read(&response).is_none());
        assert!(comparison.summarize(b"{}").is_none());
    }

    #[tokio::test]
    #[ignore = "requires npm, GitHub and an older BODHI_NPM_PROOF/active.json"]
    async fn live_direct_npm_offers_have_readable_changes() {
        use crate::component_channel::producer;
        use crate::component_download::DownloadSource;
        let dir = std::path::PathBuf::from(std::env::var_os("BODHI_NPM_PROOF").unwrap());
        let active: Combination =
            serde_json::from_slice(&std::fs::read(dir.join("active.json")).unwrap()).unwrap();
        let settings = DownloadSettings {
            source: DownloadSource::Npm,
            ..Default::default()
        };
        let bamboo = npm::discovery::bamboo(&settings, None, |_| {}).await;
        let lotus = npm::discovery::lotus(&settings, &active.lotus.version, None, |_| {}).await;
        let discovery = producer::discover(bamboo, lotus, &active, None, false, None, None);
        assert!(discovery.failures.is_empty(), "{:?}", discovery.failures);
        assert_eq!(discovery.offers.len(), 2);
        for target in discovery.offers {
            let notes = load(&settings, &active, &target).await.unwrap();
            eprintln!(
                "Bamboo {}, Lotus {}: {} changes",
                target.bamboo.version,
                target.lotus.version,
                notes.changes.len()
            );
            assert!(!notes.changes.is_empty());
        }
    }
}
