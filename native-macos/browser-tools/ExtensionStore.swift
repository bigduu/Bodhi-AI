import CryptoKit
import Darwin
import Foundation

// The only values used to identify an installed extension are SHA-256 digests
// over its complete relative path / byte stream, as in browser_manage/extensions.rs.
struct ExtensionSnapshot {
  fileprivate let files: [String: Data]
  let id: String
  let name: String
  let version: String
  let grants: String
  var summary: [String: String] { ["id": id, "name": name, "version": version] }

  static func review(_ path: String) throws -> ExtensionSnapshot {
    var files = [String: Data]()
    var entries = 1024
    var remaining = 16 * 1024 * 1024

    func collect(_ relative: String, depth: Int) throws {
      guard depth <= 8 else { throw BrowserToolError.badExtension }
      let folder = relative.isEmpty ? path : path + "/" + relative
      try ExtensionStore.visit(folder) { name in
        entries -= 1
        guard entries >= 0 else { throw BrowserToolError.badExtension }
        let next = relative.isEmpty ? name : relative + "/" + name
        let target = path + "/" + next
        var info = stat()
        guard lstat(target, &info) == 0 else { throw BrowserToolError.badExtension }
        let kind = info.st_mode & S_IFMT
        if kind == S_IFREG && name == ".DS_Store" { return }
        guard !name.hasPrefix("."), !name.contains("\\"),
          name.rangeOfCharacter(from: .controlCharacters) == nil
        else { throw BrowserToolError.badExtension }
        if kind == S_IFDIR {
          try collect(next, depth: depth + 1)
        } else {
          guard kind == S_IFREG, files[next] == nil else { throw BrowserToolError.badExtension }
          let data = try BrowserPolicy.regular(target, limit: remaining)
          remaining -= data.count
          files[next] = data
        }
      }
    }
    try collect("", depth: 0)
    guard let bytes = files["manifest.json"], bytes.count <= 64 * 1024 else {
      throw BrowserToolError.badExtension
    }
    let manifest = try Manifest(BrowserPolicy.json(bytes), files: files)
    var hash = SHA256()
    func update(_ data: Data) {
      withUnsafeBytes(of: UInt64(data.count).bigEndian) { hash.update(bufferPointer: $0) }
      hash.update(data: data)
    }
    for name in files.keys.sorted(by: { $0.utf8.lexicographicallyPrecedes($1.utf8) }) {
      update(Data(name.utf8))
      update(files[name]!)
    }
    let id = hash.finalize().map { String(format: "%02x", $0) }.joined()
    return ExtensionSnapshot(
      files: files, id: id, name: manifest.name, version: manifest.version, grants: manifest.grants)
  }
}

private struct Manifest {
  let name: String
  let version: String
  let grants: String

