import CoreFoundation
import Darwin
import Foundation

// Compiled into both ends of the private browser channel. Neither end trusts
// serialized file paths, cookie domains or an extension manifest from its peer.
enum BrowserToolError: String, Error {
  case invalid, stale, forbidden, unavailable, failed, busy, cancelled
  case site, cookies, storage
  case badExtension = "extension"
}

enum BrowserPolicy {
  typealias Object = [String: Any]

  static func hex(_ value: String, count: Int) -> Bool {
    value.utf8.count == count && value.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
  }

  static func isDigest(_ value: String) -> Bool { hex(value, count: 64) }

  static func object(_ value: Any, only keys: Set<String>) throws -> Object {
    guard let result = value as? Object, keys.isSuperset(of: result.keys) else {
      throw BrowserToolError.invalid
    }
    return result
  }

  static func bool(_ value: Any?) -> Bool? {
    guard let number = value as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else { return nil }
    return number.boolValue
  }

  static func unsigned(_ value: Any?) -> UInt64? {
    guard let number = value as? NSNumber, CFGetTypeID(number) == CFNumberGetTypeID() else { return nil }
    return UInt64(number.stringValue)
  }

  // JSONSerialization alone collapses duplicate members. Reject ambiguous JSON
  // (including escaped duplicate keys) before the browser can parse it differently.
  static func json(_ bytes: Data) throws -> Any {
    guard String(data: bytes, encoding: .utf8) != nil, !bytes.contains(0) else {
      throw BrowserToolError.invalid
    }
    let raw = [UInt8](bytes)
    var objects = [Set<String>]()
    var i = 0
    func whitespace(_ b: UInt8) -> Bool { b == 32 || b == 9 || b == 10 || b == 13 }
    while i < raw.count {
      let start = i
      let byte = raw[i]
      i += 1
      switch byte {
      case 123:
        guard objects.count < 32 else { throw BrowserToolError.invalid }
        objects.append([])
      case 125:
        guard objects.popLast() != nil else { throw BrowserToolError.invalid }
      case 44:
        while i < raw.count && whitespace(raw[i]) { i += 1 }
        guard i < raw.count, raw[i] != 93, raw[i] != 125 else { throw BrowserToolError.invalid }
      case 34:
        while i < raw.count && raw[i] != 34 {
          if raw[i] == 92 { i += 1 }
          i += 1
        }
        guard i < raw.count else { throw BrowserToolError.invalid }
        i += 1
        let end = i
        while i < raw.count && whitespace(raw[i]) { i += 1 }
        if i < raw.count && raw[i] == 58 {
          let key = try JSONDecoder().decode(String.self, from: Data(raw[start..<end]))
          guard !objects.isEmpty, objects[objects.count - 1].insert(key).inserted else {
            throw BrowserToolError.invalid
          }
        }
      default: break
      }
    }
    return try JSONSerialization.jsonObject(with: bytes)
  }

  // Use a pinned descriptor for metadata and the bounded read. Reject symlinks
  // in any component, hard links, FIFOs, devices and oversized files.
  static func regular(_ path: String, limit: Int) throws -> Data {
    let fd = open(path, O_RDONLY | O_NOFOLLOW_ANY | O_CLOEXEC | O_NONBLOCK)
    guard fd >= 0 else { throw BrowserToolError.invalid }
    defer { close(fd) }
    var info = stat()
    guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG, info.st_nlink == 1,
      info.st_size >= 0, info.st_size <= limit
    else { throw BrowserToolError.invalid }
    var result = Data()
    var chunk = [UInt8](repeating: 0, count: min(65536, limit + 1))
    while result.count <= limit {
      let n = read(fd, &chunk, min(chunk.count, limit + 1 - result.count))
      if n < 0 && errno == EINTR { continue }
      guard n >= 0 else { throw BrowserToolError.invalid }
      if n == 0 { return result }
      result.append(contentsOf: chunk.prefix(n))
    }
    throw BrowserToolError.invalid
  }

  static func validDNSHost(_ host: String) -> Bool {
    guard !host.isEmpty, !host.hasSuffix("."), host.utf8.allSatisfy({
      (97...122).contains($0) || (48...57).contains($0) || $0 == 45 || $0 == 46 || $0 == 95
    }) else { return false }
    // Foundation accepts shortened, octal and hex IPv4 in places where Chromium
    // rewrites them. Only a canonical address is safe to compare literally.
    if let last = host.split(separator: ".").last,
      last.allSatisfy(\.isNumber) || last.starts(with: "0x")
    {
      var address = in_addr()
      return inet_pton(AF_INET, host, &address) == 1
    }
    return true
  }

