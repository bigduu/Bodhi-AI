import Darwin
import Foundation

private struct HandoffReceipt: Codable {
  let v: Int
  let direction, version, engine, origin, destination, history, manifest: String
  let components, releasePin: String?
}

private struct Inspection {
  let direction, origin, workspace: String
  let history: PortableHistory
  let components: ReturnComponents
  let fingerprint: String

  init(_ direction: String, _ source: URL, _ work: URL, _ components: ReturnComponents) throws {
    self.components = components
    self.direction = direction
    origin = try ProfileFiles.identity(source)
    workspace = try ProfileFiles.identity(work)
    history = try PortableHistory(source)
    fingerprint = try history.fingerprint()
  }

  // A short-lived comparison value, never an authentication credential. A
  // different profile, destination, direction or excluded item invalidates it.
  func token(_ issued: UInt64) -> String {
    let timestamp = String(format: "%016llx", issued)
    let fields = [
      "handoff-v1", timestamp, direction, origin, workspace,
      Sidecar.version, Sidecar.inputSha256, fingerprint, components.fingerprint,
    ]
    return timestamp + ProfileFiles.digest(Data(fields.joined(separator: "\n").utf8)).prefix(48)
  }

  func preview(now: UInt64) -> Object {
    var reply: Object = [
      "v": 1, "state": "preview", "direction": direction, "version": Sidecar.version,
      "sessions": history.sessions, "projects": history.projects,
      "attachments": history.attachments,
      "componentBytes": direction == "return" ? components.bytes : 0,
      "bytes": history.bytes, "excludedSessions": history.excludedSessions,
      "excludedProjects": history.excludedProjects,
      "excludedAttachments": history.excludedAttachments,
      "token": token(now),
    ]
    if history.sideChats + history.excludedSideChats > 0 {
      reply["sideChats"] = history.sideChats
      reply["excludedSideChats"] = history.excludedSideChats
    }
    return reply
  }

  func confirm(_ args: [String], now: UInt64) throws {
    guard args.count >= 3, args[1].utf8.count == 64,
      let issued = UInt64(args[1].prefix(16), radix: 16),
      issued <= now, now - issued <= 600, token(issued) == args[1],
      args == [direction, args[1], "drafts-saved"] + (history.partial ? ["accept-partial"] : [])
    else { throw HandoffError.conflict }
  }
}

struct ProfileHandoff {
  struct Writer {
    let desktop: FileHandle
    let sourceDatabase: FileHandle?
  }

  let work: URL
  private var native: URL { work.appendingPathComponent("Bamboo", isDirectory: true) }
  private var returned: URL { work.appendingPathComponent("BodhiReturn", isDirectory: true) }
  private let writer = ".bodhi-kernel/writer.lock"
  private let record = ".bodhi-kernel/handoff-v1"

  // Foundation's standardizedFileURL may re-introduce /tmp and /var symlinks.
  private func physicalDirectory(_ path: String) throws -> URL {
    guard let physical = realpath(path, nil) else { throw HandoffError.unsafe }
    defer { free(physical) }
    return URL(fileURLWithPath: String(cString: physical), isDirectory: true)
  }

  private func original() throws -> URL {
    // Never take a path from the process API, a receipt, or a WebView.
    let home = try physicalDirectory(
      ProcessInfo.processInfo.environment["HOME"] ?? NSHomeDirectory())
    guard
      home.appendingPathComponent("Library/Application Support/com.bamboo.desktop").path
        == work.path
    else { throw HandoffError.unsafe }
    let path = home.appendingPathComponent(".bamboo", isDirectory: true)
    _ = try ProfileFiles.openOwned(path, directory: true)
    _ = try ProfileFiles.openOwned(path.appendingPathComponent(".bodhi-kernel"), directory: true)
    return path
  }

  private func receipt(_ profile: URL, _ direction: String) throws -> HandoffReceipt {
    let path = profile.appendingPathComponent(record)
    let data = try ProfileFiles.read(path.appendingPathComponent("receipt.json"), maxBytes: 4096)
    guard let value = try? JSONDecoder().decode(HandoffReceipt.self, from: data),
      value.v == 1, value.direction == direction,
      value.destination == (try ProfileFiles.identity(profile))
    else { throw HandoffError.conflict }
    return value
  }

