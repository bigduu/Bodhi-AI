//! Compare the same pinned npm archive on each transport. No probe may
//! determine a version, digest, destination path or persisted preference.
use super::{identity_encoding, valid_range, Client, DownloadSettings, DownloadSource, Url};
use futures_util::{stream::FuturesUnordered, StreamExt};
use reqwest::header::{ACCEPT_ENCODING, RANGE};
use reqwest::StatusCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::time::{timeout, Instant};

const MIRRORS: [(DownloadSource, &str); 2] = [
    (
        DownloadSource::Tencent,
        "https://mirrors.cloud.tencent.com/npm",
    ),
    (DownloadSource::NpmMirror, super::NPM_MIRROR),
];
const WINDOW: Duration = Duration::from_millis(1250);
const SAMPLE: u64 = 8192;
const OFFICIAL: usize = 0;

pub(super) struct Route {
    pub client: Client,
    pub url: Url,
    pub source: Option<DownloadSource>,
}

impl Route {
    fn new(
        settings: &DownloadSettings,
        official: &Url,
        url: Url,
        source: Option<DownloadSource>,
    ) -> Result<Self, String> {
        Ok(Self {
            client: settings.artifact_client(official, &url)?,
            url,
            source,
        })
    }

    // Some registries ignore Range. Stop after the sample even on HTTP 200.
    pub(super) async fn sample(&self, total: u64) -> Option<Duration> {
        let start = Instant::now();
        let end = total.min(SAMPLE);
        let mut response = self
            .client
            .get(self.url.clone())
            .header(ACCEPT_ENCODING, "identity")
            .header(RANGE, format!("bytes=0-{}", end - 1))
            .send()
            .await
            .ok()?;
        let length = match response.status() {
            StatusCode::PARTIAL_CONTENT if valid_range(&response, 0, end, total) => end,
            StatusCode::OK => total,
            _ => return None,
        };
        if !identity_encoding(&response)
            || response.content_length().is_some_and(|size| size != length)
        {
            return None;
        }
        let mut received = 0;
        let magic = [0x1f, 0x8b, 0x08];
        while received < end {
            let chunk = response.chunk().await.ok()??;
            if received < 3 {
                let header = &magic[received as usize..];
                if !chunk
                    .iter()
                    .zip(header)
                    .all(|(actual, expected)| actual == expected)
                {
                    return None;
                }
            }
            received += chunk.len() as u64;
        }
        Some(start.elapsed())
    }
}

type Samples = [Option<Duration>; 3];

async fn round(routes: &[Route], total: u64) -> Samples {
    let mut pending = routes
        .iter()
        .enumerate()
        .map(|(index, route)| async move {
            (
                index,
                timeout(WINDOW, route.sample(total)).await.ok().flatten(),
            )
        })
        .collect::<FuturesUnordered<_>>();
    let mut samples = [None; 3];
    while let Some((i, value)) = pending.next().await {
        samples[i] = value;
        // A pending mirror cannot beat an official response that already won.
        if i == OFFICIAL && value.is_some() && samples[1..].iter().all(Option::is_none) {
            break;
        }
    }
    log::debug!("Component HTTPS probe times (npm, Tencent Cloud, npmmirror): {samples:?}");
    samples
}

fn winner(samples: Samples) -> usize {
    let Some((index, best)) = samples
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(i, sample)| sample.map(|d| (i, d)))
        .min_by_key(|p| p.1)
    else {
        return OFFICIAL;
    };
    // A near tie between the mirrors is also inconclusive.
    if samples[OFFICIAL].is_some_and(|official| {
        best + Duration::from_millis(80) > official || best * 4 > official * 3
    }) || samples
        .iter()
        .enumerate()
        .skip(1)
        .any(|(i, t)| i != index && t.is_some_and(|other| other < best + Duration::from_millis(20)))
    {
        return OFFICIAL;
    }
    index
}

