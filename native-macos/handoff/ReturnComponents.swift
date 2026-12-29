import Foundation

// Keep the working profile and the source independent. Never bootstrap the
// returned profile from a catalog that might precede its recorded floor.
struct ReturnComponents {
  private let source: URL
  private let engineSlot, lotusSlot, browserSource, browserSlot: String
  private let engine, lotus, browser: ComponentFiles
  private let journal, publishedReceipt: Data
  let fingerprint: String
  let bytes: Int64

  init(_ profile: URL) throws {
    let kernel = profile.appendingPathComponent(".bodhi-kernel")
    source = kernel
    let release = try ComponentRelease(kernel)
    journal = release.journal

    engineSlot = "bamboo-\(Sidecar.inputSha256)"
    let binaryFolder = kernel.appendingPathComponent(engineSlot)
    engine = try ComponentFiles(binaryFolder)
    guard engine.files == ["bamboo": release.mac.executable.stamp] else {
      throw HandoffError.version
    }
    try ComponentFiles.requireExecutable(binaryFolder.appendingPathComponent("bamboo"))

    lotusSlot = "lotus-npm-\(release.lotus.tarball.sha256)"
    let package = kernel.appendingPathComponent(lotusSlot)
    guard try ProfileFiles.entries(package) == ["dist"] else { throw HandoffError.unsafe }
    let dist = package.appendingPathComponent("dist")
    lotus = try ComponentFiles(dist)
    try lotus.verifyLotus(release.lotus, dist: dist)

    let runtime = release.mac.browserRuntime
    browserSlot = "browser-\(runtime.archive.sha256)"
    let direct = kernel.appendingPathComponent(browserSlot)
    let cached = try ProfileFiles.exists(direct)
    let receipt =
      cached
      ? direct.appendingPathComponent("receipt.json")
      : kernel.appendingPathComponent("browser-receipt-\(runtime.receiptSha256).json")
    publishedReceipt = try Self.readReceipt(receipt)
    guard ProfileFiles.digest(publishedReceipt) == runtime.receiptSha256 else {
      throw HandoffError.version
    }
    let identity = try ProfileFiles.object(publishedReceipt)
    guard identity["schemaVersion"] as? Int == 1,
      identity["target"] as? String == ComponentRelease.target,
      let expected = identity["filesSha256"] as? String, ComponentRelease.hex(expected)
    else { throw HandoffError.version }
    if cached {
      browserSource = browserSlot
    } else {
      browserSource = try Self.reusedSlot(kernel, matching: expected)
    }
    let root = kernel.appendingPathComponent(browserSource)
    browser = try ComponentFiles(root, skipping: "receipt.json")
    try browser.verifyBrowser(identity, root: root)

    let fields = [release.fingerprint, browserSource, runtime.receiptSha256]
    fingerprint = ProfileFiles.digest(Data(fields.joined(separator: "\n").utf8))
    bytes =
      engine.bytes + lotus.bytes + browser.bytes + Int64(journal.count + publishedReceipt.count)
  }

  private static func readReceipt(_ url: URL) throws -> Data {
    try ProfileFiles.read(url, maxBytes: 64 * 1024)
  }

  // Tauri may keep an earlier runtime when the new published receipt names
  // identical files. The old receipt only locates a candidate. It cannot
  // authorize bytes and is never included in the returned profile.
  private static func reusedSlot(_ kernel: URL, matching expected: String) throws -> String {
    for name in try ProfileFiles.entries(kernel)
    where name.hasPrefix("browser-") && ComponentRelease.hex(String(name.dropFirst(8))) {
      let root = kernel.appendingPathComponent(name)
      _ = try ProfileFiles.openOwned(root, directory: true)
      let receipt = try ProfileFiles.object(
        readReceipt(root.appendingPathComponent("receipt.json")))
      if receipt["schemaVersion"] as? Int == 1,
        receipt["target"] as? String == ComponentRelease.target,
        receipt["filesSha256"] as? String == expected
      {
        return name
      }
    }
    throw HandoffError.version
  }

  func verifyStaged(_ profile: URL) throws {
    let verified = try Self(profile)
    let installed = profile.appendingPathComponent(".bodhi-kernel/components-v1.json")
    guard verified.browserSource == browserSlot, verified.bytes == bytes,
      try ProfileFiles.read(installed) == journal
    else { throw HandoffError.conflict }
  }

  func stage(in kernel: URL) throws {
    let binaryFolder = kernel.appendingPathComponent(engineSlot)
    let package = kernel.appendingPathComponent(lotusSlot)
    let dist = package.appendingPathComponent("dist")
    let runtime = kernel.appendingPathComponent(browserSlot)
    for dir in [binaryFolder, package, dist, runtime] { try ProfileFiles.createDirectory(dir) }
    try ProfileFiles.copy(
      engine.files, from: source.appendingPathComponent(engineSlot), to: binaryFolder,
      snapshot: false, executables: ["bamboo"])
    try ProfileFiles.copy(
      lotus.files, from: source.appendingPathComponent("\(lotusSlot)/dist"), to: dist,
      snapshot: false)
    try ProfileFiles.sync(package)
    try ProfileFiles.copy(
      browser.files, from: source.appendingPathComponent(browserSource), to: runtime,
      snapshot: false, executables: ComponentFiles.browserTools)
    // Publish the exact current receipt directly in the correct archive slot.
    // No separate fallback, prior download journal or user settings are needed.
    try ProfileFiles.write(publishedReceipt, to: runtime.appendingPathComponent("receipt.json"))
    try ProfileFiles.sync(runtime)
    try ProfileFiles.write(journal, to: kernel.appendingPathComponent("components-v1.json"))
    try ProfileFiles.write(
      ProfileFiles.encode(["started_version": Sidecar.version]),
      to: kernel.appendingPathComponent("state.json"))
  }
}
