//! Wry sizes the main (non-child) WKWebView to its AppKit parent's bounds.
//! Its frame is in parent coordinates. Its own bounds normally start at zero,
//! even when the document inside WebKit scrolls.
use super::record;
use block2::RcBlock;
use objc2::{rc::Retained, runtime::AnyObject, Message};
use objc2_app_kit::{
    NSView, NSViewBoundsDidChangeNotification, NSViewFrameDidChangeNotification,
    NSWindowDidBecomeKeyNotification, NSWindowDidDeminiaturizeNotification,
    NSWindowDidEndLiveResizeNotification, NSWindowDidEnterFullScreenNotification,
    NSWindowDidExitFullScreenNotification, NSWindowStyleMask,
    NSWindowWillEnterFullScreenNotification, NSWindowWillExitFullScreenNotification,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSOperationQueue, NSPoint, NSRect, NSTimer,
};
use objc2_web_kit::WKWebView;
use serde::Serialize;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    ptr::NonNull,
    rc::Rc,
    time::{Duration, Instant},
};

mod journal;
#[cfg(test)]
mod tests;

const SETTLE: Duration = Duration::from_millis(300);
const COOLDOWN: Duration = Duration::from_secs(5);
const MIN_SHIFT: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
struct Layout {
    window_size: [f64; 2],
    content_layout: [f64; 4],
    content_frame: [f64; 4],
    content_bounds: [f64; 4],
    web_frame: [f64; 4],
    web_bounds: [f64; 4],
    scale: f64,
    zoom: f64,
    fullscreen: bool,
}

// WebKit can update the title bar inset asynchronously after a bounds change.
// Sample it for the journal only, outside the layout stability comparison.
#[derive(Clone, Copy, Serialize)]
struct Sample {
    #[serde(flatten)]
    layout: Layout,
    safe_top: f64,
    obscured_top: Option<f64>,
}

fn rect(r: NSRect) -> [f64; 4] {
    [r.origin.x, r.origin.y, r.size.width, r.size.height]
}

impl Layout {
    fn full_size(&self) -> bool {
        let [_, _, width, height] = self.content_bounds;
        width > 0.0
            && height > 0.0
            && self.content_bounds.iter().all(|v| v.is_finite())
            && [self.web_frame, self.web_bounds].iter().all(|r| {
                r.iter().all(|v| v.is_finite())
                    && (width - r[2]).abs() <= 1.0
                    && (height - r[3]).abs() <= 1.0
            })
    }

    fn frame_shift(&self) -> f64 {
        let dx = self.web_frame[0] - self.content_bounds[0];
        let dy = self.web_frame[1] - self.content_bounds[1];
        dx.abs().max(dy.abs())
    }

    fn bounds_shift(&self) -> f64 {
        self.web_bounds[0].abs().max(self.web_bounds[1].abs())
    }

    fn displacement(&self) -> f64 {
        self.frame_shift().max(self.bounds_shift())
    }

    fn displaced(&self) -> bool {
        self.full_size() && self.displacement() >= MIN_SHIFT
    }

    fn outcome(&self) -> &'static str {
        if self.displaced() {
            "still-offset"
        } else if self.full_size() && self.displacement() <= 1.0 {
            "aligned"
        } else {
            "unconfirmed"
        }
    }
}

// Observer and timer blocks contain no AppKit pointers. Both run on the main
// thread. Clone the Rc before calling AppKit, which can notify synchronously.
thread_local! {
    static WATCH: RefCell<Option<Rc<Monitor>>> = const { RefCell::new(None) };
}

struct Monitor {
    web: Retained<WKWebView>,
    content: Retained<NSView>,
    logs: Option<PathBuf>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    transitioning_until: Cell<Option<Instant>>,
    last_repair: Cell<Option<Instant>>,
    verifying: Cell<bool>,
    cleanup: Box<dyn Fn()>,
}

