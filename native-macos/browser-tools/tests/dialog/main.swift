import Foundation

// Use the real Scope dispatcher and event handler with only the CDP transport replaced.
final class Chromium {
  var events: (String, String, Object) -> Void = { _, _, _ in }
  var uncertain = false
  var responses: [(String, Object)] = []
  func pump() throws { throw Fault.failed }
  func submit(_ method: String, _ params: Object, in session: String?) throws { throw Fault.failed }

  @discardableResult
  func call(
    _ method: String, _ params: Object = [:], in session: String? = nil, timeout: Double = 12
  ) throws -> Object {
    switch method {
    case "Page.getNavigationHistory":
      return ["entries": [["url": "https://example.test/"]], "currentIndex": 0]
    case "Page.bringToFront", "Target.closeTarget": break
    case "Page.handleJavaScriptDialog": responses.append((session ?? "", params))
    default: throw Fault.failed
    }
    return [:]
  }
}

func expect(_ condition: Bool, _ message: String) {
  if !condition {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
  }
}

func checkPromotion(_ action: String, expired: Bool = false, reload: Bool = false) throws {
  let chrome = Chromium()
  let scope = try Scope([:], chat: "fixture", browser: chrome, shared: true)
  let front = Tab("first", "one")
  let back = Tab("second", "two")
  scope.tabs = [back, front]
  scope.active = front
  for tab in scope.tabs {
    tab.document = "initial"
    tab.address = "https://example.test/"
  }
  scope.handleEvent(
    back, "Page.javascriptDialogOpening",
    [
      "type": "prompt", "message": "Question", "defaultPrompt": "Answer",
    ])
  let epoch = scope.epoch
  let old = back.dialog?["dialog_id"] as? String
  expect(old != nil && scope.state()["pending_dialog"] == nil, "background prompt leaked")
  let deadline = Int(Date().timeIntervalSince1970 * 1000) + (expired ? -1 : 20_000)
  back.dialog?["expires_at_ms"] = deadline
  if reload {
    scope.handleEvent(
      back, "Page.frameNavigated", ["frame": ["url": back.address, "loaderId": "new"]])
  }
  _ = try scope.run(
    action,
    [
      "tab_id": action == "tab_activate" ? back.id : front.id, "expected_epoch": epoch,
    ])
  expect(scope.active === back && scope.epoch > epoch, "\(action) did not promote the expected tab")
  let pending = scope.state()["pending_dialog"] as? Object
  if expired || reload {
    expect(pending == nil, "an expired or replaced document's prompt was reissued")
    expect(chrome.responses.count == (expired ? 1 : 0), "unexpected response count")
    if expired {
      expect(
        chrome.responses[0].0 == back.session && chrome.responses[0].1["accept"] as? Bool == false,
        "expired prompt not dismissed in its own session")
    }
    return
  }
  let id = pending?["dialog_id"] as? String
  expect(id != nil && id != old, "\(action) reused the stale dialog ID")
  expect(pending?["page_epoch"] as? Int == scope.epoch, "wrong prompt epoch")
  expect(pending?["expires_at_ms"] as? Int == deadline, "extended prompt lifetime")
  expect(pending?["tab_id"] as? String == back.id, "issued to another tab")
  func respond(_ key: String?, _ version: Int) throws {
    _ = try scope.run(
      "dialog_respond",
      [
        "dialog_id": key ?? "", "expected_epoch": version, "accept": true,
      ])
  }
  do {
    try respond(old, scope.epoch)
    expect(false, "old dialog ID accepted")
  } catch Fault.staleDialog {}
  do {
    try respond(id, epoch)
    expect(false, "old epoch accepted")
  } catch Fault.stale {}
  expect(chrome.responses.isEmpty, "stale response reached CDP")
  try respond(id, scope.epoch)
  expect(back.dialog == nil && chrome.responses.count == 1, "prompt not answered exactly once")
  expect(
    chrome.responses[0].0 == back.session
      && chrome.responses[0].1["promptText"] as? String == "Answer",
    "wrong target or default answer")
}

do {
  try checkPromotion("tab_activate")
  try checkPromotion("tab_close")
  try checkPromotion("tab_activate", expired: true)
  try checkPromotion("tab_close", reload: true)
} catch {
  expect(false, "unexpected error: \(error)")
}
