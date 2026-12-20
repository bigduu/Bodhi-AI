import Foundation

final class Tab {
  let id = identifier()
  let session: String
  let target: String
  var title = ""
  var address = "about:blank"
  var evaluationKey = "__bamboo_eval_" + identifier()
  var document = ""
  var navigating = false
  var downloadDocument: DownloadDocument?
  var history: [Object] = []
  var cursor = 0
  var width = 1000, height = 720
  var density = 1.0
  var dialog: Object?
  var viewport: Object { ["width": width, "height": height] }
  init(_ target: String, _ session: String) {
    self.target = target
    self.session = session
  }
}

func browserURL(_ raw: Any?) throws -> String {
  guard let url = raw as? String, url.utf8.count <= 8192,
    !url.contains("\\"), !url.unicodeScalars.contains(where: { $0.value <= 32 }),
    let parsed = URLComponents(string: url),
    ["http", "https"].contains(parsed.scheme?.lowercased()),
    parsed.user == nil, parsed.password == nil,
    let host = parsed.host, !host.isEmpty, let actual = parsed.url?.absoluteString
  else { throw Fault.invalidURL }
  return actual
}

final class Scope {
  let owner: Object
  let chat: String
  let chrome: Chromium
  let context: String?
  var shared: Bool { context == nil }
  var tabs: [Tab] = []
  var active: Tab?
  var epoch = Int.random(in: 1..<(1 << 48)), sequence = 0
  var lastFrame = ""
  var captureUntil = 0.0
  var nextCapture = 0.0
  var dirty = true
  var lastInspection = 0.0
  var retired = false
  var popupVersion = 0

  init(_ owner: Object, chat: String, browser: Chromium, shared: Bool) throws {
    self.owner = owner
    self.chat = chat
    self.chrome = browser
    if shared {
      context = nil
    } else {
      let result = try browser.call("Target.createBrowserContext", ["disposeOnDetach": true])
      guard let value = result["browserContextId"] as? String else { throw Fault.unavailable }
      context = value
    }
  }

  func reset() {
    epoch += 1
    lastFrame = ""
    dirty = true
    nextCapture = 0
    var value = owner
    value["event"] = "frame_reset"
    value["active_tab_id"] = active?.id
    value["page_epoch"] = epoch
    try? reply(value)
  }

  // Only a change of foreground tab may reissue a prompt. A frame reset
  // alone does not establish that we are still on the document that opened it.
  func activate(_ tab: Tab?) {
    guard active !== tab else { return }
    active = tab
    reset()
    guard let tab, var dialog = tab.dialog,
      dialog["tab_id"] as? String == tab.id, dialog["url"] as? String == tab.address,
      let expires = dialog["expires_at_ms"] as? Int,
      expires > Int(Date().timeIntervalSince1970 * 1000)
    else { return }
    dialog["page_epoch"] = epoch
    dialog["dialog_id"] = identifier()
    tab.dialog = dialog
  }

  func handleEvent(_ tab: Tab, _ name: String, _ params: Object) {
    if name == "Network.responseReceived" { recordDownloadDocument(tab, params) }
    switch name {
    case "Page.frameStartedNavigating", "Page.frameRequestedNavigation":
      if params["frameId"] as? String == tab.target { tab.navigating = true }
    case "Page.frameStoppedLoading":
      if params["frameId"] as? String == tab.target { tab.navigating = false }
    case "Page.frameNavigated":
      guard let frame = params["frame"] as? Object, let loader = frame["loaderId"] as? String else {
        return
      }
      if frame["parentId"] != nil {
        if tab === active { reset() }
        return
      }
      tab.navigating = false
      if loader != tab.document {
        // A reload can replace the document without changing its URL.
        tab.dialog = nil
        tab.document = loader
        tab.address = frame["url"] as? String ?? ""
        tab.title = ""
        if tab === active { reset() }
      }
    case "Page.navigatedWithinDocument":
      if params["frameId"] as? String == tab.target, let path = params["url"] as? String {
        tab.dialog = nil
        tab.navigating = false
        tab.address = path
      }
      if tab === active { reset() }
    case "Page.javascriptDialogOpening":
      tab.dialog = [
        "dialog_id": identifier(), "tab_id": tab.id, "page_epoch": epoch, "url": tab.address,
        "type": params["type"] as? String ?? "alert",
        "message": String((params["message"] as? String ?? "").prefix(2048)),
        "default_value": String((params["defaultPrompt"] as? String ?? "").prefix(2048)),
        "expires_at_ms": Int(Date().timeIntervalSince1970 * 1000) + 60_000, "status": "pending",
      ]
    case "Page.javascriptDialogClosed":
      tab.dialog = nil
      dirty = true
    case "Page.windowOpen": popupVersion += 1
    case "Page.loadEventFired", "Page.domContentEventFired": dirty = true
    default: break
    }
  }

  func browserContext() -> Object {
    var p = Object()
    p["browserContextId"] = context
    return p
  }

  func addTab() throws -> Tab {
    guard tabs.count < 8 else { throw Fault.busy }
    var params = browserContext()
    params["url"] = "about:blank"
    guard let target = try chrome.call("Target.createTarget", params)["targetId"] as? String
    else { throw Fault.unavailable }
    do { return try attach(target) } catch {
      _ = try? chrome.call("Target.closeTarget", ["targetId": target])
      throw error
    }
  }