pub(super) fn observe(web: &WKWebView, logs: Option<PathBuf>) {
    stop();
    let Some(window) = web.window() else {
        record("Main WebView is detached at startup");
        return;
    };
    let Some(content) = window.contentView() else {
        record("Main WebView has no native content view");
        return;
    };
    let center = NSNotificationCenter::defaultCenter();
    let queue = NSOperationQueue::mainQueue();
    let mut tokens = Vec::new();
    // SAFETY: Each filter is the actual NSView/NSWindow sending that
    // notification. All callbacks are sendable and delivered on the main queue.
    unsafe {
        let frame: &AnyObject = web;
        let parent: &AnyObject = &content;
        let host: &AnyObject = &window;
        for (name, object, reason) in [
            (NSViewFrameDidChangeNotification, frame, "web-frame"),
            (NSViewBoundsDidChangeNotification, frame, "web-bounds"),
            (NSViewBoundsDidChangeNotification, parent, "content-bounds"),
            (NSViewFrameDidChangeNotification, parent, "content-frame"),
            (NSWindowDidEndLiveResizeNotification, host, "resize-end"),
            (NSWindowDidBecomeKeyNotification, host, "focus"),
            (NSWindowDidDeminiaturizeNotification, host, "restore"),
            (
                NSWindowWillEnterFullScreenNotification,
                host,
                "fullscreen-start",
            ),
            (
                NSWindowWillExitFullScreenNotification,
                host,
                "fullscreen-start",
            ),
            (
                NSWindowDidEnterFullScreenNotification,
                host,
                "fullscreen-end",
            ),
            (
                NSWindowDidExitFullScreenNotification,
                host,
                "fullscreen-end",
            ),
        ] {
            let callback = RcBlock::new(move |_: NonNull<NSNotification>| check(reason));
            tokens.push(center.addObserverForName_object_queue_usingBlock(
                Some(name),
                Some(object),
                Some(&queue),
                &callback,
            ));
        }
    }
    let web_posts = web.postsFrameChangedNotifications();
    let web_bounds_posts = web.postsBoundsChangedNotifications();
    let parent_posts = content.postsFrameChangedNotifications();
    let bounds_posts = content.postsBoundsChangedNotifications();
    web.setPostsFrameChangedNotifications(true);
    web.setPostsBoundsChangedNotifications(true);
    content.setPostsFrameChangedNotifications(true);
    content.setPostsBoundsChangedNotifications(true);
    let web = web.retain();
    let monitor = Monitor {
        web: web.clone(),
        content: content.clone(),
        logs,
        timer: RefCell::new(None),
        transitioning_until: Cell::new(None),
        last_repair: Cell::new(None),
        verifying: Cell::new(false),
        cleanup: Box::new(move || {
            for token in &tokens {
                // These tokens came from this center and remain retained here.
                unsafe { center.removeObserver((**token).as_ref()) };
            }
            web.setPostsFrameChangedNotifications(web_posts);
            web.setPostsBoundsChangedNotifications(web_bounds_posts);
            content.setPostsFrameChangedNotifications(parent_posts);
            content.setPostsBoundsChangedNotifications(bounds_posts);
        }),
    };
    WATCH.set(Some(Rc::new(monitor)));
    check("startup");
}

pub(super) fn stop() {
    if let Some(watch) = WATCH.take() {
        watch.cancel();
        (watch.cleanup)();
    }
}

pub(super) fn check(reason: &'static str) {
    let Some(watch) = WATCH.with_borrow(Clone::clone) else {
        return;
    };
    let now = Instant::now();
    match reason {
        // A failed transition need not send a completion notification.
        "fullscreen-start" => watch
            .transitioning_until
            .set(Some(now + Duration::from_secs(3))),
        "fullscreen-end" => watch.transitioning_until.set(None),
        _ => {}
    }
    if !watch.verifying.get() {
        watch.schedule(reason, true);
    }
}

