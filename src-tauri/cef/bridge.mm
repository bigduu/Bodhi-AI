// Embed CEF in Tao's existing window and event loop. All view ownership is
// confined to AppKit's main thread. No remote debugging port is opened.
#import <Cocoa/Cocoa.h>
#import <objc/runtime.h>
#include <sys/wait.h>
#include <notify.h>
#include "drain.h"
#include <algorithm>
#include <atomic>
#include <map>
#include <string>
#include "include/cef_app.h"
#include "include/cef_application_mac.h"
#include "include/cef_devtools_message_observer.h"
#include "include/wrapper/cef_library_loader.h"

namespace {
using Emit = void (*)(const char*, const char*, size_t);
static Emit emit;
static Emit popup;
static void recordGesture(NSEvent* event);
static __weak NSView* container;
static __weak NSView* lotus;
static bool running, stopping, sending;
static IMP taoSend;
static void sendEvent(id obj, SEL sel, NSEvent* event) {
  CefScopedSendingEvent scope;
  recordGesture(event);
  reinterpret_cast<void (*)(id, SEL, NSEvent*)>(taoSend)(obj, sel, event);
}
// Tao uses the exact superclass of the receiver in its sendEvent: override.
// Keep its registered class and delegate, including its command-key handling.
static bool integrateApplication() {
  Class cls = object_getClass(NSApp);
  if (!cls || class_getSuperclass(cls) != [NSApplication class])
    return false;
  if (!class_addProtocol(cls, @protocol(CefAppProtocol)))
    return false;
  class_addMethod(cls, @selector(isHandlingSendEvent),
                  imp_implementationWithBlock(^BOOL(id) {
                    return sending;
                  }),
                  "B@:");
  class_addMethod(cls, @selector(setHandlingSendEvent:),
                  imp_implementationWithBlock(^(id, BOOL yes) {
                    sending = yes;
                  }),
                  "v@:B");
  Method m = class_getInstanceMethod(cls, @selector(sendEvent:));
  if (!m || m == class_getInstanceMethod([NSApplication class],
                                         @selector(sendEvent:)))
    return false;
  taoSend = method_setImplementation(m, reinterpret_cast<IMP>(sendEvent));
  return true;
}
static const std::string& drainTopic() {
  static const auto topic = std::string("com.bodhi.cef.shutdown.") +
                            NSUUID.UUID.UUIDString.UTF8String;
  return topic;
}

class Pump final : public CefApp, public CefBrowserProcessHandler {
 public:
  CefRefPtr<CefBrowserProcessHandler> GetBrowserProcessHandler() override {
    return this;
  }
  void OnBeforeChildProcessLaunch(CefRefPtr<CefCommandLine> command) override {
    if (command->GetSwitchValue("utility-sub-type") == "network.mojom.NetworkService") {
      command->AppendSwitchWithValue("bodhi-drain", drainTopic());
#ifdef BODHI_CEF_TEST
      command->AppendSwitch("bodhi-drain-test");
#endif
    }
  }
  void OnScheduleMessagePumpWork(int64_t delay) override {
    // Delayed ticks supersede one another. They must never cancel a queued
    // immediate wake-up from another CEF thread (input, IPC or network).
    static std::atomic<uint64_t> timer{0};
    static std::atomic<bool> wake{false};
    if (delay <= 0) {
      if (!wake.exchange(true))
        dispatch_async(dispatch_get_main_queue(), ^{
          wake.store(false);
          if (running && !stopping)
            CefDoMessageLoopWork();
        });
      return;
    }
    auto ticket = ++timer;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW,
                                 std::min<int64_t>(delay, 1000) * NSEC_PER_MSEC),
                   dispatch_get_main_queue(), ^{
                     if (ticket == timer && running && !stopping)
                       CefDoMessageLoopWork();
                   });
  }
  IMPLEMENT_REFCOUNTING(Pump);
};