  // No source access here. A pre-existing, unrecognized tree is never a new profile.
  func status() throws -> Object {
    let hasReturn = try ProfileFiles.exists(returned)
    if try !ProfileFiles.exists(native) {
      guard !hasReturn else { throw HandoffError.conflict }
      return ["v": 1, "state": "empty"]
    }
    let id = try ProfileFiles.identity(native)
    _ = try ProfileFiles.openOwned(native.appendingPathComponent(".bodhi-kernel"), directory: true)
    let lock = try ProfileFiles.openOwned(native.appendingPathComponent(writer), lease: true)
    var state = "local"
    if try ProfileFiles.exists(native.appendingPathComponent(record)) {
      _ = try receipt(native, "import")
      state = "imported"
    } else {
      var info = stat()
      guard fstat(lock.fileDescriptor, &info) == 0, info.st_nlink == 1 else {
        throw HandoffError.unsafe
      }
    }
    if hasReturn {
      guard state == "imported", try receipt(returned, "return").origin == id else {
        throw HandoffError.conflict
      }
      state = "returned"
    }
    return ["v": 1, "state": state, "profileId": id]
  }

  // Serialize selection against import/return. Older front ends supply no
  // selection. New clients must bind their decision before the engine spawns.
  func admitServe(_ selection: String?) throws -> Writer {
    let admission = try ProfileFiles.claim(work, directory: true)
    defer { withExtendedLifetime(admission) {} }
    let current = try status()
    if current["state"] as? String == "empty" {
      guard selection == nil || selection == "new" else { throw HandoffError.conflict }
      try publishDirectory(to: native) { stage in
        let kernel = stage.appendingPathComponent(".bodhi-kernel")
        try ProfileFiles.createDirectory(kernel)
        try ProfileFiles.write(Data(), to: stage.appendingPathComponent(writer))
        try ProfileFiles.sync(kernel)
      }
    } else if let expected = selection, current["profileId"] as? String != expected {
      throw HandoffError.conflict
    }
    // The empty coordination lock is the only shared inode. The engine
    // inherits it read-only as stdin and retains it even on host death.
    let lease = try ProfileFiles.claim(native.appendingPathComponent(writer))
    let actual = try status()
    if selection == "new" {
      guard actual["state"] as? String == "local" else { throw HandoffError.conflict }
    } else if let expected = selection, actual["profileId"] as? String != expected {
      throw HandoffError.conflict
    }
    if actual["state"] as? String == "local" { return Writer(desktop: lease, sourceDatabase: nil) }
    guard actual["state"] as? String == "imported" else { throw HandoffError.conflict }
    let item = try receipt(native, "import")
    guard item.version == Sidecar.version, item.engine == Sidecar.inputSha256 else {
      throw HandoffError.version
    }
    guard item.releasePin == nil || item.releasePin == Sidecar.handoffPair else {
      throw HandoffError.version
    }
    let original = try original()
    guard item.origin == (try ProfileFiles.identity(original)),
      try sameWriter(original, native)
    else { throw HandoffError.conflict }
    // The standalone engine takes this shared lifetime lease even without
    // a desktop supervisor. Keep it excluded while trying the imported copy.
    let database = try ProfileFiles.claim(
      original.appendingPathComponent(".sessions-index-database.lock"))
    return Writer(desktop: lease, sourceDatabase: database)
  }

  private func sameWriter(_ a: URL, _ b: URL) throws -> Bool {
    try ProfileFiles.identity(a.appendingPathComponent(writer), directory: false)
      == ProfileFiles.identity(b.appendingPathComponent(writer), directory: false)
  }

  private func claimStore(_ profile: URL) throws -> [FileHandle] {
    // The database lifetime lease also covers a separately started local Bamboo.
    var paths = [
      ".sessions-index-database.lock", ".session-lifecycle.lock",
      ".runtime-task-transactions.lock", ".sessions-index.lock", "projects/.index.lock",
    ]
    let registry = "projects/.registry.lock"
    if try ProfileFiles.exists(profile.appendingPathComponent(registry)) { paths.append(registry) }
    let leases = try paths.map { try ProfileFiles.claim(profile.appendingPathComponent($0)) }
    // The database and lifecycle locks above exclude new admissions. A side
    // turn may still own its separate run lease before its first durable write.
    try checkSideLeases(profile)
    return leases
  }