impl Monitor {
    fn schedule(&self, reason: &'static str, allow_retry: bool) {
        self.cancel();
        let Some(first) = self.snapshot().filter(Layout::displaced) else {
            return;
        };
        let quiet = self
            .last_repair
            .get()
            .map(|t| t + COOLDOWN)
            .max(self.transitioning_until.get())
            .map_or(SETTLE, |t| {
                SETTLE.max(t.saturating_duration_since(Instant::now()))
            });
        self.after(quiet, move |monitor| {
            if monitor.snapshot() == Some(first) {
                monitor.repair(reason, first, allow_retry);
            }
        });
    }

    fn snapshot(&self) -> Option<Layout> {
        let web = &self.web;
        let window = web.window()?;
        if !window.isVisible()
            || window.isMiniaturized()
            || window.inLiveResize()
            || web.isHiddenOrHasHiddenAncestor()
            || web.isRotatedOrScaledFromBase()
            || !std::ptr::eq(&*window.contentView()?, &*self.content)
        {
            return None;
        }
        // The attached view hierarchy is live on AppKit's main thread. Don't
        // adjust a reparented view (e.g. a docked Web Inspector).
        let parent = unsafe { web.superview() }?;
        if !std::ptr::eq(&*parent, &*self.content) {
            return None;
        }
        let size = window.frame().size;
        Some(Layout {
            window_size: [size.width, size.height],
            content_layout: rect(window.contentLayoutRect()),
            content_frame: rect(self.content.frame()),
            content_bounds: rect(self.content.bounds()),
            web_frame: rect(web.frame()),
            web_bounds: rect(web.bounds()),
            scale: window.backingScaleFactor(),
            // WKWebView is retained and only accessed on the AppKit thread.
            zoom: unsafe { web.pageZoom() },
            fullscreen: window.styleMask().contains(NSWindowStyleMask::FullScreen),
        })
    }

    fn sample(&self, layout: Layout) -> Sample {
        Sample {
            layout,
            safe_top: self.web.safeAreaInsets().top,
            obscured_top: if objc2::available!(macos = 26.0) {
                // SAFETY: macOS 26 added this getter. We're on the main thread.
                Some(unsafe { self.web.obscuredContentInsets() }.top)
            } else {
                None
            },
        }
    }

    fn cancel(&self) {
        if let Some(timer) = self.timer.take() {
            timer.invalidate()
        }
    }

    fn after(&self, delay: Duration, f: impl Fn(&Self) + Send + Sync + 'static) {
        let block = RcBlock::new(move |_: NonNull<NSTimer>| {
            if let Some(watch) = WATCH.with_borrow(Clone::clone) {
                watch.timer.take();
                f(&watch);
            }
        });
        // One shot on the main run loop, cancelled on teardown.
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                delay.as_secs_f64(),
                false,
                &block,
            )
        };
        self.timer.replace(Some(timer));
    }

    fn repair(&self, reason: &'static str, before: Layout, allow_retry: bool) {
        // Both setters can synchronously post their own notifications.
        self.verifying.set(true);
        self.last_repair.set(Some(Instant::now()));
        let at = chrono::Utc::now();
        let entry = self.sample(before);
        if before.frame_shift() >= MIN_SHIFT {
            self.web.setFrameOrigin(self.content.bounds().origin);
        }
        if before.bounds_shift() >= MIN_SHIFT {
            self.web.setBoundsOrigin(NSPoint::ZERO);
        }
        self.content.setNeedsDisplay(true);
        self.web.setNeedsDisplay(true);
        self.after(SETTLE, move |monitor| {
            let after = monitor.snapshot();
            monitor.verifying.set(false);
            journal::write(
                monitor.logs.clone(),
                at,
                reason,
                entry,
                after.map(|layout| monitor.sample(layout)),
            );
            // A second layout pass can undo the change. Allow one delayed
            // retry for this incident, then wait for a new external event.
            if allow_retry && after.is_some_and(|layout| layout.displaced()) {
                monitor.schedule("retry", false);
            }
        });
    }
}