class Page;
// OnBeforeClose retires the tab ID. Network and final-frame callbacks may
// still hold the CefClient on another sequence after that notification.
static std::atomic<unsigned> clients{0};
static std::map<std::string, CefRefPtr<Page>> tabs;
// One in-memory request context per clean chat. It outlives the last tab,
// but never the chat (or the owning Host connection).
static std::map<std::string, CefRefPtr<CefRequestContext>> contexts;
class Page final : public CefClient,
                   public CefLifeSpanHandler,
                   public CefDevToolsMessageObserver,
                   public CefRequestHandler,
                   public CefDownloadHandler,
                   public CefContextMenuHandler {
 public:
  const std::string key;
  NSView* slot;
  CefRefPtr<CefBrowser> browser;
  CefRefPtr<CefRegistration> registration;
  bool closing = false;
  bool clean = false;
  CFTimeInterval lastShow = 0;
  ~Page() override { --clients; }
  explicit Page(const char* id) : key(id) {
    ++clients;
    slot = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 1000, 720)];
    slot.hidden = YES;
    [container addSubview:slot];
  }
  CefRefPtr<CefLifeSpanHandler> GetLifeSpanHandler() override { return this; }
  CefRefPtr<CefRequestHandler> GetRequestHandler() override { return this; }
  CefRefPtr<CefContextMenuHandler> GetContextMenuHandler() override {
    return this;
  }
  CefRefPtr<CefDownloadHandler> GetDownloadHandler() override { return this; }
  CFTimeInterval lastGesture = 0;
  bool saving = false;
  static bool network(const std::string& url) {
    return url.size() <= 8192 && (url.starts_with("https://") ||
                                   url.starts_with("http://"));
  }
  bool CanDownload(CefRefPtr<CefBrowser>, const CefString& url,
                   const CefString& method) override {
    return !closing && !saving && !slot.hidden && lastGesture > 0 &&
           NSProcessInfo.processInfo.systemUptime - lastGesture < 5.0 &&
           (method == "GET" || method == "POST") && network(url.ToString());
  }
  bool OnBeforeDownload(CefRefPtr<CefBrowser> b,
                        CefRefPtr<CefDownloadItem> item,
                        const CefString& suggested,
                        CefRefPtr<CefBeforeDownloadCallback> callback) override {
    // Consume an actual AppKit gesture, never a CDP "trusted" click. Returning
    // true without retaining the callback cancels even in Chrome style.
    if (!CanDownload(b, item->GetURL(), "GET") || !slot.window ||
        slot.window.attachedSheet)
      return true;
    lastGesture = 0;
#ifdef BODHI_CEF_TEST
    // Test only the download pipeline. Replace the modal user selection
    // with one new file in the fixture's private temporary directory.
    if (const char* dir = getenv("BODHI_FIXTURE_SCRATCH")) {
      if (item->GetURL().ToString().starts_with("http://127.0.0.1:") &&
          suggested == "manual-test.txt")
        callback->Continue(std::string(dir) + "/manual-test.txt", false);
      return true;
    }
#endif
    saving = true;
    NSSavePanel* panel = [NSSavePanel savePanel];
    NSString* leaf = [NSString stringWithUTF8String:suggested.ToString().c_str()].lastPathComponent;
    if (leaf.length && ![leaf hasPrefix:@"."] && ![leaf containsString:@"/"])
      panel.nameFieldStringValue = leaf;
    panel.extensionHidden = NO;
    CefRefPtr<Page> owner = this;
    [panel beginSheetModalForWindow:slot.window completionHandler:^(NSModalResponse response) {
      owner->saving = false;
      if (response == NSModalResponseOK && !owner->closing && !stopping &&
          panel.URL.isFileURL && !owner->slot.hidden)
        callback->Continue(panel.URL.fileSystemRepresentation, false);
    }];
    return true;
  }
  void OnBeforeContextMenu(CefRefPtr<CefBrowser>,
                           CefRefPtr<CefFrame>,
                           CefRefPtr<CefContextMenuParams>,
                           CefRefPtr<CefMenuModel> model) override {
    model->Clear();
  }
  bool OnBeforePopup(CefRefPtr<CefBrowser>,
                     CefRefPtr<CefFrame>,
                     int,
                     const CefString& target,
                     const CefString&,
                     WindowOpenDisposition,
                     bool userGesture,
                     const CefPopupFeatures&,
                     CefWindowInfo&,
                     CefRefPtr<CefClient>&,
                     CefBrowserSettings&,
                     CefRefPtr<CefDictionaryValue>&,
                     bool*) override {
    // The Host owns every tab and enforces the opener's session quota.
    auto url = target.ToString();
    if (!closing && !stopping && userGesture && network(url))
      popup(key.c_str(), url.data(), url.size());
    return true;
  }
  bool OnBeforeBrowse(CefRefPtr<CefBrowser>,
                      CefRefPtr<CefFrame> frame,
                      CefRefPtr<CefRequest> request,
                      bool,
                      bool) override {
    if (!frame->IsMain())
      return false;
    const auto url = request->GetURL().ToString();
    return !(url == "about:blank" || url.starts_with("https://") ||
             url.starts_with("http://"));
  }
  void OnAfterCreated(CefRefPtr<CefBrowser> b) override {
    browser = b;
    auto ctx = b->GetHost()->GetRequestContext();
    const bool isolated =
        !ctx->IsGlobal() && ctx->GetCachePath().empty() &&
        !ctx->IsSharingWith(CefRequestContext::GetGlobalContext());
#ifdef BODHI_CEF_TEST
    fprintf(stderr, "CEF tab %s clean=%d isolated=%d contexts=%zu\n",
            key.c_str(), clean, isolated, contexts.size());
#endif
    if (clean && !isolated) {
      Close();
      return;
    }
    NSView* view =
        CAST_CEF_WINDOW_HANDLE_TO_NSVIEW(b->GetHost()->GetWindowHandle());
    if (closing || ![view isDescendantOf:slot] ||
        b->GetHost()->IsWindowRenderingDisabled()) {
      b->GetHost()->CloseBrowser(true);
      return;
    }
    view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    registration = b->GetHost()->AddDevToolsMessageObserver(this);
    b->GetHost()->ExecuteDevToolsMethod(2000000000, "Target.getTargetInfo",
                                        nullptr);
  }
  bool OnDevToolsMessage(CefRefPtr<CefBrowser>,
                         const void* bytes,
                         size_t len) override {
    if (!closing)
      emit(key.c_str(), static_cast<const char*>(bytes), len);
    return true;
  }
  void Close() {
    if (closing)
      return;
    closing = true;
    slot.hidden = YES;
    if (browser)
      browser->GetHost()->CloseBrowser(true);
  }
  // Closing a page must never performClose: on the enclosing Tao window.
  bool DoClose(CefRefPtr<CefBrowser> b) override {
    NSView* view =
        CAST_CEF_WINDOW_HANDLE_TO_NSVIEW(b->GetHost()->GetWindowHandle());
    [view removeFromSuperview];
    return false;
  }
  void OnBeforeClose(CefRefPtr<CefBrowser>) override {
    closing = true;
    registration = nullptr;
    browser = nullptr;
    [slot removeFromSuperview];
    emit(key.c_str(), nullptr, 0);
    tabs.erase(key);
  }
  void Hide() {
    lastGesture = 0;
    if (!slot.hidden && browser)
      browser->GetHost()->SetFocus(false);
    slot.hidden = YES;
  }
  IMPLEMENT_REFCOUNTING(Page);
};
static void recordGesture(NSEvent* event) {
  if (event.type != NSEventTypeLeftMouseUp &&
      event.type != NSEventTypeLeftMouseDown && event.type != NSEventTypeKeyDown)
    return;
  NSView* hit = event.type == NSEventTypeKeyDown
      ? ([event.window.firstResponder isKindOfClass:[NSView class]]
          ? (NSView*)event.window.firstResponder : nil)
      : [event.window.contentView hitTest:event.locationInWindow];
  for (auto& [_, page] : tabs)
    if (!page->slot.hidden && [hit isDescendantOf:page->slot])
      page->lastGesture = NSProcessInfo.processInfo.systemUptime;
}
// Keep the desktop responsive while an Agent is operating an occluded view.
// All tokens are bounded by tab activity, never inhibit display/system sleep.
static id activity;
static double activeUntil;
static void markActive() {
  activeUntil = NSProcessInfo.processInfo.systemUptime + 3;
  if (!activity)
    activity = [NSProcessInfo.processInfo
       beginActivityWithOptions:NSActivityUserInitiatedAllowingIdleSystemSleep
                         reason:@"Processing browser input and pending network operations"];
}
static void endActivity() {
  if (activity)
    [NSProcessInfo.processInfo endActivity:activity];
  activity = nil;
}
class Drained final : public CefCompletionCallback {
 public:
  void OnComplete() override { done = true; }
  bool done = false;
  IMPLEMENT_REFCOUNTING(Drained);
};
static NSTimer* watchdog;
}  // namespace