fn choose(first: Samples, second: Samples) -> usize {
    let candidate = winner(first);
    if first[OFFICIAL].is_some() != second[OFFICIAL].is_some() || candidate != winner(second) {
        return OFFICIAL;
    }
    candidate
}

pub(super) async fn plan(
    settings: &DownloadSettings,
    official: &Url,
    total: u64,
    complete: bool,
) -> Result<Vec<Route>, String> {
    let (url, source) = settings.route(official)?;
    let mut routes = vec![Route::new(settings, official, url, source)?];
    // A new platform tarball may reach npm before the mirror CDN. Keep
    // the same approved archive identity and retry directly without probing.
    if !complete && source == Some(DownloadSource::NpmMirror) {
        routes.push(Route::new(
            settings,
            official,
            official.clone(),
            Some(DownloadSource::Npm),
        )?);
        return Ok(routes);
    }
    if complete
        || settings.source != DownloadSource::Auto
        || source != Some(DownloadSource::Npm)
        || !official.path().starts_with("/@bigduu/")
        || !official.path().ends_with(".tgz")
    {
        return Ok(routes);
    }
    for (label, base) in MIRRORS {
        let url =
            Url::parse(&format!("{base}{}", official.path())).map_err(|_| "Invalid npm mirror")?;
        routes.push(Route::new(settings, official, url, Some(label))?);
    }
    let first = round(&routes, total).await;
    // No second round can establish two clear mirror wins after an official win.
    if winner(first) != OFFICIAL {
        let choice = choose(first, round(&routes, total).await);
        if choice != OFFICIAL {
            let best = routes.remove(choice);
            routes.insert(0, best);
        }
    }
    log::info!(
        "Component download selected {:?} for {}",
        routes[0].source,
        official.path()
    );
    Ok(routes)
}

