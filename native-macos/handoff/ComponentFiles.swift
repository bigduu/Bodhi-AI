import CryptoKit
import Darwin
import Foundation

// Match frontend_release::verify_inventory and browser_runtime::inventory_sha256.
// Only enumerated regular files under an owned slot can enter a copy plan.
// A manifest path is used as a lookup key, never as a source pathname.
struct ComponentFiles {
  private struct Resource: Codable {
    let path, sha256: String
    let size: Int64
  }

  private struct Manifest: Codable {
    let schemaVersion: Int
    let packageName, packageVersion, sourceRevision, entrypoint, resourcesSha256: String
    let sourceDirty: Bool
    let resources: [Resource]
  }

  static let browserTools: Set<String> = [
    "node/node", "chromium/chrome-headless-shell-mac-arm64/chrome-headless-shell",
  ]

  private(set) var files = [String: FileStamp]()
  private(set) var bytes: Int64 = 0

  init(_ root: URL, skipping: String? = nil) throws {
    try collect(root, path: "", skipping: skipping, depth: 0)
  }

  private mutating func collect(_ folder: URL, path: String, skipping: String?, depth: Int) throws {
    let names = try ProfileFiles.entries(folder)
    guard depth < 32, !names.isEmpty, names.count <= 16384 else { throw HandoffError.unsafe }
    for name in names {
      let relative = path + name
      guard !name.isEmpty, !name.hasSuffix("."), !name.hasSuffix(" "),
        !name.contains(where: { "\\/:<>\"|?*".contains($0) || $0.isNewline }),
        name.rangeOfCharacter(from: .controlCharacters) == nil
      else { throw HandoffError.unsafe }
      if relative == skipping { continue }
      let file = folder.appendingPathComponent(name)
      var info = stat()
      guard lstat(file.path, &info) == 0 else { throw HandoffError.unsafe }
      if info.st_mode & S_IFMT == S_IFDIR {
        try collect(file, path: relative + "/", skipping: skipping, depth: depth + 1)
      } else {
        guard files.count < 16384, files[relative] == nil,
          info.st_mode & S_IFMT == S_IFREG, info.st_size <= 2 * 1024 * 1024 * 1024 - bytes
        else { throw HandoffError.unsafe }
        let stamp = try ProfileFiles.stream(file)
        guard stamp.bytes == info.st_size else { throw HandoffError.conflict }
        files[relative] = stamp
        bytes += stamp.bytes
      }
    }
  }

  func verifyLotus(_ release: ComponentRelease.Lotus, dist: URL) throws {
    let name = "lotus-next-manifest.json"
    let data = try ProfileFiles.read(dist.appendingPathComponent(name), maxBytes: 1024 * 1024)
    guard ProfileFiles.digest(data) == release.manifestSha256,
      files[name]?.sha256 == release.manifestSha256
    else { throw HandoffError.version }
    let manifest: Manifest = try ComponentRelease.decode(data)
    guard manifest.schemaVersion == 1, manifest.packageName == "@bigduu/lotus-next",
      manifest.packageVersion == release.version, manifest.sourceRevision == release.sourceRevision,
      !manifest.sourceDirty, manifest.entrypoint == "index.html", files["index.html"] != nil,
      manifest.resourcesSha256 == release.resourcesSha256
    else { throw HandoffError.version }
    var hash = SHA256()
    var seen: Set<String> = [name]
    for file in manifest.resources {
      guard seen.insert(file.path).inserted,
        files[file.path] == FileStamp(bytes: file.size, sha256: file.sha256)
      else { throw HandoffError.version }
      hash.update(data: Data("\(file.path)\0\(file.size)\0\(file.sha256)\n".utf8))
    }
    guard seen.count == files.count, ProfileFiles.hex(hash.finalize()) == release.resourcesSha256
    else { throw HandoffError.version }
  }

  func verifyBrowser(_ receipt: Object, root: URL) throws {
    guard let host = receipt["hostSha256"] as? String, files["host.cjs"]?.sha256 == host,
      let lock = receipt["packageLockSha256"] as? String, files["package-lock.json"]?.sha256 == lock
    else { throw HandoffError.version }
    for tool in Self.browserTools {
      try Self.requireExecutable(root.appendingPathComponent(tool))
    }
    var hash = SHA256()
    for path in files.keys.sorted(by: { $0.utf8.lexicographicallyPrecedes($1.utf8) }) {
      guard let file = files[path] else { throw HandoffError.conflict }
      hash.update(data: Data("\(path)\0\(file.sha256)\n".utf8))
    }
    guard ProfileFiles.hex(hash.finalize()) == receipt["filesSha256"] as? String else {
      throw HandoffError.version
    }
  }

  static func requireExecutable(_ path: URL) throws {
    let file = try ProfileFiles.openOwned(path)
    var info = stat()
    guard fstat(file.fileDescriptor, &info) == 0, info.st_mode & 0o100 != 0 else {
      throw HandoffError.unsafe
    }
  }
}