  // The lease directory is independent of transcripts. Empty files remain
  // after completion, so test the lock and release it immediately.
  private func checkSideLeases(_ profile: URL) throws {
    let directory = profile.appendingPathComponent("side-chat-locks")
    let names = try ProfileFiles.entries(directory, optional: true)
    for name in names {
      guard ComponentRelease.hex(name) else { throw HandoffError.unsafe }
      _ = try ProfileFiles.claim(directory.appendingPathComponent(name), singleLink: true)
    }
    guard try ProfileFiles.entries(directory, optional: true) == names else {
      throw HandoffError.busy
    }
  }

  private func boundImport() throws -> HandoffReceipt {
    let item = try receipt(native, "import")
    guard item.version == Sidecar.version, item.engine == Sidecar.inputSha256,
      ComponentRelease.hex(Sidecar.handoffPair), item.releasePin == Sidecar.handoffPair
    else {
      throw HandoffError.version
    }
    return item
  }

  // Serialize with profile publication, leaving both the writer and database
  // leases with the running service. This snapshot cannot bar a later turn.
  private func checkReturn(_ expected: String) throws -> Object {
    let admission = try ProfileFiles.claim(work, directory: true)
    defer { withExtendedLifetime(admission) {} }
    let current = try status()
    guard current["state"] as? String == "imported",
      current["profileId"] as? String == expected,
      try boundImport().destination == expected
    else { throw HandoffError.conflict }
    try checkSideLeases(native)
    guard try ProfileFiles.identity(native) == expected else { throw HandoffError.conflict }
    return ["v": 1, "state": "idle", "profileId": expected]
  }

  private func verifyImport(_ original: URL, _ components: ReturnComponents) throws {
    let item = try boundImport()
    guard item.components == components.fingerprint else { throw HandoffError.conflict }
    let first = try Inspection("import", original, work, components)
    let folder = native.appendingPathComponent(record)
    let manifest = try ProfileFiles.read(folder.appendingPathComponent("manifest.json"))
    guard first.origin == item.origin, first.fingerprint == item.history,
      ProfileFiles.digest(manifest) == item.manifest,
      manifest == (try ProfileFiles.encode(first.history.files))
    else { throw HandoffError.conflict }
    for (path, stamp) in first.history.files {
      guard try ProfileFiles.stream(folder.appendingPathComponent("snapshot/\(path)")) == stamp
      else {
        throw HandoffError.conflict
      }
    }
  }

  private func publishDirectory(to target: URL, prepare: (URL) throws -> Void) throws {
    let stage = work.appendingPathComponent(".handoff-\(UUID().uuidString)", isDirectory: true)
    try ProfileFiles.createDirectory(stage)
    var published = false
    defer { if !published { try? FileManager.default.removeItem(at: stage) } }
    try prepare(stage)
    try ProfileFiles.sync(stage)
    guard renamex_np(stage.path, target.path, UInt32(RENAME_EXCL)) == 0 else {
      throw errno == EEXIST ? HandoffError.conflict : HandoffError.io
    }
    published = true
    try ProfileFiles.sync(work)
  }

