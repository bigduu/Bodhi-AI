import Darwin
import Foundation

typealias Object = BrowserPolicy.Object
let fs = FileManager.default
let page = "https://example.test/secret?omit=1#here"
let sample: Object = ["name": "sample", "value": "synthetic", "domain": "example.test"]
let manifest = #"{"manifest_version":3,"name":"Marker","version":"1.0","permissions":["storage"],"background":{"service_worker":"worker.js"},"content_scripts":[{"matches":["http://127.0.0.1/*"],"js":["js/mark.js"]}]}"#
let digest = "b26839b8277370381aea56e63b029b602238e58be64409f719b74c381ffd2b78"
let wire: Object = [
  "action": "list", "token": String(repeating: "a", count: 64), "session_id": "session",
  "active_tab_id": String(repeating: "b", count: 24), "page_epoch": 1, "url": page,
  "socket": "/tmp/bamboo-" + String(repeating: "c", count: 32) + "/browser.sock",
]
let empty: Object = ["ok": true, "extensions": [[String: String]]()]

var checks = 0

func fail(_ line: Int) -> Never {
  print("Browser tools regression at tests/main.swift line \(line)")
  exit(1)
}
func expect(_ condition: Bool, line: Int = #line) {
  checks += 1
  if !condition { fail(line) }
}
func reject<T>(_ line: Int = #line, _ action: () throws -> T) {
  checks += 1
  do { _ = try action() } catch { return }
  fail(line)
}
func bytes(_ value: Any) throws -> Data { try JSONSerialization.data(withJSONObject: value) }
func replace(_ source: Object, _ delta: Object) -> Object { source.merging(delta) { _, new in new } }
func input(_ delta: Object) throws -> ToolRequest { try ToolRequest(bytes(replace(wire, delta))) }
func put(_ value: String, _ path: String) throws { try Data(value.utf8).write(to: URL(fileURLWithPath: path)) }

func testRequest() throws {
  for invalid: Object in [
    ["socket": "/tmp/bamboo-1/browser.sock"], ["socket": "/tmp/../home/browser.sock"],
    ["token": String(repeating: "G", count: 64)], ["active_tab_id": "other"],
    ["page_epoch": 0], ["page_epoch": -1], ["page_epoch": true], ["page_epoch": 1.5],
    ["page_epoch": 9_007_199_254_740_992], ["session_id": ""], ["session_id": "bad\nid"],
    ["session_id": String(repeating: "x", count: 257)], ["locale": "de-DE"],
    ["action": "export"], ["action": "remove"], ["extension_id": digest],
    ["action": "remove", "extension_id": "../folder"], ["path": "source"],
    ["cookies": [sample]], ["directory": "picked"], ["profile": "shared"],
  ] { reject { try input(invalid) } }
  for invalid in [
    #"{"nested":{"k":false,"\u006b":true}}"#, #"{"x":2,"x":1}"#, #"[{"ok":true},]"#, #"{"x":1,}"#,
  ] { reject { try BrowserPolicy.json(Data(invalid.utf8)) } }
  let request = try input(["locale": "fr-FR", "action": "remove", "extension_id": digest])
  let forwarded = request.message(.list)
  expect(forwarded["locale"] == nil && forwarded["socket"] == nil && forwarded["extension_id"] == nil)
  expect(forwarded["session_id"] as? String == "session")
}