  private static func origin(_ raw: String, forSelection: Bool = false) throws -> (url: String, host: String, secure: Bool) {
    guard raw.utf8.count <= 8192, raw.utf8.allSatisfy({ $0 > 32 && $0 != 127 && $0 != 92 }),
      let parsed = URL(string: raw), let scheme = parsed.scheme?.lowercased(),
      raw.lowercased().hasPrefix(scheme + "://"), parsed.user == nil, parsed.password == nil,
      let original = parsed.host?.lowercased(), !original.isEmpty,
      (0...65535).contains(parsed.port ?? 0)
    else { throw BrowserToolError.site }
    let authority = raw.dropFirst(scheme.count + 3).prefix { !"/?#".contains($0) }
    guard !authority.contains("%"), !authority.hasSuffix(":") else { throw BrowserToolError.site }
    let host: String
    if original.contains(":") {
      var address = in6_addr()
      var buf = [CChar](repeating: 0, count: Int(INET6_ADDRSTRLEN))
      guard inet_pton(AF_INET6, original, &address) == 1,
        inet_ntop(AF_INET6, &address, &buf, socklen_t(buf.count)) != nil
      else { throw BrowserToolError.site }
      host = "[" + String(cString: buf) + "]"
    } else {
      guard validDNSHost(original) else { throw BrowserToolError.site }
      host = original
    }
    let secure = scheme == "https"
    let loopback = ["localhost", "127.0.0.1", "[::1]"].contains(host)
    guard secure || (scheme == "http" && (forSelection || loopback)) else {
      throw BrowserToolError.site
    }
    let port = parsed.port.flatMap { $0 == (secure ? 443 : 80) ? nil : ":" + String($0) } ?? ""
    return (scheme + "://" + host + port, host, secure)
  }

  static func site(_ url: String) throws -> String { try origin(url).url }

  static func selectionSite(_ url: String) throws -> String { try origin(url, forSelection: true).url }

  static let selectionLimit = 16 * 1024

  static func selectionReply(_ value: Any?) throws -> Object {
    guard let text = value as? String, text.utf8.count <= selectionLimit, !text.utf8.contains(0)
    else { throw BrowserToolError.forbidden }
    let reply: Object = ["ok": true, "text": text]
    // Escaped control characters can exceed the socket's one-line limit.
    guard try JSONSerialization.data(withJSONObject: reply).count <= 64 * 1024 else {
      throw BrowserToolError.forbidden
    }
    return reply
  }

  static func cookies(_ items: Any, url: String) throws -> [Object] {
    let target = try origin(url)
    let now = Date().timeIntervalSince1970
    guard let list = items as? [Any], (1...180).contains(list.count) else { throw BrowserToolError.cookies }
    var seen = Set<String>()
    return try list.map { item in
      var row = try object(item, only: [
        "name", "value", "url", "domain", "path", "secure", "httpOnly", "hostOnly", "sameSite",
        "expires", "expirationDate", "session", "storeId", "id",
      ])
      guard row["expires"] == nil || row["expirationDate"] == nil else { throw BrowserToolError.cookies }
      row = row.filter { !($0.value is NSNull) }
      for key in ["url", "domain", "path", "sameSite", "storeId"] where row[key] != nil {
        guard row[key] is String else { throw BrowserToolError.cookies }
      }
      for key in ["secure", "httpOnly", "hostOnly", "session"] where row[key] != nil {
        guard bool(row[key]) != nil else { throw BrowserToolError.cookies }
      }
      guard row["id"] == nil || unsigned(row["id"]) != nil,
        bool(row["hostOnly"]) != false, row["domain"] != nil || row["url"] != nil
      else { throw BrowserToolError.cookies }
      if let domain = row["domain"] as? String {
        guard domain.utf8.allSatisfy({ $0 < 128 }), domain.lowercased() == target.host else {
          throw BrowserToolError.cookies
        }
      }
      if let source = row["url"] as? String, try site(source) != target.url { throw BrowserToolError.cookies }
      let path = row["path"] as? String ?? "/"
      let secure = bool(row["secure"]) ?? target.secure
      let httpOnly = bool(row["httpOnly"]) ?? false
      guard let name = row["name"] as? String, let value = row["value"] as? String,
        !name.isEmpty, name.utf8.count + value.utf8.count <= 4096,
        name.utf8.allSatisfy({
          (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0)
            || "!#$%&'*+-.^_\u{60}|~".utf8.contains($0)
        }),
        value.utf8.allSatisfy({ (33...126).contains($0) && ![34, 59, 44, 92].contains($0) }),
        path.hasPrefix("/"), path.utf8.count <= 1024,
        path.utf8.allSatisfy({ (33...126).contains($0) && $0 != 59 }),
        !secure || target.secure, !name.hasPrefix("__Host-") || (path == "/" && secure),
        !name.hasPrefix("__Secure-") || secure,
        !(name.hasPrefix("__Http-") || name.hasPrefix("__Host-Http-")) || (secure && httpOnly),
        seen.insert(name + "\0" + path).inserted
      else { throw BrowserToolError.cookies }
      // Omit domain to force host-only scope. Never forward page path, query,
      // fragment, store ID, foreign cookie attributes or the raw input object.
      var result: Object = [
        "name": name, "value": value, "url": target.url + "/", "path": path,
        "secure": secure, "httpOnly": httpOnly,
      ]
      switch (row["sameSite"] as? String)?.lowercased() {
      case "strict": result["sameSite"] = "Strict"
      case "lax": result["sameSite"] = "Lax"
      case "none" where secure, "no_restriction" where secure: result["sameSite"] = "None"
      case nil, "unspecified": break
      default: throw BrowserToolError.cookies
      }
      let expires = row["expires"] ?? row["expirationDate"]
      let session = bool(row["session"])
      if let expires {
        guard let number = expires as? NSNumber, CFGetTypeID(number) == CFNumberGetTypeID() else {
          throw BrowserToolError.cookies
        }
        let seconds = number.doubleValue
        if seconds == -1 && session != false { return result }
        guard session != true, seconds > now, seconds <= 253_402_300_799 else { throw BrowserToolError.cookies }
        result["expires"] = seconds
      } else if session == false { throw BrowserToolError.cookies }
      return result
    }
  }
}
