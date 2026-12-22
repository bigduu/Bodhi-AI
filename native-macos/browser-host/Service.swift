import Foundation

/// All page, request and consent mutations run on a single serial queue.
/// CDP callbacks record events, never issuing recursive CDP requests.
final class Service {
  private let generation = identifier()
  private let instance = identifier()
  private var scopes = [String: Scope]()
  private let chrome: Chromium
  private let store: ExtensionStore
  private let token: String
  private var pending = [(String, String)]()
  private var removed = Set<String>()
  private var retired = Set<String>()

  init(_ grant: Grant, _ chrome: Chromium, _ store: ExtensionStore) throws {
    self.chrome = chrome
    self.store = store
    self.token = grant.token
    chrome.events = { [weak self] session, name, params in
      self?.event(session, name, params)
    }
    try chrome.call("Browser.getVersion", timeout: 10)
    try chrome.call("Browser.setDownloadBehavior", ["behavior": "deny"])
    try chrome.call("Target.setDiscoverTargets", ["discover": true])
  }

  private func event(_ session: String, _ name: String, _ params: Object) {
    if name == "Target.targetCreated", let info = params["targetInfo"] as? Object,
      info["type"] as? String == "page", let opener = info["openerId"] as? String,
      let target = info["targetId"] as? String
    {
      pending.append((opener, target))
    } else if name == "Target.targetDestroyed", let id = params["targetId"] as? String {
      removed.insert(id)
    } else if !session.isEmpty {
      for scope in scopes.values {
        if let tab = scope.tabs.first(where: { $0.session == session }) {
          scope.handleEvent(tab, name, params)
          break
        }
      }
    }
  }

  private func reconcile() {
    let opened = pending
    pending.removeAll()
    for (opener, target) in opened where !removed.contains(target) {
      guard
        let scope = scopes.values.first(where: { $0.tabs.contains(where: { $0.target == opener }) }
        ),
        !scope.retired, (try? scope.attach(target)) != nil
      else {
        _ = try? chrome.call("Target.closeTarget", ["targetId": target])
        continue
      }
      try? scope.inspect()
    }
    for scope in scopes.values {
      for tab in scope.tabs where removed.contains(tab.target) { scope.discard(tab) }
    }
    removed.removeAll()
  }

  func tick() {
    // Read out-of-band events even for an idle scope with no frame lease.
    if !scopes.isEmpty { _ = try? chrome.pump() }
    reconcile()
    for scope in scopes.values { try? scope.tick() }
  }

  private func dispatch(_ request: Object) throws -> Object {
    guard let action = request["action"] as? String else { throw Fault.invalid }
    if action == "runtime_state" {
      return [
        "protocol_version": 2, "host_generation": generation, "browser_instance_id": instance,
        "scope_count": scopes.count, "profile_modes": ["shared", "clean"],
        "storage_boundary": [
          "provider": "mac_apfs_fixed_v1", "image_bytes": 536_870_912,
          "quota_bytes": 402_653_184, "native_root_tracking": 1,
          "native_group": "host_inherited_v1",
        ] as Object,
      ]
    }
    guard request["version"] as? Int == 2,
      request["host_generation"] as? String == generation
    else { throw Fault.lost }
    let id = try handle(request["scope_id"])
    let revision = try handle(request["scope_generation"])
    let args = request["args"] as? Object ?? [:]
    try chrome.pump()
    reconcile()
    if action == "scope_open" && scopes[id] == nil {
      guard !retired.contains(id), scopes.count < 16 else { throw Fault.busy }
      guard let chat = args["managed_session_id"] as? String, !chat.isEmpty, chat.utf8.count <= 256,
        !scopes.values.contains(where: { $0.chat == chat }),
        let mode = args["profile_mode"] as? String, ["shared", "clean"].contains(mode)
      else { throw Fault.invalid }
      let owner: Object = [
        "version": 2, "host_generation": generation, "scope_id": id, "scope_generation": revision,
      ]
      let scope = try Scope(owner, chat: chat, browser: chrome, shared: mode == "shared")
      scopes[id] = scope
      do {
        if !scope.shared {
          var policy = scope.browserContext()
          policy["behavior"] = "deny"
          try chrome.call("Browser.setDownloadBehavior", policy)
        }
        _ = try scope.addTab()
      } catch {
        try? scope.close()
        scopes.removeValue(forKey: id)
        throw error
      }
    }
    let closing = action == "scope_close" || action == "close"
    guard let scope = scopes[id] else {
      if closing { return ["closed": true] }
      throw Fault.lost
    }
    guard scope.owner["scope_generation"] as? String == revision else { throw Fault.lost }
    if closing {
      try scope.close()
      scopes.removeValue(forKey: id)
      retired.insert(id)
      return ["closed": true]
    }
    guard !scope.retired else { throw Fault.lost }
    if action == "scope_open" {
      guard args["managed_session_id"] as? String == scope.chat,
        args["profile_mode"] as? String == (scope.shared ? "shared" : "clean")
      else { throw Fault.conflict }
    }
    var extras = Object()
    do { extras = try scope.run(action, args) } catch Fault.dialog
      where scope.active?.dialog != nil && !["dom", "screenshot", "eval"].contains(action)
    {
      if action != "state" && action != "tab_list" && action != "frame_request" {
        throw Fault.dialog
      }
    }
    if action == "eval" { return extras }
    reconcile()
    return scope.state(after: action).merging(extras, uniquingKeysWith: { _, b in b })
  }

