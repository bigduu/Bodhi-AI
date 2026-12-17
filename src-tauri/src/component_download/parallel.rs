//! Download disjoint ranges while keeping the existing partial file contiguous.
use super::{identity_encoding, valid_range};
use futures_util::{stream, StreamExt};
use reqwest::header::{ACCEPT_ENCODING, RANGE};
use reqwest::{Client, Response, StatusCode, Url};
use std::collections::BTreeMap;
use std::fs::File;
use std::future::poll_fn;
use std::io::{self, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

const CONCURRENT_RANGES: usize = 4;
pub(super) const CHUNK_SIZE: u64 = 8 * 1024 * 1024;
pub(super) const MIN_REMAINING: u64 = CONCURRENT_RANGES as u64 * CHUNK_SIZE;

// Always write the longest contiguous prefix, including an unfinished range.
// Cancellation can drop all requests at any await. Only bytes beyond a hole
// should have to be downloaded again. Ordered buffering below bounds this map
// to at most CONCURRENT_RANGES - 1 outstanding ranges.
struct Prefix<'a> {
    file: &'a mut File,
    next: u64,
    waiting: BTreeMap<u64, Vec<u8>>,
}

impl Prefix<'_> {
    fn append(&mut self, start: u64, offset: u64, bytes: &[u8]) -> io::Result<()> {
        if offset > self.next {
            self.waiting
                .entry(start)
                .or_default()
                .extend_from_slice(bytes);
            return Ok(());
        }
        debug_assert_eq!(offset, self.next);
        self.file.write_all(bytes)?;
        self.next += bytes.len() as u64;
        while let Some(ready) = self.waiting.remove(&self.next) {
            self.file.write_all(&ready)?;
            self.next += ready.len() as u64;
        }
        Ok(())
    }
}

/// Return false to let the serial downloader continue from the committed prefix.
pub(super) async fn transfer(
    client: &Client,
    url: &Url,
    file: &mut File,
    total: u64,
    progress: &mut (impl FnMut(u64) + Send),
    chunk_size: u64,
) -> Result<bool, String> {
    let start = file.metadata().map_err(|error| error.to_string())?.len();
    if start >= total {
        return Ok(false);
    }
    progress(start);
    // A server or mirror may ignore Range. Confirm a bounded range before
    // opening more requests, and reuse the approved redirect for this attempt.
    let Some(probe) = range(client, url, start, start + 1, total).await else {
        return Ok(false);
    };
    let url = probe.url().clone();
    drop(probe);
    let received = AtomicU64::new(start);
    file.seek(SeekFrom::Start(start))
        .map_err(|error| error.to_string())?;
    let prefix = Mutex::new(Prefix {
        file,
        next: start,
        waiting: BTreeMap::new(),
    });
    let mut chunks = stream::iter((start..total).step_by(chunk_size as usize))
        .map(|start| {
            read_chunk(
                client,
                &url,
                start,
                start.saturating_add(chunk_size).min(total),
                total,
                &received,
                &prefix,
            )
        })
        .buffered(CONCURRENT_RANGES);
    // Report network progress even while the next ordered range is pending.
    // Only the file length is resumable. Reserve 100% for the final write.
    let mut reported = start;
    while let Some(chunk) = poll_fn(|cx| {
        let next = chunks.poll_next_unpin(cx);
        let current = received.load(Ordering::Relaxed);
        if current > reported && current < total {
            reported = current;
            progress(current);
        }
        next
    })
    .await
    {
        if !chunk? {
            return Ok(false);
        }
    }
    progress(total);
    Ok(true)
}

async fn range(client: &Client, url: &Url, start: u64, end: u64, total: u64) -> Option<Response> {
    let response = client
        .get(url.clone())
        .header(ACCEPT_ENCODING, "identity")
        .header(RANGE, format!("bytes={start}-{}", end - 1))
        .send()
        .await
        .ok()?;
    (response.status() == StatusCode::PARTIAL_CONTENT
        && valid_range(&response, start, end, total)
        && identity_encoding(&response)
        && response
            .content_length()
            .is_none_or(|length| length == end - start))
    .then_some(response)
}

async fn read_chunk(
    client: &Client,
    url: &Url,
    start: u64,
    end: u64,
    total: u64,
    received: &AtomicU64,
    prefix: &Mutex<Prefix<'_>>,
) -> Result<bool, String> {
    let Some(mut response) = range(client, url, start, end, total).await else {
        return Ok(false);
    };
    let mut offset = start;
    loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => return Ok(offset == end),
            Err(_) => return Ok(false),
        };
        if chunk.len() as u64 > end - offset {
            return Ok(false);
        }
        // All range futures run on the same task. This guard never spans an await.
        prefix
            .lock()
            .map_err(|_| "Component file writer failed")?
            .append(start, offset, &chunk)
            .map_err(|err| err.to_string())?;
        offset += chunk.len() as u64;
        received.fetch_add(chunk.len() as u64, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests;