extern "C" bool bodhi_start(void* parent,
                            const char* root,
                            const char* extensions,
                            Emit callback, Emit openPopup) {
  if (running || !parent || ![NSThread isMainThread])
    return false;
  static CefScopedLibraryLoader loader;
  if (!loader.LoadInMain())
    return false;
  if (!integrateApplication())
    return false;
  container = (__bridge NSView*)parent;
  for (NSView* child in container.subviews)
    if ([child isKindOfClass:NSClassFromString(@"WKWebView")]) {
      lotus = child;
      break;
    }
  if (!lotus)
    return false;
  emit = callback;
  popup = openPopup;
  CefSettings settings;
  CefString(&settings.root_cache_path) = root;
  CefString(&settings.cache_path) = std::string(root) + "/Default";
  CefString(&settings.log_file) = std::string(root) + "/runtime.log";
  settings.log_severity = LOGSEVERITY_ERROR;
  settings.external_message_pump = true;
  settings.persist_session_cookies = true;
  std::vector<std::string> switches{
      NSBundle.mainBundle.executablePath.UTF8String,
      "--disable-background-networking", "--no-first-run",
      "--disable-backgrounding-occluded-windows",
      // This desktop has no Chrome in-place updater. The split installer
      // requires an exclusive bundle lock before activating a staged update.
      // Avoid cloning and hard-linking the entire app again at every launch.
      // Use Chromium's message center. The macOS notification bridge makes
      // a blocking deliveredNotifications query on a shutdown worker.
      // Bodhi's own Tauri notifications are independent of this CEF setting.
      "--disable-features=MacAppCodeSignClone,NativeNotifications"};
  if (*extensions) {
    switches.push_back(std::string("--load-extension=") + extensions);
    switches.push_back(std::string("--disable-extensions-except=") +
                       extensions);
  } else
    switches.push_back("--disable-extensions");
#if defined(BODHI_CEF_TEST)
  switches.push_back("--use-mock-keychain");
  switches.push_back("--no-proxy-server");
#endif
  std::vector<char*> argv;
  for (auto& item : switches)
    argv.push_back(item.data());
  int count = argv.size();
  argv.push_back(nullptr);
  if (!CefInitialize(CefMainArgs(count, argv.data()), settings, new Pump,
                     nullptr))
    return false;
  running = true;
  watchdog = [NSTimer
      timerWithTimeInterval:0.033
                             repeats:YES
                               block:^(NSTimer*) {
                                 if (activity && NSProcessInfo.processInfo.systemUptime > activeUntil)
                                   endActivity();
                                 if (running && !stopping && !tabs.empty())
                                   CefDoMessageLoopWork();
                                 for (auto& [_, page] : tabs)
                                   if (!page->slot.hidden &&
                                       NSProcessInfo.processInfo.systemUptime -
                                               page->lastShow >
                                           2.0)
                                     page->Hide();
                               }];
  [[NSRunLoop mainRunLoop] addTimer:watchdog forMode:NSRunLoopCommonModes];
  return true;
}
extern "C" void bodhi_release(const char* group) {
  contexts.erase(group);
}
extern "C" bool bodhi_create(const char* id, const char* group) {
  if (!running || stopping || !container || tabs.size() >= 32 ||
      tabs.contains(id))
    return false;
  CefRefPtr<CefRequestContext> context;
  if (*group) {
    if (!contexts.contains(group)) {
      if (contexts.size() >= 16)
        return false;
      context = CefRequestContext::CreateContext(CefRequestContextSettings(),
                                                 nullptr);
      if (!context)
        return false;
      contexts.emplace(group, context);
    } else
      context = contexts.at(group);
  }
  CefRefPtr<Page> page = new Page(id);
  page->clean = !!context;
  tabs.emplace(id, page);
  CefWindowInfo info;
  info.SetAsChild((__bridge void*)page->slot, CefRect(0, 0, 1000, 720));
  if (CefBrowserHost::CreateBrowser(info, page, "about:blank",
                                    CefBrowserSettings(), nullptr, context))
    return true;
  [page->slot removeFromSuperview];
  tabs.erase(id);
  return false;
}
extern "C" bool bodhi_send(const char* id, const char* bytes, size_t len) {
  auto it = tabs.find(id);
  if (it == tabs.end() || it->second->closing || !it->second->browser)
    return false;
  if (stopping)
    return false;
  markActive();
  return it->second->browser->GetHost()->SendDevToolsMessage(bytes, len);
}
extern "C" void bodhi_close(const char* id) {
  auto it = tabs.find(id);
  if (it != tabs.end())
    it->second->Close();
}
extern "C" bool bodhi_position(const char* id, const double* rect) {
  auto it = tabs.find(id);
  if (it == tabs.end() || it->second->closing || !it->second->browser)
    return false;
  auto page = it->second;
  if (!rect) {
    page->Hide();
    return true;
  }
  for (auto& [_, other] : tabs)
    if (other != page)
      other->Hide();
  // Wry may inset the web view below the title bar. Map CSS pixels into
  // that actual frame, not the full-height AppKit content view.
  if (!lotus || !container)
    return false;
  NSRect bounds = [lotus convertRect:lotus.bounds toView:container];
  // A full-height WKWebView may include the title bar in its bounds while
  // window.innerHeight excludes it. WebKit zoom is uniform on both axes.
  const double sx = bounds.size.width / rect[4];
  if (container.isFlipped)
    bounds.origin.y += std::max(0., bounds.size.height - rect[5] * sx);
  bounds.size.height = std::min(bounds.size.height, rect[5] * sx);
  const double sy = sx;
  double top = container.isFlipped ? rect[1] : rect[5] - rect[1] - rect[3];
  NSRect box = NSIntegralRect(NSMakeRect(bounds.origin.x + rect[0] * sx,
                                         bounds.origin.y + top * sy,
                                         rect[2] * sx, rect[3] * sy));
  page->slot.frame = NSIntersectionRect(bounds, box);
  page->lastShow = NSProcessInfo.processInfo.systemUptime;
  page->slot.hidden = NO;
  return true;
}
extern "C" const char* bodhi_url(const char* id) {
  auto it = tabs.find(id);
  if (it == tabs.end() || it->second->closing || !it->second->browser)
    return nullptr;
  if (it->second->clean)
    return nullptr;  // no account imports into clean pages
  static std::string url;
  url = it->second->browser->GetMainFrame()->GetURL().ToString();
  return url.c_str();
}
extern "C" bool bodhi_stop() {
  if (!running || stopping)
    return false;
  stopping = true;
  // The application may already be occluded. Keep the short synchronous
  // teardown eligible to run while the last Chromium workers are draining.
  endActivity();
  activity = [NSProcessInfo.processInfo
      beginActivityWithOptions:(NSActivityUserInitiatedAllowingIdleSystemSleep |
                                NSActivityLatencyCritical)
                        reason:@"Finishing browser profile writes"];
  [watchdog invalidate];
  bodhi::ShutdownPriority priority;
  notify_post(drainTopic().c_str());
  auto pending = tabs;
  for (auto& [_, p] : pending)
    p->Close();
  pending.clear();
  auto end = NSProcessInfo.processInfo.systemUptime + 3.0;
  while (!tabs.empty() && NSProcessInfo.processInfo.systemUptime < end) {
    CefDoMessageLoopWork();
    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.005, true);
  }
