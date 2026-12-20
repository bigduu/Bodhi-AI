import Foundation

final class Chromium {
  var events: (String, String, Object) -> Void = { _, _, _ in }
  var uncertain = false
  var keys = [Object]()
  var onRead: () -> Void = {}
  var selected: Any = "你"

  func pump() throws { throw Fault.failed }
  func submit(_ method: String, _ params: Object, in session: String?) throws { throw Fault.failed }

  @discardableResult
  func call(
    _ method: String, _ params: Object = [:], in session: String? = nil, timeout: Double = 12
  ) throws -> Object {
    precondition(session == "foreground")
    switch method {
    case "Input.dispatchKeyEvent":
      keys.append(params)
      return [:]
    case "Page.createIsolatedWorld":
      precondition(params["frameId"] as? String == "main")
      precondition(params["grantUniveralAccess"] == nil)
      return ["executionContextId": 18]
    case "Runtime.callFunctionOn":
      precondition(params["executionContextId"] as? Int == 18 && params["returnByValue"] as? Bool == true)
      precondition(params["arguments"] as? [[String: Int]] == [["value": BrowserPolicy.selectionLimit]])
      onRead()
      return ["result": ["value": selected]]
    default: fatalError("unexpected command")
    }
  }
}

let chrome = Chromium()
let scope = try Scope([:], chat: "fixture", browser: chrome, shared: true)
let tab = Tab("main", "foreground")
tab.address = "https://example.test/"
scope.tabs = [tab]
scope.active = tab

func press(_ key: String) throws {
  chrome.keys.removeAll()
  _ = try scope.interact(tab, "input", ["kind": "key", "key": key])
  precondition(chrome.keys.count == 2)
  precondition(chrome.keys[0]["type"] as? String == "keyDown")
  let up = chrome.keys[1]
  precondition(up["type"] as? String == "keyUp" && up["commands"] == nil && up["text"] == nil)
}

try press("Meta+A")
precondition(chrome.keys[0]["commands"] as? [String] == ["SelectAll"])
try press("Meta+Shift+ArrowLeft")
precondition(chrome.keys[0]["commands"] as? [String] == ["MoveToBeginningOfLineAndModifySelection"])
try press("Shift+ArrowLeft")
precondition(chrome.keys[0]["modifiers"] as? Int == 8 && chrome.keys[0]["text"] == nil)
try press("Enter")
precondition(chrome.keys[0]["text"] as? String == "\r")
for key in ["Meta+c", "Control+v", "Meta+Shift+V", "Meta+x", "Shift+Insert", "Control+Insert"] {
  do {
    try press(key)
    preconditionFailure("clipboard shortcut reached browser")
  } catch Fault.unsupported { precondition(chrome.keys.isEmpty) }
}
do {
  _ = try scope.interact(tab, "input", ["kind": "copy"])
  preconditionFailure("server RPC exposed selection")
} catch Fault.unsupported {}
let text = try scope.selection(tab)
precondition(text == "你")
chrome.selected = NSNull()
do {
  _ = try scope.selection(tab)
  preconditionFailure("forbidden read returned text")
} catch BrowserToolError.forbidden {}
chrome.selected = "discard"
chrome.onRead = { scope.epoch += 1 }
do {
  _ = try scope.selection(tab)
  preconditionFailure("selection crossed a navigation")
} catch Fault.stale {}
