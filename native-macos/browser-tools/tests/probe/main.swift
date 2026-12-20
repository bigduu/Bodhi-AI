import Darwin
import Foundation

// Exercise the actual Chromium pipe reader, deadlines, and reply correlation.
// This executable doubles as the child process, with no browser or profile data.
if CommandLine.arguments.contains("--remote-debugging-pipe") {
  let reader = PacketReader(3, separator: 0)
  func receive(_ method: String) throws -> Int {
    guard let packet = try reader.read(until: now() + 8) else { throw Fault.unavailable }
    let message = try parse(packet)
    precondition(message["method"] as? String == method)
    return message["id"] as! Int
  }
  func packet(_ id: Int, _ result: Object) throws -> Data {
    var data = try json(["id": id, "result": result])
    data.append(0)
    return data
  }
  func answer(_ id: Int, _ result: Object) throws {
    try writeFully(4, packet(id, result))
  }

  // Withhold each reply until the caller sends a new command. The first
  // timeout occurs partway through a packet and the rest arrive whole.
  for method in ["Page.createIsolatedWorld", "Runtime.evaluate", "Runtime.callFunctionOn"] {
    let world = try receive("Page.createIsolatedWorld")
    let delayed: Int
    if method == "Page.createIsolatedWorld" {
      delayed = world
    } else {
      try answer(world, ["executionContextId": 42])
      delayed = try receive(method)
    }
    let old = try packet(delayed, ["marker": "late"])
    let split = method == "Page.createIsolatedWorld" ? 5 : 0
    if split > 0 { try writeFully(4, old.prefix(split)) }
    let next = try receive("Input.insertText")
    try writeFully(4, old.dropFirst(split))
    try answer(next, ["marker": "current"])
  }
  _ = try receive("Input.dispatchKeyEvent")
  try answer(receive("Browser.close"), [:])
  exit(0)
}

let grant = Grant(
  control: "", generation: "", profile: FileManager.default.currentDirectoryPath,
  executable: CommandLine.arguments[0], extensions: "", address: "", token: "")
let chrome = try Chromium(grant, extensions: [])
let scope = try Scope([:], chat: "fixture", browser: chrome, shared: true)
let tab = Tab("main", "foreground")
tab.address = "https://example.test/"
scope.active = tab
scope.tabs = [tab]

for stage in 0..<3 {
  if stage < 2 {
    precondition(scope.state(after: "input")["text_caret"] == nil)
  } else {
    do {
      _ = try scope.selection(tab)
      preconditionFailure("selection must not use a late result")
    } catch Fault.busy {}
  }
  precondition(!chrome.uncertain)
  let reply = try chrome.call("Input.insertText", ["text": "中"], in: tab.session)
  precondition(reply["marker"] as? String == "current")
}
do {
  try chrome.call("Input.dispatchKeyEvent", in: tab.session, timeout: 0.1)
  preconditionFailure("timed-out mutation was accepted")
} catch Fault.uncertain {
  precondition(chrome.uncertain)
}
precondition(chrome.finish())