  init(_ input: Any, files: [String: Data]) throws {
    let bad = BrowserToolError.badExtension
    let doc = try BrowserPolicy.object(input, only: [
      "manifest_version", "name", "version", "description", "icons", "permissions",
      "host_permissions", "content_scripts", "background",
    ])
    guard BrowserPolicy.unsigned(doc["manifest_version"]) == 3,
      let name = doc["name"] as? String, name.utf8.count <= 128,
      !name.trimmingCharacters(in: .whitespaces).isEmpty,
      name.unicodeScalars.allSatisfy({ CharacterSet.alphanumerics.contains($0) || " ._-()".unicodeScalars.contains($0) }),
      let version = doc["version"] as? String,
      version.utf8.contains(where: { (49...57).contains($0) }),
      version.utf8.allSatisfy({ $0 == 46 || (48...57).contains($0) }),
      doc["description"] == nil || doc["description"] is NSNull || doc["description"] is String,
      let icons = (doc["icons"] ?? [String: String]()) as? [String: String],
      icons.values.allSatisfy({ files[$0] != nil }),
      let permissions = (doc["permissions"] ?? [String]()) as? [String],
      permissions.allSatisfy({ $0 == "storage" || $0 == "alarms" }),
      var patterns = (doc["host_permissions"] ?? [String]()) as? [String],
      let scripts = (doc["content_scripts"] ?? [Any]()) as? [Any]
    else { throw bad }
    let parts = version.split(separator: ".", omittingEmptySubsequences: false)
    guard parts.count <= 4,
      parts.allSatisfy({ UInt16($0) != nil && ($0.count == 1 || $0.first != "0") })
    else { throw bad }

    var grants = Set(permissions)
    if let background = doc["background"], !(background is NSNull) {
      let worker = try BrowserPolicy.object(background, only: ["service_worker", "type"])
      guard let file = worker["service_worker"] as? String, files[file] != nil,
        worker["type"] == nil || worker["type"] is NSNull || worker["type"] as? String == "module"
      else { throw bad }
      grants.insert("service_worker")
    } else if scripts.isEmpty { throw bad }
    for value in scripts {
      let script = try BrowserPolicy.object(value, only: ["matches", "js", "css", "run_at", "all_frames"])
      guard let matches = script["matches"] as? [String], !matches.isEmpty,
        let js = (script["js"] ?? [String]()) as? [String],
        let css = (script["css"] ?? [String]()) as? [String],
        !js.isEmpty || !css.isEmpty, (js + css).allSatisfy({ files[$0] != nil }),
        script["all_frames"] == nil || script["all_frames"] is NSNull
          || BrowserPolicy.bool(script["all_frames"]) != nil
      else { throw bad }
      if let at = script["run_at"], !(at is NSNull) {
        guard let phase = at as? String, ["document_start", "document_end", "document_idle"].contains(phase)
        else { throw bad }
      }
      patterns.append(contentsOf: matches)
    }
    for pattern in patterns {
      guard let separator = pattern.range(of: "://"), let slash = pattern[separator.upperBound...].firstIndex(of: "/")
      else { throw bad }
      let scheme = String(pattern[..<separator.lowerBound])
      let host = String(pattern[separator.upperBound..<slash])
      guard scheme == "http" || scheme == "https", host.utf8.count <= 128,
        !host.contains("_"), BrowserPolicy.validDNSHost(host), URL(string: pattern)?.host == host
      else { throw bad }
      grants.insert(scheme + "://" + host)
    }
    let display = grants.sorted().joined(separator: ", ")
    guard display.utf8.count <= 512 else { throw bad }
    self.name = name
    self.version = version
    self.grants = display
  }
}

struct ExtensionStore {
  private let path: String
  private let identity: stat
  private static let maximum = 16

  // No links, path lists or caller-provided extension roots from the socket.
  // The host receives this path from its launcher. The helper derives it from
  // the private NSH working directory.
  init(path: String) throws {
    guard path.hasPrefix("/"), !path.contains(","), !path.contains("\0"),
      path.split(separator: "/", omittingEmptySubsequences: false).dropFirst().allSatisfy({
        !$0.isEmpty && $0 != "." && $0 != ".."
      })
    else { throw BrowserToolError.storage }
    let parent = (path as NSString).deletingLastPathComponent
    _ = try Self.directory(parent, privateOnly: false)
    if mkdir(path, 0o700) != 0 && errno != EEXIST { throw BrowserToolError.storage }
    identity = try Self.directory(path)
    self.path = path
  }

  private static func directory(_ path: String, privateOnly: Bool = true) throws -> stat {
    let fd = open(path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW_ANY | O_CLOEXEC)
    guard fd >= 0 else { throw BrowserToolError.storage }
    defer { close(fd) }
    var info = stat()
    guard fstat(fd, &info) == 0, info.st_uid == getuid(),
      info.st_mode & (privateOnly ? 0o077 : 0o022) == 0
    else { throw BrowserToolError.storage }
    return info
  }

  private func verify() throws {
    let current = try Self.directory(path)
    guard current.st_dev == identity.st_dev, current.st_ino == identity.st_ino else {
      throw BrowserToolError.storage
    }
  }

