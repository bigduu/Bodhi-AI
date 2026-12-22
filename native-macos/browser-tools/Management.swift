import Foundation

enum Confirmation {
  case cookies(count: Int, origin: String)
  case install(name: String, version: String, grants: String)
  case remove(name: String, version: String)
}

struct BrowserManagement {
  typealias Object = BrowserPolicy.Object
  typealias Inventory = [[String: String]]
  let request: ToolRequest
  let root: String
  let send: (Object) throws -> Object
  let choose: (_ folder: Bool) throws -> String
  let confirm: (Confirmation) -> Bool

  private func exchange(_ message: Object) throws -> Object {
    let response = try send(message)
    guard BrowserPolicy.bool(response["ok"]) == true else {
      switch response["code"] as? String {
      case "stale": throw BrowserToolError.stale
      case "forbidden": throw BrowserToolError.forbidden
      case "invalid": throw BrowserToolError.invalid
      case "cancelled": throw BrowserToolError.cancelled
      case "busy": throw BrowserToolError.busy
      default: throw BrowserToolError.failed
      }
    }
    return response
  }

  // Never pass a raw reply or backend diagnostics back to the NSH process.
  private func inventory(_ response: Object) throws -> Inventory {
    guard let rows = response["extensions"] as? Inventory, rows.count <= 16 else { throw BrowserToolError.failed }
    var ids = Set<String>()
    return try rows.map { row in
      guard let id = row["id"], BrowserPolicy.isDigest(id), ids.insert(id).inserted,
        let name = row["name"], (1...128).contains(name.utf8.count),
        name.rangeOfCharacter(from: .controlCharacters) == nil,
        let version = row["version"], (1...23).contains(version.utf8.count),
        version.utf8.allSatisfy({ (48...57).contains($0) || $0 == 46 })
      else { throw BrowserToolError.failed }
      return ["id": id, "name": name, "version": version]
    }
  }

  private func current() throws -> Inventory {
    try inventory(exchange(request.message(.list)))
  }

  func run() throws -> Object {
    // A token alone is not authority. The host checks the live shared profile,
    // session, active tab, epoch and URL before any picker and again on mutation.
    switch request.action {
    case .copy:
      return try BrowserPolicy.selectionReply(exchange(request.message(.copy))["text"])
    case .list: return ["ok": true, "extensions": try current()]
    case .importCookies:
      _ = try current()
      let path = try choose(false)
      let cookies: [Object]
      do {
        let bytes = try BrowserPolicy.regular(path, limit: 512 * 1024)
        cookies = try BrowserPolicy.cookies(BrowserPolicy.json(bytes), url: request.url)
      } catch { throw BrowserToolError.cookies }
      guard confirm(.cookies(count: cookies.count, origin: request.origin)) else { throw BrowserToolError.cancelled }
      _ = try current()
      let response = try exchange(request.message(.importCookies, cookies: cookies))
      guard BrowserPolicy.unsigned(response["count"]) == UInt64(cookies.count) else { throw BrowserToolError.failed }
      return ["ok": true, "count": cookies.count]
    case .install:
      _ = try current()
      let source = try choose(true)
      let snapshot: ExtensionSnapshot
      do { snapshot = try ExtensionSnapshot.review(source) } catch { throw BrowserToolError.badExtension }
      guard confirm(.install(name: snapshot.name, version: snapshot.version, grants: snapshot.grants)) else {
        throw BrowserToolError.cancelled
      }
      let previous = try current()
      guard previous.count < 16, !previous.contains(where: { $0["id"] == snapshot.id }) else {
        throw BrowserToolError.storage
      }
      let store = try ExtensionStore(path: root + "/BrowserExtensions")
      try store.stage(snapshot)
      defer { store.discard(snapshot.id) }
      let response = try exchange(request.message(.install, id: snapshot.id))
      let updated = try inventory(response)
      guard BrowserPolicy.bool(response["restart"]) == true, updated.contains(snapshot.summary) else {
        throw BrowserToolError.failed
      }
      return ["ok": true, "extensions": updated, "restart": true]
    case .remove:
      let entries = try current()
      guard let id = request.extensionID, let row = entries.first(where: { $0["id"] == id }),
        let name = row["name"], let version = row["version"]
      else { throw BrowserToolError.stale }
      guard confirm(.remove(name: name, version: version)) else { throw BrowserToolError.cancelled }
      guard try current().contains(row) else { throw BrowserToolError.stale }
      let response = try exchange(request.message(.remove, id: id))
      let updated = try inventory(response)
      guard BrowserPolicy.bool(response["restart"]) == true, !updated.contains(where: { $0["id"] == id }) else {
        throw BrowserToolError.failed
      }
      return ["ok": true, "extensions": updated, "restart": true]
    }
  }
}