func testCookies(_ root: String) throws {
  expect(try BrowserPolicy.site("https://EXAMPLE.test:443/a?x=b") == "https://example.test")
  expect(try BrowserPolicy.site("http://127.0.0.1:8080/a") == "http://127.0.0.1:8080")
  expect(try BrowserPolicy.site("http://[::1]/") == "http://[::1]")
  expect(try BrowserPolicy.site("http://localhost/") == "http://localhost")
  for invalid in [
    "https://demo.test./", "http://example.test/", "http://127.1/", "http://127.0.0.2/",
    "file:///users/me/foo", "https://user@example.test/", "https://:pass@example.test",
    "https://demo.test:70000/", "https://@demo.test/", "http://localhost.test/", "https://%00demo.test/",
  ] { reject { try BrowserPolicy.site(invalid) } }
  let file = root + "/cookies.json"
  let first = replace(sample, [
    "path": "/scope", "httpOnly": true, "sameSite": "lax", "expirationDate": 4_102_444_800,
    "storeId": "other", "id": 1,
  ])
  let second: Object = ["name": "second", "url": "https://example.test/", "expires": -1, "value": ""]
  try bytes([first, second]).write(to: URL(fileURLWithPath: file))
  let data = try BrowserPolicy.regular(file, limit: 512 * 1024)
  let result = try BrowserPolicy.cookies(BrowserPolicy.json(data), url: page)
  expect(result.count == 2 && result[0]["url"] as? String == "https://example.test/")
  expect(result[0]["domain"] == nil && result[0]["storeId"] == nil && result[0]["id"] == nil)
  expect(result[0]["sameSite"] as? String == "Lax" && result[1]["expires"] == nil)
  expect(result[0]["secure"] as? Bool == true && result[0]["httpOnly"] as? Bool == true)
  expect(try BrowserPolicy.cookies(BrowserPolicy.json(bytes(result)), url: page).count == 2)

  for invalid: Object in [
    ["domain": ".example.test"], ["domain": "other.test"], ["domain": "sub.example.test"],
    ["domain": NSNull()], ["hostOnly": false], ["url": "https://example.test:8080/"],
    ["url": "https://different.test/"], ["httpOnly": 1], ["secure": "true"],
    ["expires": true], ["expires": 1], ["expires": -1, "session": false], ["session": false],
    ["expires": 4_102_444_800, "session": true], ["expires": -1, "expirationDate": -1],
    ["name": ""], ["name": "bad,name"], ["name": "bad key"], ["path": "../path"],
    ["path": "/path;value"], ["path": "/" + String(repeating: "a", count: 1024)],
    ["value": "a;b"], ["value": String(repeating: "a", count: 4096)], ["value": "a\nb"],
    ["sameSite": "none", "secure": false], ["sameSite": "invalid"],
    ["name": "__Host-id", "path": "/work"], ["name": "__Secure-id", "secure": false],
    ["name": "__Http-id"], ["name": "__Host-Http-id"], ["partitionKey": "foreign"],
  ] { reject { try BrowserPolicy.cookies([second, replace(sample, invalid)], url: page) } }
  reject { try BrowserPolicy.cookies([sample, sample], url: page) }
  reject { try BrowserPolicy.cookies([], url: page) }
  reject { try BrowserPolicy.cookies((1...181).map { replace(sample, ["name": "x\($0)"]) }, url: page) }
  reject { try BrowserPolicy.regular(file, limit: 10) }
  reject { try BrowserPolicy.regular(root, limit: 100) }
  let alias = root + "/alias"
  expect(symlink(file, alias) == 0)
  reject { try BrowserPolicy.regular(alias, limit: 8192) }
  expect(unlink(alias) == 0 && link(file, alias) == 0)
  reject { try BrowserPolicy.regular(file, limit: 8192) }
  expect(unlink(alias) == 0 && mkfifo(alias, 0o600) == 0)
  reject { try BrowserPolicy.regular(alias, limit: 8192) }
  expect(unlink(alias) == 0)
}

