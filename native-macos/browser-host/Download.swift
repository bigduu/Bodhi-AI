import CryptoKit
import Darwin
import Foundation

// Record provenance at navigation time. A later inspection of the page's DOM
// cannot prove which CSP headers were attached to its main document.
struct DownloadDocument {
  let loader: String
  let url: String
}

func recordDownloadDocument(_ tab: Tab, _ params: Object) {
  guard params["type"] as? String == "Document", params["frameId"] as? String == tab.target else {
    return
  }
  tab.downloadDocument = nil
  guard let loader = params["loaderId"] as? String, !loader.isEmpty,
    let response = params["response"] as? Object, response["fromServiceWorker"] as? Bool != true,
    let status = response["status"] as? Int, (200...299).contains(status),
    let url = response["url"] as? String, let headers = response["headers"] as? [String: String]
  else { return }
  for (name, value) in headers where name.lowercased() == "content-security-policy" {
    for directive in value.lowercased().split(whereSeparator: { ";,\r\n".contains($0) }) {
      if directive.split(whereSeparator: \.isWhitespace).first == "sandbox" { return }
    }
  }
  tab.downloadDocument = DownloadDocument(loader: loader, url: url)
}

private let maximumDownload = 256 * 1024

private func verifiedLink(_ raw: String, relativeTo previous: URL? = nil) throws -> URL {
  guard (1...2048).contains(raw.utf8.count),
    !raw.utf8.contains(where: { $0 <= 32 || $0 == 127 || $0 == 92 }),
    let url = URL(string: raw, relativeTo: previous)?.absoluteURL,
    var components = URLComponents(url: url, resolvingAgainstBaseURL: true),
    let scheme = components.scheme, ["https", "http"].contains(scheme),
    previous?.scheme != "https" || scheme == "https",
    let host = components.host, !host.isEmpty, !host.contains("%"),
    components.user == nil, components.password == nil,
    (0...65535).contains(components.port ?? 0)
  else { throw Fault.unverifiable }
  components.fragment = nil
  guard let value = components.url, value.absoluteString.utf8.count <= 2048 else {
    throw Fault.unverifiable
  }
  return value
}

private func sameOrigin(_ lhs: URL, _ rhs: URL) -> Bool {
  lhs.scheme == rhs.scheme && lhs.host == rhs.host && lhs.port == rhs.port
}

private struct DownloadLink {
  let source: URL
  let url: URL
  let suggestion: String?
}

private struct DownloadHeaders {
  let values: [String: String]

  init(_ event: Object) throws {
    guard let headers = event["responseHeaders"] as? [[String: String]] else {
      throw Fault.unverifiable
    }
    var values = [String: String]()
    for entry in headers {
      guard let name = entry["name"]?.lowercased(), let value = entry["value"] else {
        throw Fault.unverifiable
      }
      if [
        "location", "content-type", "content-length", "content-encoding", "content-disposition",
        "refresh",
      ].contains(name) {
        guard values[name] == nil, name != "refresh", !value.contains("\n"), !value.contains("\r")
        else {
          throw Fault.unverifiable
        }
        values[name] = value.trimmingCharacters(in: .whitespaces)
      }
    }
    self.values = values
  }