  func attach(_ target: String) throws -> Tab {
    guard tabs.count < 8, !tabs.contains(where: { $0.target == target }) else { throw Fault.busy }
    guard
      let session = try chrome.call(
        "Target.attachToTarget", ["targetId": target, "flatten": true])["sessionId"] as? String
    else { throw Fault.failed }
    let tab = Tab(target, session)
    try chrome.call("Network.enable", in: session)
    try chrome.call("Page.enable", in: session)
    try setupEvaluation(tab)
    try resize(tab, width: tab.width, height: tab.height, density: tab.density)
    try chrome.call("Page.bringToFront", in: session)
    tabs.append(tab)
    activate(tab)
    return tab
  }

  func resize(_ tab: Tab, width: Int, height: Int, density: Double) throws {
    guard (320...2048).contains(width), (240...2048).contains(height),
      (1...2).contains(density)
    else { throw Fault.invalid }
    try chrome.call(
      "Emulation.setDeviceMetricsOverride",
      [
        "width": width, "height": height, "screenWidth": width, "screenHeight": height,
        "deviceScaleFactor": density, "mobile": false,
      ], in: tab.session)
    tab.width = width
    tab.height = height
    tab.density = density
    if tab === active { reset() }
  }

  func discard(_ tab: Tab, restoring previous: Tab? = nil) {
    tabs.removeAll { $0 === tab }
    if active === tab {
      activate(tabs.first { $0 === previous } ?? tabs.last)
    }
  }

  func close() throws {
    retired = true
    if let context {
      try chrome.call("Target.disposeBrowserContext", ["browserContextId": context])
    } else {
      for tab in tabs { try chrome.call("Target.closeTarget", ["targetId": tab.target]) }
    }
    tabs.removeAll()
    active = nil
  }

  func inspect() throws {
    guard let tab = active else { return }
    if let d = tab.dialog {
      if let expires = d["expires_at_ms"] as? Int,
        expires <= Int(Date().timeIntervalSince1970 * 1000)
      {
        try chrome.call("Page.handleJavaScriptDialog", ["accept": false], in: tab.session)
        tab.dialog = nil
      } else {
        return
      }
    }
    let result = try chrome.call("Page.getNavigationHistory", in: tab.session)
    guard let entries = result["entries"] as? [Object],
      let cursor = result["currentIndex"] as? Int, entries.indices.contains(cursor),
      let url = entries[cursor]["url"] as? String
    else { throw Fault.failed }
    if url != "about:blank", (try? browserURL(url)) == nil {
      if tab.address != "about:blank" { reset() }
      tab.address = "about:blank"
      tab.title = ""
      tab.history = []
      tab.cursor = 0
      try chrome.call("Page.navigate", ["url": "about:blank"], in: tab.session)
      throw Fault.invalidURL
    }
    tab.history = entries
    tab.cursor = cursor
    tab.title = String((entries[cursor]["title"] as? String ?? "").prefix(1024))
    if url != tab.address {
      tab.address = url
      reset()
    }
    lastInspection = now()
  }

  func state(after action: String = "") -> Object {
    // CDP can deliver a navigation while measuring. Serialize state afterwards.
    let caret = textCaret(after: action)
    var result: Object = [
      "profile_mode": shared ? "shared" : "clean", "storage_shared": shared,
      "page_epoch": epoch, "frame_seq": sequence, "title": active?.title ?? "",
      "url": active?.address ?? "", "device_scale_factor": active?.density ?? 1,
      "viewport": active?.viewport ?? ["width": 1000, "height": 720],
      "can_go_back": (active?.cursor ?? 0) > 0,
      "can_go_forward": (active?.cursor ?? 0) + 1 < (active?.history.count ?? 0),
      "tabs": tabs.map { t -> Object in
        ["tab_id": t.id, "title": t.title, "url": t.address, "active": t === active]
      },
    ]
    result["active_tab_id"] = active?.id
    result["text_caret"] = caret
    result["pending_dialog"] = active?.dialog
    return result
  }

  func image(_ tab: Tab) throws -> String {
    guard tab.address == "about:blank" || (try? browserURL(tab.address)) != nil else {
      throw Fault.invalidURL
    }
    let before = epoch
    for quality in [81, 54, 30] {
      let result = try chrome.call(
        "Page.captureScreenshot",
        [
          "format": "jpeg", "quality": quality, "fromSurface": true, "captureBeyondViewport": false,
          "optimizeForSpeed": true,
        ], in: tab.session)
      guard before == epoch, active === tab else { throw Fault.stale }
      if let encoded = result["data"] as? String, encoded.utf8.count < 2_796_202 { return encoded }
    }
    throw Fault.failed
  }

  // A lease comes from a real frame consumer, never from state polling.
  func tick() throws {
    guard let tab = active, !retired else { return }
    if tab.dialog != nil {
      try inspect()
      return
    }
    guard now() < captureUntil, now() >= nextCapture else { return }
    if now() - lastInspection > 0.6 { try inspect() }
    let data = try image(tab)
    let changed = data != lastFrame
    nextCapture = now() + (changed || dirty ? 0.12 : 0.55)
    dirty = false
    guard changed else { return }
    lastFrame = data
    sequence += 1
    var result = owner
    result["event"] = "frame"
    result["page_epoch"] = epoch
    result["frame_seq"] = sequence
    result["viewport_width"] = tab.width
    result["viewport_height"] = tab.height
    result["active_tab_id"] = tab.id
    result["data"] = data
    try reply(result)
  }
}
