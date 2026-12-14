//! Run on a Mac with a graphical session. AppKit needs the process main
//! thread, so this smoke test has its own entry instead of a libtest worker.
#[cfg(target_os = "macos")]
#[path = "../src/webview_recovery/layout/mod.rs"]
mod layout;

#[cfg(target_os = "macos")]
fn record(message: &str) {
    eprintln!("{message}");
}

#[cfg(target_os = "macos")]
fn main() {
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSWindow,
        NSWindowStyleMask,
    };
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize};
    use objc2_web_kit::{WKWebView, WKWebViewConfiguration, WKWebsiteDataStore};

    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let logs = tempfile::tempdir().unwrap();
    let journal = logs.path().join("webview-layout.jsonl");
    let size = NSSize::new(1000., 640.);
    // SAFETY: All AppKit and WebKit objects live on this main thread. Keep
    // the test window invisible, with no document or persistent data store.
    let (window, web) = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::ZERO, size),
            NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window.setAlphaValue(0.);
        window.setIgnoresMouseEvents(true);
        let config = WKWebViewConfiguration::new(mtm);
        config.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
        let parent = window.contentView().unwrap();
        let web =
            WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), parent.bounds(), &config);
        parent.addSubview(&web);
        window.orderBack(None);
        (window, web)
    };
    let pump = |secs| {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(secs))
    };
    let shift = |y| web.setFrameOrigin(NSPoint::new(0., y));
    let wait_for_entry = |count| {
        for _ in 0..50 {
            pump(0.05);
            if let Ok(log) = std::fs::read_to_string(&journal) {
                if log.ends_with('\n') && log.lines().count() == count {
                    return serde_json::from_str::<serde_json::Value>(log.lines().last().unwrap())
                        .unwrap();
                }
            }
        }
        panic!("expected {count} WebView layout entries");
    };
    pump(0.1);
    let original = window.frame();
    let original_posts = web.postsBoundsChangedNotifications();
    layout::observe(&web, Some(logs.path().to_owned()));

    shift(24.);
    pump(0.05);
    assert_eq!(web.frame().origin.y, 24.);
    shift(0.);
    pump(0.7);
    assert!(!journal.exists(), "transient offset triggered recovery");

    shift(24.);
    let entry = wait_for_entry(1);
    assert_eq!(web.frame(), window.contentView().unwrap().bounds());
    assert_eq!(window.frame(), original);
    assert_eq!(entry["before"]["web_frame"][1], 24.);
    assert_eq!(entry["after"]["web_frame"][1], 0.);
    assert_eq!(entry["outcome"], "aligned");

    layout::stop();
    layout::observe(&web, Some(logs.path().to_owned()));
    let frame = web.frame();
    web.setBoundsOrigin(NSPoint::new(0., 32.));
    pump(0.05);
    assert_eq!(web.bounds().origin.y, 32.);
    assert_eq!(web.frame(), frame);
    let entry = wait_for_entry(2);
    assert_eq!(entry["trigger"], "web-bounds");
    assert_eq!(entry["before"]["web_bounds"][1], 32.);
    assert_eq!(entry["after"]["web_bounds"][1], 0.);
    assert_eq!(entry["before"]["web_frame"], entry["after"]["web_frame"]);
    assert_eq!(entry["outcome"], "aligned");
    assert_eq!(web.bounds().origin, NSPoint::ZERO);
    assert_eq!(window.frame(), original);
    let log = std::fs::read_to_string(&journal).unwrap();
    shift(20.);
    layout::stop();
    assert_eq!(web.postsBoundsChangedNotifications(), original_posts);
    web.setBoundsOrigin(NSPoint::new(0., 18.));
    pump(0.7);
    assert_eq!(web.frame().origin.y, 20.);
    assert_eq!(web.bounds().origin.y, 18.);
    assert_eq!(std::fs::read_to_string(journal).unwrap(), log);
    window.orderOut(None);
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("The WebView alignment smoke test requires macOS.");
}