  func validate(_ url: URL, _ link: DownloadLink) throws -> (name: String, length: Int?) {
    let disposition = values["content-disposition"]?.components(separatedBy: ";") ?? []
    let attachment =
      disposition.first?.lowercased().trimmingCharacters(in: .whitespaces) == "attachment"
    let suggested =
      sameOrigin(link.source, link.url) && sameOrigin(link.source, url) ? link.suggestion : nil
    guard
      let mime = values["content-type"]?.components(separatedBy: ";").first?.lowercased()
        .trimmingCharacters(in: .whitespaces),
      mime.contains("/"), !mime.contains(","), mime != "text/html", mime != "application/xhtml+xml",
      attachment || suggested != nil || mime == "application/octet-stream"
    else { throw Fault.unverifiable }
    var length: Int?
    if let raw = values["content-length"] {
      guard let count = Int(raw), count >= 0 else { throw Fault.unverifiable }
      guard count <= maximumDownload else { throw Fault.tooLarge }
      if values["content-encoding"] == nil { length = count }
    }
    var filename: String?
    for property in disposition.dropFirst() {
      let fields = property.split(separator: "=", maxSplits: 1)
      if fields.count == 2
        && fields[0].trimmingCharacters(in: .whitespaces).lowercased() == "filename"
      {
        filename = fields[1].trimmingCharacters(in: CharacterSet(charactersIn: "\" \t"))
        break
      }
    }
    let raw = (filename ?? suggested ?? url.lastPathComponent).prefix(1024)
    let leaf = raw.split(whereSeparator: { $0 == "/" || $0 == "\\" }).last ?? ""
    let cleaned = leaf.components(separatedBy: .controlCharacters).joined().trimmingCharacters(
      in: .whitespaces)
    var name = ""
    for letter in cleaned {
      if name.utf8.count + letter.utf8.count > 180 { break }
      name.append(letter)
    }
    if ["", ".", ".."].contains(name) { name = "download.bin" }
    return (name, length)
  }
}

extension Scope {
  // Resolve the selector via CDP, then read the pinned element in an isolated
  // world. No page-provided onclick handler, getters or query functions run.
  private func selectedLink(_ tab: Tab, _ selector: String, _ source: URL) throws -> DownloadLink {
    let session = tab.session
    let world = try chrome.call(
      "Page.createIsolatedWorld",
      [
        "frameId": tab.target, "worldName": "BodhiLinkInspection",
      ], in: session)
    guard let context = world["executionContextId"] as? Int else { throw Fault.unverifiable }
    let document = try chrome.call("DOM.getDocument", ["depth": 0], in: session)
    guard let root = (document["root"] as? Object)?["nodeId"] as? Int else {
      throw Fault.unverifiable
    }
    func selected() throws -> Int {
      let result = try chrome.call(
        "DOM.querySelectorAll", ["nodeId": root, "selector": selector], in: session)
      guard let nodes = result["nodeIds"] as? [Int], nodes.count == 1 else {
        throw Fault.unverifiable
      }
      return nodes[0]
    }
    let id = try selected()
    try chrome.call("DOM.scrollIntoViewIfNeeded", ["nodeId": id], in: session)
    let handle = try chrome.call(
      "DOM.resolveNode", ["nodeId": id, "executionContextId": context], in: session)
    guard let object = (handle["object"] as? Object)?["objectId"] as? String else {
      throw Fault.unverifiable
    }
    defer {
      _ = try? chrome.call("Runtime.releaseObject", ["objectId": object], in: session, timeout: 1)
    }
    let inspect = """
      function () {
        if (!(this instanceof HTMLAnchorElement) || !this.isConnected || window !== top ||
            this.closest('[inert],[aria-disabled="true"]')) return null;
        const raw = this.getAttribute('href'), download = this.getAttribute('download');
        if (!raw || !raw.trim() || raw.length > 2048 || this.href.length > 2048 ||
            (download !== null && download.length > 180)) return null;
        const r = this.getBoundingClientRect(), style = getComputedStyle(this);
        if (!r.width || !r.height || style.visibility !== 'visible' || style.pointerEvents === 'none' ||
            style.opacity === '0') return null;
        const hit = Document.prototype.elementFromPoint.call(document, r.x+r.width/2, r.y+r.height/2);
        if (!hit || !this.contains(hit)) return null;
        return {raw, href:this.href, download, x:r.x, y:r.y, w:r.width, h:r.height};
      }
      """
    func read() throws -> Object {
      let response = try chrome.call(
        "Runtime.callFunctionOn",
        [
          "functionDeclaration": inspect, "objectId": object, "returnByValue": true, "silent": true,
        ], in: session)
      guard response["exceptionDetails"] == nil,
        let value = (response["result"] as? Object)?["value"] as? Object
      else { throw Fault.unverifiable }
      return value
    }
    let first = try read()
    usleep(25_000)
    guard try selected() == id, try (first as NSDictionary).isEqual(to: read()),
      let href = first["href"] as? String
    else { throw Fault.unverifiable }
    let url = try verifiedLink(href)
    guard source.scheme != "https" || url.scheme == "https" else { throw Fault.unverifiable }
    return DownloadLink(source: source, url: url, suggestion: first["download"] as? String)
  }