  func serve(_ line: Data) throws {
    let request = try parse(line)
    var packet: Object = ["version": 2, "host_generation": generation]
    for key in ["id", "scope_id", "scope_generation"] { packet[key] = request[key] }
    do {
      packet["result"] = try dispatch(request)
      packet["ok"] = true
    } catch {
      let failure = (error as? Fault) ?? .failed
      packet["ok"] = false
      packet["code"] = failure.rawValue
      packet["error"] = "Native browser request failed"
    }
    do { try reply(packet) } catch Fault.failed {
      packet.removeValue(forKey: "result")
      packet["ok"] = false
      packet["code"] = Fault.failed.rawValue
      packet["error"] = "Browser response exceeds transport limits"
      try reply(packet)
    }
    if chrome.uncertain || packet["code"] as? String == Fault.uncertain.rawValue {
      throw Fault.uncertain
    }
  }

  func manage(_ request: Object) -> Object {
    let action = request["action"] as? String
    guard let proof = request["token"] as? String, proof == token,
      let chat = request["session_id"] as? String,
      let scope = scopes.values.first(where: { $0.chat == chat && !$0.retired }),
      scope.shared || action == "copy"
    else { return ["ok": false, "code": "forbidden"] }
    do {
      func verifiedTab() throws -> Tab {
        guard let tab = scope.active, !scope.retired, !removed.contains(tab.target),
          tab.dialog == nil, !tab.navigating,
          tab.id == request["active_tab_id"] as? String,
          BrowserPolicy.unsigned(request["page_epoch"]) == UInt64(scope.epoch),
          tab.address == request["url"] as? String
        else { throw Fault.stale }
        return tab
      }
      try chrome.pump()
      reconcile()
      try scope.inspect()
      let tab = try verifiedTab()
      if action == "copy" {
        _ = try BrowserPolicy.selectionSite(tab.address)
        let selection = try scope.selection(tab)
        reconcile()
        try scope.inspect()
        guard try verifiedTab() === tab else { throw Fault.stale }
        return try BrowserPolicy.selectionReply(selection)
      }
      guard (try? BrowserPolicy.site(tab.address)) != nil else { throw Fault.stale }
      switch action {
      case "list": return ["ok": true, "extensions": try store.list()]
      case "import":
        guard let rows = request["cookies"] else { throw Fault.invalid }
        let cookies = try BrowserPolicy.cookies(rows, url: tab.address)
        // CookieParam contains only canonical host-only origins bound to consent.
        try chrome.call("Network.setCookies", ["cookies": cookies], in: tab.session)
        return ["ok": true, "count": cookies.count]
      case "install", "remove":
        guard let id = request["extension_id"] as? String, BrowserPolicy.isDigest(id) else {
          throw Fault.invalid
        }
        if action == "install" {
          try store.install(id)
        } else {
          try store.remove(id)
        }
        return ["ok": true, "extensions": try store.list(), "restart": true]
      default: throw Fault.invalid
      }
    } catch Fault.stale { return ["ok": false, "code": "stale"] }
    catch BrowserToolError.forbidden { return ["ok": false, "code": "forbidden"] }
    catch is BrowserToolError { return ["ok": false, "code": "invalid"] } catch Fault.invalid {
      return ["ok": false, "code": "invalid"]
    } catch { return ["ok": false, "code": "failed"] }
  }

  func stop() -> Bool {
    for scope in scopes.values { try? scope.close() }
    scopes.removeAll()
    return chrome.finish()
  }
}