/// A connected origin can keep a socket alive without delivering useful data.
/// Only abandon it when another route is available. The final route retains
/// normal retries even for very slow links.
pub(super) async fn download(
    route: &Route,
    file: &mut std::fs::File,
    total: u64,
    progress: &mut (impl FnMut(Option<DownloadSource>, u64, u64) + Send),
    parallel: bool,
    has_alternative: bool,
) -> Result<bool, super::AssetDownloadError> {
    let mut before = file.metadata().map_err(|e| e.to_string())?.len();
    let received = AtomicU64::new(before);
    let mut report = |current| {
        received.store(current, Ordering::Relaxed);
        progress(route.source, current, total);
    };
    let transfer = super::transfer_asset(
        &route.client,
        &route.url,
        file,
        total,
        &mut report,
        parallel,
    );
    if !has_alternative {
        return transfer.await;
    }
    tokio::pin!(transfer);
    loop {
        if let Ok(result) = timeout(Duration::from_secs(25), &mut transfer).await {
            return result;
        }
        let current = received.load(Ordering::Relaxed);
        if current >= before && current - before < 256 * 1024 {
            return Err("Component download stalled".into());
        }
        before = current;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn times(values: [u64; 3]) -> Samples {
        values.map(|ms| (ms != 0).then(|| Duration::from_millis(ms)))
    }

    #[test]
    fn only_repeatable_clear_wins_select_a_mirror() {
        let fast = times([500, 130, 280]);
        assert_eq!(choose(fast, times([420, 180, 320])), 1);
        assert_eq!(choose(times([800, 440, 190]), times([720, 480, 230])), 2);
        assert_eq!(choose(times([0, 0, 110]), times([0, 0, 260])), 2);
        for uncertain in [
            [410, 330, 0],
            [120, 60, 0],
            [500, 100, 105],
            [500, 80, 80],
            [100, 0, 0],
            [0, 0, 0],
            [0, 210, 212],
            [100, 120, 110],
        ] {
            let samples = times(uncertain);
            assert_eq!(choose(samples, samples), OFFICIAL, "{uncertain:?}");
        }
        for changed in [[500, 200, 40], [100, 60, 500], [0, 70, 200], [500, 0, 0]] {
            assert_eq!(choose(fast, times(changed)), OFFICIAL);
            assert_eq!(choose(times(changed), fast), OFFICIAL);
        }
    }

    #[test]
    fn npmmirror_redirects_are_bound_to_this_exact_package_and_cdn() {
        let from = Url::parse(
            "https://registry.npmmirror.com/@bigduu/bamboo-agent/-/bamboo-agent-1.2.3.tgz",
        )
        .unwrap();
        let target = "https://cdn.npmmirror.com/packages/%40bigduu/bamboo-agent/1.2.3/bamboo-agent-1.2.3.tgz";
        let allowed = |origins: &[Url], value: &str| {
            super::super::npm_cdn_redirect(origins, &Url::parse(value).unwrap())
        };
        assert!(allowed(std::slice::from_ref(&from), target));
        for invalid in [
            target.replace("https:", "http:"),
            target.replace("cdn.", "other."),
            target.replace("1.2.3", "1.2.4"),
            target.replace("cdn.", "user@cdn."),
            target.replace(".com/", ".com:8443/"),
            target.replace("bamboo-agent", "lotus-next"),
            format!("{target}?foo"),
            format!("{target}#bar"),
        ] {
            assert!(!allowed(std::slice::from_ref(&from), &invalid));
        }
        assert!(!allowed(&[from.clone(), from.clone()], target));
        assert!(!allowed(
            &[
                Url::parse("https://other.example/@bigduu/bamboo-agent/-/bamboo-agent-1.2.3.tgz")
                    .unwrap()
            ],
            target
        ));
    }

    #[tokio::test]
    async fn pinned_npmmirror_uses_the_same_official_archive_as_fallback() {
        let settings: DownloadSettings = serde_json::from_str(
            r#"{"source":"npm-mirror","npmRegistryUrl":"https://custom.example/npm"}"#,
        )
        .unwrap();
        assert!(settings.uses_npm());
        assert_eq!(settings.registry_override(), Some(super::super::NPM_MIRROR));
        let official =
            Url::parse("https://registry.npmjs.org/@bigduu/lotus-next/-/lotus-next-1.2.3.tgz")
                .unwrap();
        let routes = plan(&settings, &official, 1234, false).await.unwrap();
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].source, Some(DownloadSource::NpmMirror));
        assert_eq!(routes[0].url.host_str(), Some("registry.npmmirror.com"));
        assert_eq!(routes[0].url.path(), official.path());
        assert_eq!(routes[1].source, Some(DownloadSource::Npm));
        assert_eq!(routes[1].url, official);
        let github =
            Url::parse("https://github.com/bigduu/Bamboo-agent/releases/download/v1/foo").unwrap();
        assert_eq!(
            settings.route(&github).unwrap(),
            (github, Some(DownloadSource::GitHub))
        );
    }

    #[tokio::test]
    async fn manual_sources_and_complete_files_never_need_a_probe() {
        let official =
            Url::parse("https://registry.npmjs.org/@bigduu/lotus-next/-/lotus-next-1.2.3.tgz")
                .unwrap();
        let mut settings = DownloadSettings {
            source: DownloadSource::Npm,
            npm_registry_url: Some("https://private.example/npm".into()),
            ..Default::default()
        };
        let manual = plan(&settings, &official, 1234, false).await.unwrap();
        assert_eq!(manual.len(), 1);
        assert_eq!(manual[0].url.host_str(), Some("private.example"));
        settings.source = DownloadSource::Auto;
        let cached = plan(&settings, &official, 1234, true).await.unwrap();
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].url, official);
        assert!(settings.registry_override().is_none());
        let github =
            Url::parse("https://github.com/bigduu/Bamboo-agent/releases/download/v1/foo").unwrap();
        assert_eq!(
            plan(&settings, &github, 1234, false).await.unwrap().len(),
            1
        );
    }
}