  func download(_ tab: Tab, _ args: Object) throws -> Object {
    guard Set(args.keys) == ["selector", "expected_epoch"],
      let selector = args["selector"] as? String,
      (1...512).contains(selector.utf8.count),
      !selector.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    else { throw Fault.invalid }
    try check(args)
    let source = try verifiedLink(tab.address)
    let deadline = now() + 17
    let popup = popupVersion
    func samePage() throws {
      try check(args)
      guard active === tab, !retired, tab.dialog == nil, popupVersion == popup,
        let headers = tab.downloadDocument, headers.loader == tab.document,
        headers.url == source.absoluteString
      else { throw Fault.unverifiable }
    }
    try samePage()
    let session = tab.session
    try chrome.call("Emulation.setScriptExecutionDisabled", ["value": true], in: session)
    var frozen = true
    defer {
      if frozen {
        _ = try? chrome.call(
          "Emulation.setScriptExecutionDisabled", ["value": false], in: session, timeout: 1)
      }
    }
    let link: DownloadLink
    do { link = try selectedLink(tab, selector, source) } catch {
      try samePage()
      throw Fault.unverifiable
    }
    try samePage()
    let transfer = PrivateTransfer(chrome: chrome, deadline: deadline)
    let receipt = try transfer.fetch(link, context: browserContext(), validate: samePage)
    try chrome.call(
      "Emulation.setScriptExecutionDisabled", ["value": false], in: session, timeout: 1)
    frozen = false
    try inspect()
    try samePage()
    return receipt
  }
}

// No download permission changes, host filesystem path, or navigation on the
// user's tab. Pause the private main-frame GET before it reaches the renderer.
private final class PrivateTransfer {
  let chrome: Chromium
  let deadline: Double
  var session = ""
  var paused: Object?
  var rejected = false

  init(chrome: Chromium, deadline: Double) {
    self.chrome = chrome
    self.deadline = deadline
  }

  @discardableResult
  func call(_ method: String, _ params: Object = [:]) throws -> Object {
    let remaining = deadline - now()
    guard remaining > 0 else { throw Fault.downloadTimeout }
    return try chrome.call(method, params, in: session, timeout: min(4, remaining))
  }

  func next(_ frame: String, url: URL, validate: () throws -> Void) throws -> Object {
    while !rejected && paused == nil {
      guard now() < deadline else { throw Fault.downloadTimeout }
      try chrome.pump()
      if paused == nil { usleep(15_000) }
    }
    try validate()
    guard !rejected, let event = paused,
      event["responseErrorReason"] == nil, event["frameId"] as? String == frame,
      event["resourceType"] as? String == "Document", let request = event["request"] as? Object,
      request["method"] as? String == "GET", request["url"] as? String == url.absoluteString
    else { throw Fault.unverifiable }
    paused = nil
    return event
  }

