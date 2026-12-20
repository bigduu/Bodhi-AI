import Foundation

extension Scope {
  func check(_ args: Object) throws {
    guard let expected = BrowserPolicy.unsigned(args["expected_epoch"]), UInt64(epoch) == expected,
      active?.navigating != true
    else { throw Fault.stale }
    if let id = args["active_tab_id"] as? String, active?.id != id { throw Fault.stale }
  }

  func navigation(_ tab: Tab, _ method: String, _ params: Object = [:]) throws {
    let previous = epoch
    let result = try chrome.call(method, params, in: tab.session, timeout: 12)
    guard result["errorText"] == nil else { throw Fault.failed }
    let limit = now() + 5
    repeat {
      do { try inspect() } catch Fault.failed where now() < limit {
        // Chromium may retire the old renderer while a navigation history
        // read is in flight. Retry this read only, never Page.navigate.
        usleep(40_000)
        continue
      }
      if epoch != previous && !tab.navigating || tab.dialog != nil { return }
      usleep(30_000)
    } while now() < limit
    throw Fault.uncertain
  }

  func run(_ action: String, _ args: Object) throws -> Object {
    try inspect()
    if action == "frame_request" {
      captureUntil = now() + 8
      try? tick()
      return [:]
    }
    if ["scope_open", "state", "tab_list"].contains(action) { return [:] }
    if action == "dialog_respond" {
      guard let tab = active, let d = tab.dialog,
        d["dialog_id"] as? String == args["dialog_id"] as? String,
        let yes = BrowserPolicy.bool(args["accept"])
      else { throw Fault.staleDialog }
      guard d["page_epoch"] as? Int == epoch,
        BrowserPolicy.unsigned(args["expected_epoch"]) == UInt64(epoch)
      else { throw Fault.stale }
      var params: Object = ["accept": yes]
      if let text = args["text"], !(text is NSNull) {
        guard yes, d["type"] as? String == "prompt", let input = text as? String,
          input.count <= 2048
        else { throw Fault.invalid }
        params["promptText"] = input
      } else if yes, d["type"] as? String == "prompt" {
        params["promptText"] = d["default_value"]
      }
      try chrome.call("Page.handleJavaScriptDialog", params, in: tab.session)
      if tab.dialog?["dialog_id"] as? String == d["dialog_id"] as? String { tab.dialog = nil }
      try inspect()
      return [:]
    }
    guard active?.dialog == nil else { throw Fault.dialog }
    if action == "dom" || action == "screenshot" {
      guard let tab = active, !tab.navigating else { throw Fault.stale }
      let version = epoch
      let info: Object
      if action == "dom" {
        info = try accessibility(tab)
      } else {
        info = ["data": try image(tab), "mime_type": "image/jpeg"]
      }
      try inspect()
      guard epoch == version, active === tab, !tab.navigating, tab.dialog == nil else {
        throw Fault.stale
      }
      return info
    }
    try check(args)
    if action == "eval" {
      guard let tab = active else { throw Fault.missing }
      return try evaluate(tab, args)
    }
    dirty = true
    nextCapture = 0
    var extras = Object()
    switch action {
    case "navigate", "tab_create":
      let url = action == "navigate" || args["url"] != nil ? try browserURL(args["url"]) : nil
      let created = action == "tab_create" || active == nil
      let previous = active
      let tab = created ? try addTab() : active!
      if let url {
        do { try navigation(tab, "Page.navigate", ["url": url]) } catch Fault.dialog {
          return [:]
        } catch {
          if created {
            _ = try? chrome.call("Target.closeTarget", ["targetId": tab.target])
            discard(tab)
            active = previous
            reset()
          }
          throw error
        }
      }
    case "tab_activate", "tab_close":
      let id = try handle(args["tab_id"])
      guard let tab = tabs.first(where: { $0.id == id }) else { throw Fault.invalid }
      if action == "tab_activate" {
        try chrome.call("Page.bringToFront", in: tab.session)
        if tab !== active {
          active = tab
          reset()
        }
      } else {
        try chrome.call("Target.closeTarget", ["targetId": tab.target])
        discard(tab)
        if let active { try chrome.call("Page.bringToFront", in: active.session) }
      }
    default:
      guard let tab = active else { throw Fault.missing }
      switch action {
      case "viewport":
        guard let w = args["width"] as? Int, let h = args["height"] as? Int else {
          throw Fault.invalid
        }
        let scale = (args["device_scale_factor"] as? NSNumber)?.doubleValue ?? 1
        if w != tab.width || h != tab.height || scale != tab.density {
          try resize(tab, width: w, height: h, density: scale)
        }
      case "history":
        switch args["direction"] as? String {
        case "reload": try navigation(tab, "Page.reload")
        case "back", "forward":
          let index = tab.cursor + (args["direction"] as? String == "back" ? -1 : 1)
          if tab.history.indices.contains(index), let entry = tab.history[index]["id"] as? Int {
            try navigation(tab, "Page.navigateToHistoryEntry", ["entryId": entry])
          }
        default: throw Fault.invalid
        }
      default:
        guard (try? browserURL(tab.address)) != nil else { throw Fault.invalidURL }
        do { extras = try interact(tab, action, args) } catch Fault.dialog where action != "eval" {
          return [:]
        }
      }
    }
    try inspect()
    return extras
  }

  func accessibility(_ tab: Tab) throws -> Object {
    let tree = try chrome.call("Accessibility.getFullAXTree", ["depth": 12], in: tab.session)
    guard let nodes = tree["nodes"] as? [Object] else { throw Fault.failed }
    var text = ""
    var truncated = false
    for node in nodes where node["ignored"] as? Bool != true {
      let role = ((node["role"] as? Object)?["value"] as? String) ?? ""
      if ["none", "generic", "InlineTextBox"].contains(role) { continue }
      let name = ((node["name"] as? Object)?["value"] as? String) ?? ""
      text += "- \(role) \(String(name.prefix(8192)))\n"
      if text.utf8.count > 80000 {
        truncated = true
        break
      }
    }
    let document = try chrome.call("DOM.getDocument", ["depth": 0], in: tab.session)
    guard let id = (document["root"] as? Object)?["nodeId"] as? Int,
      let html = try chrome.call("DOM.getOuterHTML", ["nodeId": id], in: tab.session)["outerHTML"]
        as? String
    else { throw Fault.failed }
    return [
      "html": String(html.prefix(100000)), "html_truncated": html.count > 100000,
      "snapshot": String(text.prefix(80000)), "snapshot_truncated": truncated,
    ]
  }
}