  private func stageCopy(_ plan: Inspection, from source: URL, to stage: URL, original: URL) throws
  {
    let kernel = stage.appendingPathComponent(".bodhi-kernel")
    let folder = stage.appendingPathComponent(record)
    let snapshot = folder.appendingPathComponent("snapshot")
    for dir in [kernel, folder, snapshot] { try ProfileFiles.createDirectory(dir) }
    let files = plan.history.files
    try ProfileFiles.copy(files, from: source, to: snapshot, snapshot: true)
    try ProfileFiles.copy(files, from: snapshot, to: stage, snapshot: false)
    let manifest = try ProfileFiles.encode(files)
    let item = HandoffReceipt(
      v: 1, direction: plan.direction, version: Sidecar.version,
      engine: Sidecar.inputSha256, origin: plan.origin,
      destination: try ProfileFiles.identity(stage),
      history: plan.fingerprint, manifest: ProfileFiles.digest(manifest),
      components: plan.components.fingerprint, releasePin: Sidecar.handoffPair)
    try ProfileFiles.write(
      manifest, to: folder.appendingPathComponent("manifest.json"), readOnly: true)
    try ProfileFiles.write(
      ProfileFiles.encode(item), to: folder.appendingPathComponent("receipt.json"), readOnly: true)
    try ProfileFiles.sync(folder)

    // With no sessions.json, Bamboo initializes an empty database. Request its
    // normal canonical scan instead. Never transplant SQLite, WAL or lock state.
    let rebuild =
      #"{"version":5,"updated_at":"1970-01-01T00:00:00Z","sessions":{},"rebuild_in_progress":true}"#
    try ProfileFiles.write(Data(rebuild.utf8), to: stage.appendingPathComponent("sessions.json"))
    if plan.direction == "return" {
      try plan.components.stage(in: kernel)
      try plan.components.verifyStaged(stage)
      try verifyImport(original, plan.components)
    }
    guard try ReturnComponents(original).fingerprint == plan.components.fingerprint,
      try PortableHistory(source).fingerprint() == plan.fingerprint,
      try ProfileFiles.identity(source) == plan.origin
    else { throw HandoffError.conflict }
    guard
      link(original.appendingPathComponent(writer).path, stage.appendingPathComponent(writer).path)
        == 0,
      try sameWriter(original, stage)
    else { throw HandoffError.unsafe }
    try ProfileFiles.sync(kernel)
  }

  private func run(_ args: [String]) throws -> Object {
    if args == ["status"] { return try status() }
    if args.count == 2, args[0] == "check-return" { return try checkReturn(args[1]) }
    let inspecting = args == ["inspect"] || args == ["inspect-return"]
    let back = args.first == "inspect-return" || args.first == "return"
    guard inspecting || args.first == "import" || args.first == "return" else {
      throw HandoffError.unsupported
    }
    let claim = try ProfileFiles.claim(work, directory: true)
    var leases = [claim]
    defer { withExtendedLifetime(leases) {} }
    guard try status()["state"] as? String == (back ? "imported" : "empty") else {
      throw HandoffError.conflict
    }
    // A local-only assembly cannot inspect a user's source profile.
    guard ComponentRelease.hex(Sidecar.handoffPair) else { throw HandoffError.version }
    let executable = URL(fileURLWithPath: CommandLine.arguments[0])
    let bundled = try physicalDirectory(executable.deletingLastPathComponent().path)
      .appendingPathComponent("bamboo")
    guard try ProfileFiles.stream(bundled, bundled: true).sha256 == Sidecar.sha256 else {
      throw HandoffError.version
    }
    let original = try original()
    leases.append(try ProfileFiles.claim(original.appendingPathComponent(writer)))
    leases.append(
      try ProfileFiles.claim(original.appendingPathComponent(".bodhi-kernel/update.lock")))
    leases += try claimStore(original)
    let components = try ReturnComponents(original)
    if back {
      guard try sameWriter(original, native) else { throw HandoffError.conflict }
      leases += try claimStore(native)
      try verifyImport(original, components)
    }
    let source = back ? native : original
    let plan = try Inspection(back ? "return" : "import", source, work, components)
    let now = UInt64(Date().timeIntervalSince1970)
    if inspecting { return plan.preview(now: now) }
    try plan.confirm(args, now: now)
    try publishDirectory(to: back ? returned : native) {
      try stageCopy(plan, from: source, to: $0, original: original)
    }
    return try status()
  }

  func command(_ args: [String]) -> Never {
    let reply: Object
    let code: Int32
    do {
      reply = try run(args)
      code = 0
    } catch {
      let reason = error as? HandoffError ?? .io
      reply = ["v": 1, "error": reason.rawValue]
      code = reason == .busy ? 75 : 65
    }
    if var data = try? JSONSerialization.data(withJSONObject: reply, options: [.sortedKeys]) {
      data.append(10)
      try? FileHandle.standardOutput.write(contentsOf: data)
    }
    exit(code)
  }
}