  func fetch(_ link: DownloadLink, context: Object, validate: () throws -> Void) throws -> Object {
    var params = context
    params["url"] = "about:blank"
    params["background"] = true
    guard let target = try chrome.call("Target.createTarget", params)["targetId"] as? String else {
      throw Fault.unverifiable
    }
    var open = true
    defer {
      if open { _ = try? chrome.call("Target.closeTarget", ["targetId": target], timeout: 1) }
    }
    guard
      let id = try chrome.call("Target.attachToTarget", ["targetId": target, "flatten": true])[
        "sessionId"] as? String
    else { throw Fault.unverifiable }
    session = id
    try call("Emulation.setScriptExecutionDisabled", ["value": true])
    try call("Network.setBypassServiceWorker", ["bypass": true])
    try call("Network.setCacheDisabled", ["cacheDisabled": true])
    try call("Page.enable")
    let tree = try call("Page.getFrameTree")["frameTree"] as? Object
    guard let frame = (tree?["frame"] as? Object)?["id"] as? String, frame == target else {
      throw Fault.unverifiable
    }
    let forward = chrome.events
    chrome.events = { [weak self] key, method, values in
      guard let self, key == self.session else {
        forward(key, method, values)
        return
      }
      if method == "Fetch.requestPaused" {
        if self.paused != nil { self.rejected = true }
        self.paused = values
      } else if ["Page.frameNavigated", "Page.windowOpen", "Page.javascriptDialogOpening"].contains(
        method)
      {
        self.rejected = true
      }
    }
    defer { chrome.events = forward }
    try call(
      "Fetch.enable",
      [
        "patterns": [
          ["urlPattern": "*", "requestStage": "Request"],
          ["urlPattern": "*", "requestStage": "Response"],
        ]
      ])
    try validate()
    // A synchronous Page.navigate would wait for the very response we pause.
    try chrome.submit(
      "Page.navigate", ["frameId": frame, "url": link.url.absoluteString], in: session)
    var url = link.url
    var previous: String?
    for hop in 0...5 {
      let request = try next(frame, url: url, validate: validate)
      guard request["responseStatusCode"] == nil, let key = request["requestId"] as? String,
        request["redirectedRequestId"] as? String == previous
      else { throw Fault.unverifiable }
      try call("Fetch.continueRequest", ["requestId": key])
      let response = try next(frame, url: url, validate: validate)
      guard response["requestId"] as? String == key,
        let status = response["responseStatusCode"] as? Int
      else {
        throw Fault.unverifiable
      }
      let headers = try DownloadHeaders(response)
      if [301, 302, 303, 307, 308].contains(status) {
        guard hop < 5, let location = headers.values["location"] else { throw Fault.unverifiable }
        url = try verifiedLink(location, relativeTo: url)
        previous = key
        try call("Fetch.continueResponse", ["requestId": key])
        continue
      }
      guard status == 200 || status == 206 else { throw Fault.unverifiable }
      let info = try headers.validate(url, link)
      let bytes = try drain(key)
      guard !rejected, paused == nil, info.length == nil || bytes.count == info.length else {
        throw Fault.unverifiable
      }
      try validate()
      guard
        try chrome.call("Target.closeTarget", ["targetId": target], timeout: 1)["success"] as? Bool
          == true
      else { throw Fault.unverifiable }
      open = false
      let hash = SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
      return [
        "filename": info.name, "byte_count": bytes.count,
        "sha256": hash, "data_base64": bytes.base64EncodedString(),
      ]
    }
    throw Fault.unverifiable
  }

  private func drain(_ key: String) throws -> Data {
    guard
      let stream = try call("Fetch.takeResponseBodyAsStream", ["requestId": key])["stream"]
        as? String
    else {
      throw Fault.unverifiable
    }
    defer {
      _ = try? call("IO.close", ["handle": stream])
      _ = try? call("Fetch.failRequest", ["requestId": key, "errorReason": "BlockedByClient"])
    }
    var bytes = Data()
    while now() < deadline {
      let length = min(65536, maximumDownload + 1 - bytes.count)
      let packet = try call("IO.read", ["handle": stream, "size": length])
      guard let string = packet["data"] as? String,
        let segment = packet["base64Encoded"] as? Bool == true
          ? Data(base64Encoded: string) : Data(string.utf8),
        let end = packet["eof"] as? Bool, end || !segment.isEmpty
      else { throw Fault.unverifiable }
      guard segment.count <= length, bytes.count + segment.count <= maximumDownload else {
        throw Fault.tooLarge
      }
      bytes.append(segment)
      if end { return bytes }
    }
    throw Fault.downloadTimeout
  }
}
