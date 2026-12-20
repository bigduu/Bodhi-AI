// Fake CDP transport for Download.swift. No process launch, browser profile,
// network listener or user download folder is used.
import Darwin
import Foundation

typealias Object = [String: Any]
enum Fault: Error { case invalid, unverifiable, tooLarge, stale, downloadTimeout }
func now() -> Double { ProcessInfo.processInfo.systemUptime }
final class Tab {
  var address = "https://example.test/page#here"
  var target = "source"
  var session = "from"
  var document = "loader"
  var downloadDocument: DownloadDocument?
  var dialog: Object?
}
final class Scope {
  var active: Tab? = Tab()
  let chrome = Chromium()
  var popupVersion = 0
  var retired = false
  func check(_ args: Object) throws {
    guard args["expected_epoch"] as? Int == 7 else { throw Fault.stale }
  }
  func browserContext() -> Object { ["browserContextId": "isolated"] }
  func inspect() throws {}
}

final class Chromium {
  var events: (String, String, Object) -> Void = { _, _, _ in }
  var scenario = ""
  var query = 0, reads = 0
  var frozen = false
  var opened = false
  var href = "https://example.test/file"
  var current = "req1"
  var responses = 0
  var offset = 0
  func pump() throws { throw Fault.unverifiable }
  func pause(_ response: Bool, redirect: Bool = false) {
    var event: Object = [
      "requestId": current,
      "frameId": scenario == "wrongFrame" ? "foreign" : "private",
      "resourceType": "Document",
      "request": [
        "url": scenario == "foreignURL" ? "https://another.test/file" : href,
        "method": scenario == "post" ? "POST" : "GET",
      ],
    ]
    if response {
      responses += 1
      if scenario == "wrongID" { event["requestId"] = "missing" }
      if scenario.hasPrefix("redirect") && responses == 1 {
        event["responseStatusCode"] = 302
        event["responseHeaders"] = [
          [
            "name": "location",
            "value": scenario == "redirectDown" ? "http://example.test/file" : "/other.bin",
          ]
        ]
      } else {
        event["responseStatusCode"] = scenario == "notFound" ? 404 : 200
        var headers = [
          [
            "name": "Content-Type",
            "value": scenario == "html" ? "text/html; charset=utf8" : "application/octet-stream",
          ]
        ]
        if scenario == "refresh" { headers.append(["name": "Refresh", "value": "0"]) }
        if scenario == "oversized" {
          headers.append(["name": "content-length", "value": "262145"])
        }
        if scenario == "wrongSize" { headers.append(["name": "content-length", "value": "5"]) }
        if scenario == "filename" {
          headers.append([
            "name": "content-disposition", "value": "attachment; filename=\"../report.bin\"",
          ])
        }
        event["responseHeaders"] = headers
      }
    } else if redirect && scenario != "redirectMissing" {
      event["redirectedRequestId"] = "req1"
    }
    events("to", "Fetch.requestPaused", event)
  }
  func submit(_ method: String, _ params: Object, in session: String) throws {
    precondition(method == "Page.navigate" && params["url"] as? String == href && session == "to")
    pause(false)
  }
  @discardableResult
  func call(
    _ method: String, _ params: Object = [:], in session: String? = nil, timeout: Double = 4
  ) throws -> Object {
    switch method {
    case "Emulation.setScriptExecutionDisabled":
      if session == "from" { frozen = params["value"] as! Bool }
    case "Page.createIsolatedWorld": return ["executionContextId": 1]
    case "DOM.getDocument": return ["root": ["nodeId": 3]]
    case "DOM.querySelectorAll":
      query += 1
      if scenario == "changed" && query == 2 { return ["nodeIds": [19]] }
      return ["nodeIds": scenario == "duplicate" ? [4, 5] : [4]]
    case "DOM.resolveNode": return ["object": ["objectId": "anchor"]]
    case "Runtime.callFunctionOn":
      reads += 1
      if scenario == "button" { return ["result": ["value": NSNull()]] }
      let dest =
        scenario == "script"
        ? "javascript:alert()"
        : scenario == "credentials"
          ? "https://user@example.test/file"
          : scenario == "downgrade"
            ? "http://example.test/file"
            : scenario == "replaced" && reads == 2 ? "https://example.test/unexpected" : href
      return ["result": ["value": ["href": dest, "download": "sample.bin"]]]
    case "Target.createTarget":
      precondition(
        params["browserContextId"] as? String == "isolated"
          && params["url"] as? String == "about:blank")
      opened = true
      return ["targetId": "private"]
    case "Target.attachToTarget": return ["sessionId": "to"]
    case "Page.getFrameTree": return ["frameTree": ["frame": ["id": "private"]]]
    case "Fetch.continueRequest": pause(true)
    case "Fetch.continueResponse":
      href = "https://example.test/other.bin"
      current = "req2"
      pause(false, redirect: true)
    case "Fetch.takeResponseBodyAsStream": return ["stream": "stream"]
    case "IO.read":
      let size = params["size"] as! Int
      precondition(size <= 65536 && offset + size <= 262145)
      let length = scenario == "actualOverflow" ? 262145 : scenario == "exactLimit" ? 262144 : 4
      let data = Data(repeating: 0xff, count: min(size, length - offset))
      offset += data.count
      return ["base64Encoded": true, "data": data.base64EncodedString(), "eof": offset == length]
    case "Target.closeTarget":
      opened = false
      return ["success": true]
    case "Browser.setDownloadBehavior": fatalError("global download permission changed")
    default: break
    }
    return [:]
  }
}
let cases = [
  "valid", "filename", "redirect", "exactLimit", "wrongFrame", "foreignURL", "post", "wrongID",
  "redirectDown", "redirectMissing", "notFound", "html", "refresh", "oversized", "actualOverflow",
  "wrongSize", "changed", "duplicate", "button", "script", "credentials", "downgrade", "replaced",
  "noDocument", "sandbox", "serviceWorker", "stale", "url", "path",
]
for tag in cases {
  let scope = Scope()
  let tab = scope.active!
  scope.chrome.scenario = tag
  let shouldPass = ["valid", "filename", "redirect", "exactLimit"].contains(tag)
  var request: Object = ["selector": "#binary", "expected_epoch": tag == "stale" ? 6 : 7]
  if ["path", "url"].contains(tag) { request[tag] = "/ignored" }
  let headers: [String: String] =
    tag == "sandbox"
    ? ["content-security-policy": "style-src 'self'; SANDBOX allow-downloads"] : [:]
  if tag != "noDocument" {
    let response: Object = [
      "headers": headers, "status": 200, "url": "https://example.test/page",
      "fromServiceWorker": tag == "serviceWorker",
    ]
    recordDownloadDocument(
      tab, ["type": "Document", "frameId": "source", "loaderId": "loader", "response": response])
  }
  do {
    let receipt = try scope.download(tab, request)
    precondition(shouldPass, tag)
    precondition(receipt["byte_count"] as? Int == (tag == "exactLimit" ? 262144 : 4))
    precondition(
      receipt["filename"] as? String == (tag == "filename" ? "report.bin" : "sample.bin"))
    precondition(receipt["path"] == nil && (receipt["sha256"] as? String)?.count == 64)
  } catch {
    if shouldPass {
      print("Failed", tag, error)
      exit(1)
    }
  }
  precondition(!scope.chrome.frozen && !scope.chrome.opened, tag)
}
print("\(cases.count) isolated CDP checks passed")