func testExtensions(_ root: String) throws {
  let source = root + "/source"
  let script = source + "/js/mark.js"
  let file = source + "/manifest.json"
  expect(mkdir(source, 0o700) == 0 && mkdir(source + "/js", 0o700) == 0)
  try put("background", source + "/worker.js")
  try put("original", script)
  for (needle, replacement) in [
    ("http://127.0.0.1/*", "<all_urls>"), ("http://127.0.0.1/*", "https://*.example.test/*"),
    ("http://127.0.0.1/*", "https://example.test:8443/*"), ("http://127.0.0.1/*", "http://127.1/*"),
    ("js/mark.js", "../script.js"), ("worker.js", "missing.js"), ("storage", "nativeMessaging"),
    ("storage", "cookies"), ("storage", "tabs"), ("1.0", "01.1"), ("1.0", "0.0"), ("1.0", "65536"),
    ("1.0", "1.2.3.4.5"), ("Marker", "  "), ("Marker", "name\\nspoof"),
    (#""manifest_version":3"#, #""manifest_version":2"#),
    (#""manifest_version":3"#, #""manifest_version":3,"manifest_version":2"#),
    (#""permissions""#, #""optional_permissions":["tabs"],"permissions""#),
    (#""matches""#, #""world":"MAIN","matches""#),
  ] {
    try put(manifest.replacingOccurrences(of: needle, with: replacement), file)
    reject { try ExtensionSnapshot.review(source) }
  }
  try put(manifest, file)
  let alias = source + "/linked"
  expect(symlink(script, alias) == 0)
  reject { try ExtensionSnapshot.review(source) }
  expect(unlink(alias) == 0 && link(script, alias) == 0)
  reject { try ExtensionSnapshot.review(source) }
  expect(unlink(alias) == 0)
  try put("", alias)
  expect(truncate(alias, 16 * 1024 * 1024 + 1) == 0)
  reject { try ExtensionSnapshot.review(source) }
  expect(unlink(alias) == 0)
  try put("", source + "/.hidden")
  reject { try ExtensionSnapshot.review(source) }
  expect(unlink(source + "/.hidden") == 0)

  let snapshot = try ExtensionSnapshot.review(source)
  expect(snapshot.id == digest)
  expect(snapshot.grants == "http://127.0.0.1, service_worker, storage")
  let home = root + "/BrowserExtensions"
  let store = try ExtensionStore(path: home)
  try put("modified after review", script)
  try store.stage(snapshot)
  expect(try store.paths().isEmpty)
  try store.install(digest)
  expect(try store.paths() == [home + "/" + digest])
  expect(try BrowserPolicy.regular(home + "/" + digest + "/js/mark.js", limit: 20) == Data("original".utf8))
  try store.stage(snapshot)
  reject { try store.install(digest) }
  store.discard(digest)
  reject { try store.remove("../other") }
  try put("changed", home + "/" + digest + "/worker.js")
  expect(try store.paths().isEmpty)
  reject { try store.remove(digest) }
  try put("background", home + "/" + digest + "/worker.js")
  try store.remove(digest)
  try store.stage(snapshot)
  try put("changed", home + "/.pending-" + digest + "/worker.js")
  reject { try store.install(digest) }
  store.discard(digest)
  expect(try store.paths().isEmpty)
  try put("original", script)
  reject { try ExtensionStore(path: root + "/unsafe,path") }
  reject { try ExtensionStore(path: root + "/missing/../BrowserExtensions") }
  let link = root + "/alias"
  expect(symlink(home, link) == 0)
  reject { try ExtensionStore(path: link) }
  reject { try ExtensionStore(path: link + "/nested") }
  expect(unlink(link) == 0 && chmod(home, 0o755) == 0)
  reject { try ExtensionStore(path: home) }
  reject { try store.paths() }
  expect(chmod(home, 0o700) == 0)
}

func testManagement(_ root: String) throws {
  let request = try input(["action": "import"])
  var actions = [String]()
  func picker(_ directory: Bool) -> String { root + (directory ? "/source" : "/cookies.json") }
  func denied(_ response: Object) -> Object { ["ok": false, "code": "forbidden", "untrusted": "details"] }
  reject {
    try BrowserManagement(
      request: request, root: root, send: denied,
      choose: { _ in fail(#line) }, confirm: { _ in fail(#line) }
    ).run()
  }
  func mock(_ request: Object) throws -> Object {
    let action = request["action"] as! String
    actions.append(action)
    if action == "list" { return empty }
    expect(action == "import")
    let cookies = try BrowserPolicy.cookies(request["cookies"] as Any, url: page)
    return ["ok": true, "count": cookies.count, "token": "do not return", "cookies": cookies]
  }
  reject {
    try BrowserManagement(
      request: request, root: root, send: mock, choose: picker, confirm: { _ in false }
    ).run()
  }
  expect(actions == ["list"])
  actions.removeAll()
  reject {
    try BrowserManagement(
      request: request, root: root, send: { command in
        if actions.isEmpty { return try mock(command) }
        actions.append(command["action"] as! String)
        return ["ok": false, "code": "stale"]
      }, choose: picker, confirm: { _ in true }
    ).run()
  }
  expect(actions == ["list", "list"])
  actions.removeAll()
  let receipt = try BrowserManagement(
    request: request, root: root, send: mock, choose: picker, confirm: { event in
      guard case let .cookies(count, origin) = event else { fail(#line) }
      expect(count == 2 && origin == "https://example.test")
      return true
    }
  ).run()
  expect(actions == ["list", "list", "import"])
  expect(Set(receipt.keys) == ["ok", "count"] && receipt["count"] as? Int == 2)

  let store = try ExtensionStore(path: root + "/BrowserExtensions")
  func extensionChannel(_ command: Object) throws -> Object {
    let action = command["action"] as! String
    actions.append(action)
    if action == "install" { try store.install(command["extension_id"] as! String) }
    if action == "remove" { try store.remove(command["extension_id"] as! String) }
    return ["ok": true, "extensions": try store.list(), "restart": action != "list"]
  }
  let install = try input(["action": "install"])
  actions.removeAll()
  reject {
    try BrowserManagement(
      request: install, root: root, send: extensionChannel, choose: picker, confirm: { _ in false }
    ).run()
  }
  expect(try store.paths().isEmpty && actions == ["list"])
  actions.removeAll()
  reject {
    try BrowserManagement(
      request: install, root: root, send: { command in
        if command["action"] as? String == "install" { return denied(command) }
        return try extensionChannel(command)
      }, choose: picker, confirm: { _ in true }
    ).run()
  }
  expect(try fs.contentsOfDirectory(atPath: root + "/BrowserExtensions").isEmpty)
  actions.removeAll()
  let installed = try BrowserManagement(
    request: install, root: root, send: extensionChannel, choose: picker, confirm: { event in
      guard case let .install(name, version, grants) = event else { fail(#line) }
      expect(name == "Marker" && version == "1.0" && grants.contains("storage"))
      return true
    }
  ).run()
  expect(installed["restart"] as? Bool == true && actions == ["list", "list", "install"])
  let remove = try input(["action": "remove", "extension_id": digest])
  actions.removeAll()
  reject {
    try BrowserManagement(
      request: remove, root: root, send: extensionChannel, choose: { _ in fail(#line) }, confirm: { _ in false }
    ).run()
  }
  expect(try store.paths().count == 1 && actions == ["list"])
  actions.removeAll()
  _ = try BrowserManagement(
    request: remove, root: root, send: extensionChannel, choose: { _ in fail(#line) }, confirm: { event in
      guard case let .remove(name, _) = event else { fail(#line) }
      return name == "Marker"
    }
  ).run()
  expect(try store.paths().isEmpty && actions == ["list", "list", "remove"])
}

func run() throws {
  guard let base = realpath(fs.temporaryDirectory.path, nil) else { fail(#line) }
  defer { free(base) }
  let url = URL(fileURLWithPath: String(cString: base)).appendingPathComponent(UUID().uuidString)
  guard mkdir(url.path, 0o700) == 0 else { fail(#line) }
  defer { try? fs.removeItem(at: url) }
  print("Testing Request")
  try testRequest()
  print("Testing Cookies")
  try testCookies(url.path)
  print("Testing Extensions")
  try testExtensions(url.path)
  print("Testing Management")
  try testManagement(url.path)
}
do {
  try run()
  print("Passed \(checks) isolated browser-tools checks")
} catch {
  print("Unexpected test failure: \((error as? BrowserToolError)?.rawValue ?? "fixture")")
  exit(1)
}
