import Foundation

// Only the two publisher release objects participate in the package pin.
// Sequence, notes and previous pairs are local update history, not authority
// for resource hashes or executable paths.
struct ComponentRelease {
  static let target = "aarch64-apple-darwin"

  struct Asset: Codable {
    let sha256: String
    let sizeBytes: Int64
    var stamp: FileStamp { FileStamp(bytes: sizeBytes, sha256: sha256) }
    func valid(maxMiB: Int64, minBytes: Int64 = 1) -> Bool {
      ComponentRelease.hex(sha256) && (minBytes...maxMiB * 1024 * 1024).contains(sizeBytes)
    }
  }

  struct Browser: Codable {
    let assetName, receiptSha256: String
    let archive: Asset
  }

  struct Artifact: Codable {
    let target, assetName: String
    let executable: Asset
    let browserRuntime: Browser
  }

  struct Engine: Codable {
    let version, sourceRevision: String
    let manifest, browserHost: Asset
    let artifacts: [Artifact]
  }

  struct Lotus: Codable {
    let version, sourceRevision, manifestSha256, resourcesSha256: String
    let tarball: Asset
  }

  private struct Pair: Codable {
    let bamboo: Engine
    let lotus: Lotus
  }

  private struct Previous: Codable {
    let bambooManifestSha256, lotusManifestSha256: String
  }

  private struct Changes: Codable {
    let bamboo, lotus: [String]
  }

  private struct Active: Codable {
    let sequence: UInt64
    let bootstrap: Bool
    let producerRelease: Bool?
    let bamboo: Engine
    let lotus: Lotus
    var accepts: [Previous]
    var changes: Changes
  }

  let mac: Artifact
  let lotus: Lotus
  let fingerprint: String
  let journal: Data

  static func hex(_ value: String, count: Int = 64) -> Bool {
    value.utf8.count == count
      && value.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
  }

  // The typed round-trip rejects extra keys, wrong types and fields that
  // would otherwise disappear between Swift inspection and serde startup.
  static func decode<T: Codable>(_ data: Data) throws -> T {
    guard let value = try? JSONDecoder().decode(T.self, from: data),
      try ProfileFiles.encode(value) == canonical(ProfileFiles.object(data))
    else { throw HandoffError.version }
    return value
  }

  private static func canonical(_ object: Object) throws -> Data {
    try JSONSerialization.data(
      withJSONObject: object, options: [.sortedKeys, .withoutEscapingSlashes])
  }

  init(_ kernel: URL) throws {
    guard Self.hex(Sidecar.handoffPair) else { throw HandoffError.version }
    let state = try ProfileFiles.object(
      ProfileFiles.read(kernel.appendingPathComponent("state.json")))
    let source = try ProfileFiles.object(
      ProfileFiles.read(
        kernel.appendingPathComponent("components-v1.json"), maxBytes: 2 * 1024 * 1024))
    let journalKeys: Set<String> = [
      "active", "queued", "trial", "history", "source", "lastCheck", "remindAfter",
      "previousLotus", "suppressedLotus", "rolledBackLotus",
    ]
    guard journalKeys.isSuperset(of: source.keys),
      state["started_version"] as? String == Sidecar.version,
      state["pending"] == nil || state["pending"] is NSNull,
      source["queued"] is NSNull, source["trial"] is NSNull,
      source["history"] is [Object], let value = source["active"] as? Object
    else { throw HandoffError.version }
    let raw = try Self.canonical(value)
    var active: Active = try Self.decode(raw)
    let pair = Pair(bamboo: active.bamboo, lotus: active.lotus)
    let native = pair.bamboo.artifacts.filter { $0.target == Self.target }
    guard ProfileFiles.digest(try ProfileFiles.encode(pair)) == Sidecar.handoffPair,
      active.sequence > 0, active.sequence < UInt64.max - 2,
      active.accepts.count <= 64,
      active.accepts.allSatisfy({
        Self.hex($0.bambooManifestSha256) && Self.hex($0.lotusManifestSha256)
      }),
      [active.changes.bamboo, active.changes.lotus].allSatisfy({
        $0.count <= 64 && $0.allSatisfy { (1...2048).contains($0.utf8.count) }
      }),
      pair.bamboo.version == Sidecar.version, native.count == 1,
      Self.hex(pair.bamboo.sourceRevision, count: 40),
      Self.hex(pair.lotus.sourceRevision, count: 40),
      pair.bamboo.manifest.valid(maxMiB: 1), pair.bamboo.browserHost.valid(maxMiB: 8),
      let mac = native.first, mac.assetName == "bamboo-\(Self.target)",
      mac.executable.valid(maxMiB: 1024, minBytes: 65536),
      mac.executable.sha256 == Sidecar.inputSha256,
      mac.browserRuntime.assetName == "bamboo-browser-runtime-v1-\(Self.target).tar.gz",
      mac.browserRuntime.archive.valid(maxMiB: 768), Self.hex(mac.browserRuntime.receiptSha256),
      Self.hex(pair.lotus.manifestSha256), Self.hex(pair.lotus.resourcesSha256),
      pair.lotus.tarball.valid(maxMiB: 32)
    else { throw HandoffError.version }
    self.mac = mac
    lotus = pair.lotus
    fingerprint = ProfileFiles.digest(raw)
    active.accepts = []
    active.changes = Changes(bamboo: [], lotus: [])
    journal = try Self.canonical([
      "active": ProfileFiles.object(ProfileFiles.encode(active)),
      "trial": NSNull(), "queued": NSNull(), "history": [],
    ])
  }
}
