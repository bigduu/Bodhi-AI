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
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window.setAlphaValue(0.);
        window.setIgnoresMouseEvents(true);
        let config = WKWebViewConfiguration::new(mtm);
        config.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
        let web = WKWebView::initWithFrame_configuration(
            WKWebView::alloc(mtm),
            NSRect::new(NSPoint::ZERO, size),
            &config,
        );
        window.contentView().unwrap().addSubview(&web);
        window.orderBack(None);
        (window, web)
    };
    let pump = |secs| {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(secs))
    };
    let shift = |y| web.setFrameOrigin(NSPoint::new(0., y));
    pump(0.1);
    let original = window.frame();
    layout::observe(&web, Some(logs.path().to_owned()));

    shift(24.);
    pump(0.05);
    assert_eq!(web.frame().origin.y, 24.);
    shift(0.);
    pump(0.7);
    assert!(!journal.exists(), "transient offset triggered recovery");

    shift(24.);
    for _ in 0..50 {
        pump(0.05);
        if std::fs::read_to_string(&journal).is_ok_and(|s| s.ends_with('\n')) {
            break;
        }
    }
    assert_eq!(web.frame(), window.contentView().unwrap().bounds());
    assert_eq!(window.frame(), original);
    let line = std::fs::read_to_string(&journal).unwrap();
    let entry: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(entry["before"]["web_frame"][1], 24.);
    assert_eq!(entry["after"]["web_frame"][1], 0.);
    assert_eq!(entry["outcome"], "aligned");

    layout::stop();
    layout::observe(&web, Some(logs.path().to_owned()));
    shift(20.);
    layout::stop();
    pump(0.7);
    assert_eq!(web.frame().origin.y, 20.);
    assert_eq!(std::fs::read_to_string(journal).unwrap(), line);
    window.orderOut(None);
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("The WebView alignment smoke test requires macOS.");
}