#ifdef BODHI_CEF_TEST
  fprintf(stderr, "CEF pending at shutdown: %zu\n", tabs.size());
#endif
  contexts.clear();
  bool shutdownComplete = false;
  if (tabs.empty()) {
    // OnBeforeClose is earlier than renderer teardown. Drain the network
    // service and flush persistent cookies while CEF still pumps UI/IO IPC.
    // Never steal exit status from Chromium's own child process reaper.
    {
      CefRefPtr<Drained> sockets = new Drained;
      CefRefPtr<Drained> cookies = new Drained;
      auto global = CefRequestContext::GetGlobalContext();
      global->CloseAllConnections(sockets);
      auto jar = global->GetCookieManager(nullptr);
      if (!jar || !jar->FlushStore(cookies))
        cookies->done = true;
      auto deadline = NSProcessInfo.processInfo.systemUptime + 3.0;
      // Pump through the last client release and allow the follow-up renderer
      // termination notifications to arrive before blocking in CefShutdown.
      double quietSince = 0;
      bool pendingExit = false;
      do {
        CefDoMessageLoopWork();
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.01, true);
        const double now = NSProcessInfo.processInfo.systemUptime;
        // Observe without consuming status. Chromium and the Bamboo supervisor
        // are solely responsible for reaping their respective child processes.
        siginfo_t status{};
        pendingExit = waitid(P_ALL, 0, &status, WEXITED | WNOHANG | WNOWAIT) == 0 &&
                      status.si_pid != 0;
        if (!pendingExit && clients.load() == 0 && cookies->done && sockets->done) {
          if (quietSince == 0)
            quietSince = now;
          if (now - quietSince >= 0.25)
            break;
        } else {
          quietSince = 0;
        }
      } while (NSProcessInfo.processInfo.systemUptime < deadline);
#ifdef BODHI_CEF_TEST
      fprintf(stderr, "CEF drain sockets=%d cookies=%d clients=%u pendingExit=%d\n", sockets->done, cookies->done, clients.load(), pendingExit);
#endif
    }
    CefDoMessageLoopWork();
    // The network process is isolated and owns its own worker threads.
    // Notify after flushing, in case the service restarted during the drain.
    notify_post(drainTopic().c_str());
    CefShutdown();
    shutdownComplete = true;