  fileprivate static func visit(_ folder: String, _ body: (String) throws -> Void) throws {
    let fd = open(folder, O_RDONLY | O_DIRECTORY | O_NOFOLLOW_ANY | O_CLOEXEC)
    guard fd >= 0 else { throw BrowserToolError.storage }
    guard let stream = fdopendir(fd) else {
      close(fd)
      throw BrowserToolError.storage
    }
    defer { closedir(stream) }
    while true {
      errno = 0
      guard let entry = readdir(stream) else {
        if errno == 0 { return }
        throw BrowserToolError.storage
      }
      let name = withUnsafeBytes(of: entry.pointee.d_name) { raw in
        String(bytes: raw.prefix(Int(entry.pointee.d_namlen)), encoding: .utf8)
      }
      guard let name else { throw BrowserToolError.storage }
      if name != "." && name != ".." { try body(name) }
    }
  }

  private func checked(_ id: String, pending: Bool = false) throws -> ExtensionSnapshot {
    guard BrowserPolicy.isDigest(id) else { throw BrowserToolError.invalid }
    let folder = path + (pending ? "/.pending-" : "/") + id
    _ = try Self.directory(folder)
    let snapshot = try ExtensionSnapshot.review(folder)
    guard snapshot.id == id else { throw BrowserToolError.badExtension }
    return snapshot
  }

  // All activation and inventory reads verify the bytes again. A failed
  // verification cannot cause a changed bundle or pending install to load.
  func list() throws -> [[String: String]] {
    try verify()
    var result = [[String: String]]()
    var count = 0
    try Self.visit(path) { name in
      if !BrowserPolicy.isDigest(name) { return }
      count += 1
      guard count <= Self.maximum else { throw BrowserToolError.storage }
      if let snapshot = try? checked(name) { result.append(snapshot.summary) }
    }
    return result.sorted { $0["id"]! < $1["id"]! }
  }

  func paths() throws -> [String] {
    try list().map { path + "/" + $0["id"]! }
  }

  // Only the picker process stages a reviewed, in-memory snapshot. The host
  // cannot be asked to open the extension's original location.
  func stage(_ snapshot: ExtensionSnapshot) throws {
    try verify()
    let id = snapshot.id
    let pending = path + "/.pending-" + id
    if mkdir(pending, 0o700) != 0 {
      // Recover a complete stage left by an interrupted client, but only
      // for the very same digest the user just approved.
      guard errno == EEXIST, (try? checked(id, pending: true)) != nil else { throw BrowserToolError.storage }
      return
    }
    var complete = false
    defer { if !complete { try? FileManager.default.removeItem(atPath: pending) } }
    for (relative, bytes) in snapshot.files {
      let pieces = relative.split(separator: "/")
      var parent = pending
      for component in pieces.dropLast() {
        parent += "/" + component
        if mkdir(parent, 0o700) != 0 && errno != EEXIST { throw BrowserToolError.storage }
        _ = try Self.directory(parent)
      }
      let fd = open(pending + "/" + relative, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW_ANY | O_CLOEXEC, 0o600)
      guard fd >= 0 else { throw BrowserToolError.storage }
      defer { close(fd) }
      try FileHandle(fileDescriptor: fd, closeOnDealloc: false).write(contentsOf: bytes)
    }
    _ = try checked(id, pending: true)
    complete = true
  }

  func discard(_ id: String) {
    guard BrowserPolicy.isDigest(id), (try? verify()) != nil else { return }
    try? FileManager.default.removeItem(atPath: path + "/.pending-" + id)
  }

  func install(_ id: String) throws {
    try verify()
    guard BrowserPolicy.isDigest(id) else { throw BrowserToolError.invalid }
    var count = 0
    try Self.visit(path) { if BrowserPolicy.isDigest($0) { count += 1 } }
    guard count < Self.maximum else { throw BrowserToolError.storage }
    _ = try checked(id, pending: true)
    guard renamex_np(path + "/.pending-" + id, path + "/" + id, UInt32(RENAME_EXCL)) == 0 else {
      throw BrowserToolError.storage
    }
  }

  func remove(_ id: String) throws {
    try verify()
    _ = try checked(id)
    let off = path + "/.removed-" + UUID().uuidString
    guard renamex_np(path + "/" + id, off, UInt32(RENAME_EXCL)) == 0 else {
      throw BrowserToolError.storage
    }
    try FileManager.default.removeItem(atPath: off)
  }
}
