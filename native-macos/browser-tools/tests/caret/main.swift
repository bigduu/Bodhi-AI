import Foundation

// A transport stub lets us deliver navigation events between the two CDP calls.
final class Chromium {
  var events: (String, String, Object) -> Void = { _, _, _ in }
  var uncertain = false
  var calls = 0
  var onRequest: (String) -> Void = { _ in }
  var value: Object = ["x": 48.25, "y": 96.5, "height": 18.0]

  func pump() throws { throw Fault.failed }
  func submit(_ method: String, _ params: Object, in session: String?) throws { throw Fault.failed }

  @discardableResult
  func call(
    _ method: String, _ params: Object = [:], in session: String? = nil, timeout: Double = 12
  ) throws -> Object {
    precondition(session == "foreground")
    calls += 1
    onRequest(method)
    switch method {
    case "Page.createIsolatedWorld":
      precondition(params["frameId"] as? String == "main")
      precondition(params["grantUniveralAccess"] == nil)
      return ["executionContextId": 23]
    case "Runtime.evaluate":
      precondition(params["contextId"] as? Int == 23 && params["returnByValue"] as? Bool == true)
      return ["result": ["value": value]]
    default: fatalError("unexpected call")
    }
  }
}

let chrome = Chromium()
let scope = try Scope([:], chat: "fixture", browser: chrome, shared: true)
let tab = Tab("main", "foreground")
tab.address = "https://example.test/"
tab.document = "initial"
tab.density = 2
scope.tabs = [tab]
scope.active = tab

for action in ["frame_request", "tab_list", "screenshot", "dom", "eval"] {
  precondition(scope.state(after: action)["text_caret"] == nil)
}
precondition(chrome.calls == 0)
let valid = chrome.value
for action in ["state", "input", "key", "click", "scroll", "viewport"] {
  let actual = scope.state(after: action)["text_caret"] as? [String: Double]
  precondition(actual == valid as? [String: Double], "caret must remain in CSS pixels")
}
for invalid: Object in [
  ["x": -0.01], ["x": Double(tab.width)], ["y": Double.infinity], ["y": Double.nan],
  ["height": 0.0], ["height": Double(tab.height)], ["x": true], ["text": "not allowed"],
] {
  chrome.value = valid.merging(invalid) { _, b in b }
  precondition(scope.state(after: "input")["text_caret"] == nil)
}
chrome.value = valid
chrome.onRequest = { if $0 == "Runtime.evaluate" { scope.sequence += 1 } }
precondition(scope.state(after: "input")["text_caret"] == nil)
chrome.onRequest = { if $0 == "Runtime.evaluate" { tab.document = "next" } }
precondition(scope.state(after: "input")["text_caret"] == nil)
let before = chrome.calls
chrome.onRequest = { if $0 == "Page.createIsolatedWorld" { scope.epoch += 1 } }
let state = scope.state(after: "input")
precondition(state["text_caret"] == nil && state["page_epoch"] as? Int == scope.epoch)
precondition(chrome.calls == before + 1)
tab.navigating = true
precondition(scope.state(after: "state")["text_caret"] == nil && chrome.calls == before + 1)