#ifdef BODHI_CEF_TEST
    fprintf(stderr, "CEF shutdown completed\n");
#endif
  }
  running = false;
  endActivity();
  return shutdownComplete;
}

#ifdef BODHI_CEF_TEST
extern "C" bool bodhi_fixture_click(const char* id) {
  auto it = tabs.find(id);
  if (it == tabs.end() || it->second->slot.hidden) {
    fprintf(stderr, "CEF missing or hidden slot\n");
    return false;
  }
  NSView* slot = it->second->slot;
  NSWindow* win = slot.window;
  NSPoint loc =
      [slot convertPoint:NSMakePoint(65, slot.bounds.size.height - 115)
                  toView:nil];
  NSView* hit = [win.contentView hitTest:loc];
  if (![hit isDescendantOf:slot]) {
    NSLog(@"CEF hit %@ expected %@ parent %@", hit, slot, slot.superview);
    return false;
  }
  fprintf(stderr, "CEF native hit %s %.0fx%.0f\n", object_getClassName(hit),
          slot.bounds.size.width, slot.bounds.size.height);
  for (auto type : {NSEventTypeLeftMouseDown, NSEventTypeLeftMouseUp}) {
    NSEvent* e =
        [NSEvent mouseEventWithType:type
                           location:loc
                      modifierFlags:0
                          timestamp:NSProcessInfo.processInfo.systemUptime
                       windowNumber:win.windowNumber
                            context:nil
                        eventNumber:1
                         clickCount:1
                           pressure:1];
    [NSApp sendEvent:e];
  }
  return true;
}
#endif
