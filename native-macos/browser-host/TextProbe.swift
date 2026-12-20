import Foundation

// Only these fixed, read-only queries may time out without invalidating the
// shared browser. A caller cannot supply CDP commands or executable source.
enum TextProbe: String {
  case caret, selection

  func read(
    _ tab: Tab, current: () -> Bool,
    exchange: (String, Object, String?, Double) throws -> Object
  ) throws -> Object {
    guard current() else { throw Fault.stale }
    let deadline = now() + 1
    let world = try exchange(
      "Page.createIsolatedWorld", ["frameId": tab.target, "worldName": "lotus-" + rawValue],
      tab.session, 1)
    guard let context = world["executionContextId"] as? Int, current() else { throw Fault.stale }
    let remaining = deadline - now()
    guard remaining > 0 else { throw Fault.busy }
    let response: Object
    switch self {
    case .caret:
      response = try exchange(
        "Runtime.evaluate",
        [
          "expression": caretExpression, "contextId": context, "returnByValue": true,
          "silent": true, "timeout": 100,
        ], tab.session, remaining)
    case .selection:
      response = try exchange(
        "Runtime.callFunctionOn",
        [
          "executionContextId": context, "functionDeclaration": readSelection, "returnByValue": true,
          "arguments": [["value": BrowserPolicy.selectionLimit]], "silent": true,
        ], tab.session, remaining)
    }
    guard current() else { throw Fault.stale }
    return response
  }
}
