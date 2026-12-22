import Darwin
import Foundation

typealias Object = [String: Any]
enum Fault: String, Error {
  case unverifiable = "download_unverifiable"
  case tooLarge = "download_too_large"
  case downloadTimeout = "download_timeout"
  case invalid = "invalid_request"
  case lost = "browser_scope_closed"
  case uncertain = "browser_outcome_unconfirmed"
  case unsupported = "unsupported_action"
  case stale = "stale_epoch"
  case staleDialog = "stale_dialog"
  case dialog = "dialog_pending"
  case unavailable = "browser_unavailable"
  case busy = "browser_busy"
  case invalidURL = "invalid_url"
  case conflict = "browser_profile_mode_conflict"
  case ambiguous = "ambiguous_target"
  case missing = "target_not_found"
  case failed = "browser_error"
}

func identifier() -> String {
  String(UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased().prefix(24))
}

func now() -> Double { ProcessInfo.processInfo.systemUptime }

func json(_ obj: Object) throws -> Data {
  try JSONSerialization.data(withJSONObject: obj, options: [.withoutEscapingSlashes])
}

func parse(_ data: Data) throws -> Object {
  guard let dict = try JSONSerialization.jsonObject(with: data) as? Object else {
    throw Fault.invalid
  }
  return dict
}

func handle(_ raw: Any?) throws -> String {
  guard let id = raw as? String, id.utf8.count == 24,
    id.utf8.allSatisfy({
      (48...57).contains($0) || (97...102).contains($0)
    })
  else { throw Fault.invalid }
  return id
}

func writeFully(_ fd: Int32, _ data: Data) throws {
  try data.withUnsafeBytes { bytes in
    guard let ptr = bytes.baseAddress else { return }
    var offset = 0
    while offset < bytes.count {
      let length = Darwin.write(fd, ptr.advanced(by: offset), bytes.count - offset)
      if length == -1 && errno == EINTR { continue }
      guard length > 0 else { throw Fault.unavailable }
      offset += length
    }
  }
}

func reply(_ obj: Object, to fd: Int32 = STDOUT_FILENO) throws {
  var data = try json(obj)
  guard data.count <= 4 * 1024 * 1024 else { throw Fault.failed }
  data.append(10)
  try writeFully(fd, data)
}

// Each reader owns its FD. A short read is not a message boundary.
final class PacketReader {
  let fd: Int32
  private var buffer = Data()
  var pending: Bool { !buffer.isEmpty }
  private let maximum: Int
  private let separator: UInt8
  private var scratch = [UInt8](repeating: 0, count: 64 * 1024)
  init(_ fd: Int32, separator: UInt8 = 10, maximum: Int = 4 * 1024 * 1024) {
    self.fd = fd
    self.separator = separator
    self.maximum = maximum
  }
  func read(until deadline: Double? = nil) throws -> Data? {
    var offset = buffer.startIndex
    while true {
      if let end = buffer[offset...].firstIndex(of: separator) {
        guard end - buffer.startIndex <= maximum else { throw Fault.invalid }
        let result = Data(buffer[..<end])
        buffer.removeSubrange(...end)
        return result
      }
      guard buffer.count <= maximum else { throw Fault.invalid }
      if let deadline {
        var event = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
        let ms = Int32(max(0, (deadline - now()) * 1000))
        let ready = poll(&event, 1, ms)
        if ready < 0 && errno == EINTR { continue }
        guard ready > 0 else { throw Fault.busy }
      }
      let n = Darwin.read(fd, &scratch, scratch.count)
      if n == 0 && buffer.isEmpty { return nil }
      if n < 0 && errno == EINTR { continue }
      guard n > 0 else { throw Fault.unavailable }
      offset = buffer.endIndex
      buffer.append(contentsOf: scratch.prefix(n))
    }
  }
}

func directory(_ path: String, device: dev_t? = nil) throws -> stat {
  var st = stat()
  guard path.first == "/", lstat(path, &st) == 0, st.st_uid == geteuid(),
    st.st_mode & S_IFMT == S_IFDIR, st.st_mode & 0o777 == 0o700,
    device == nil || device == st.st_dev,
    let resolved = realpath(path, nil)
  else { throw Fault.unavailable }
  defer { free(resolved) }
  guard String(cString: resolved) == path else { throw Fault.unavailable }
  return st
}

struct Grant {
  let control: String
  let generation: String
  let profile: String
  let executable: String
  let extensions: String
  let address: String
  let token: String
  private static let prefix = "BAMBOO_BROWSER_LAUNCH_V1 "

  // The server owns the APFS and backing-image checks. Recheck the mounted
  // identity and the grant in this process before starting any profile writer.
  static func accept(
    _ reader: PacketReader, preflight: (String, String, String, String) throws -> Void
  ) throws -> Grant {
    let env = ProcessInfo.processInfo.environment
    guard getpgrp() == getpid(), CommandLine.arguments.count == 1,
      env["BAMBOO_BROWSER_HOST_PROTOCOL"] == "2",
      let attempt = env["BAMBOO_BROWSER_LAUNCH_ATTEMPT"], UUID(uuidString: attempt) != nil,
      let control = env["BAMBOO_BROWSER_PROFILE_CONTROL_DIR"],
      let root = env["BAMBOO_BROWSER_STORAGE_DATA_ROOT"],
      let volume = env["BAMBOO_BROWSER_STORAGE_VOLUME_UUID"],
      let scratch = env["TMPDIR"], let profile = env["BAMBOO_BROWSER_PROFILE_DIR"],
      let executable = env["BAMBOO_BROWSER_EXECUTABLE"], executable.hasPrefix("/"),
      let extensions = env["BAMBOO_NATIVE_EXTENSIONS"],
      let socket = env["BAMBOO_NATIVE_BROWSER_SOCKET"],
      let token = env["BAMBOO_NATIVE_BROWSER_TOKEN"], BrowserPolicy.isDigest(token)
    else { throw Fault.unavailable }
    let mounted = root + "/browser-storage-v1/mounted"
    let ctrl = try directory(control)
    let identity = try directory(mounted)
    let mount = URL(fileURLWithPath: mounted)
    let observed = try mount.resourceValues(forKeys: [.volumeUUIDStringKey]).volumeUUIDString
    guard UUID(uuidString: volume) != nil, observed?.lowercased() == volume.lowercased(),
      identity.st_dev != ctrl.st_dev,
      URL(fileURLWithPath: control).deletingLastPathComponent().deletingLastPathComponent().path
        == root,
      profile == mounted + "/profiles/" + URL(fileURLWithPath: control).lastPathComponent,
      URL(fileURLWithPath: scratch).deletingLastPathComponent().path == mounted + "/tmp",
      env["BAMBOO_BROWSER_DOWNLOAD_ROOT"] == scratch,
      env["HOME"] == mounted + "/home"
    else { throw Fault.unavailable }
    for path in [
      profile, scratch, mounted + "/home", mounted + "/cache", mounted + "/data",
      mounted + "/config",
    ] {
      _ = try directory(path, device: identity.st_dev)
    }
    // Sending ready permits Bamboo to persist the active-writer marker.
    // Recoverable credential errors must terminate before that transition.
    try preflight(socket, token, mounted + "/home", profile)
    try writeFully(
      1,
      Data(prefix.utf8)
        + json(["kind": "bamboo_browser_launch_ready", "version": 1, "attempt_id": attempt])
        + Data([10]))
    guard let line = try reader.read(until: now() + 15), line.starts(with: prefix.utf8) else {
      throw Fault.invalid
    }
    let permission = try parse(Data(line.dropFirst(prefix.utf8.count)))
    guard permission["kind"] as? String == "bamboo_browser_launch_grant",
      permission["version"] as? Int == 1, permission["attempt_id"] as? String == attempt,
      let generation = permission["launch_generation"] as? String,
      UUID(uuidString: generation) != nil
    else { throw Fault.invalid }
    let grant = Grant(
      control: control, generation: generation, profile: profile, executable: executable,
      extensions: extensions, address: socket, token: token)
    try grant.checkMarker()
    return grant
  }

  func checkMarker(closing: Bool = false) throws {
    let marker = control + "/.bamboo-profile-launch-active-v1"
    let fd = open(marker, (closing ? O_RDWR : O_RDONLY) | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK)
    guard fd >= 0 else { throw Fault.unavailable }
    defer { close(fd) }
    var meta = stat()
    let expected = Data("BAMBOO_BROWSER_LAUNCH_V1\n\(generation)\n".utf8)
    var bytes = [UInt8](repeating: 0, count: expected.count)
    guard fstat(fd, &meta) == 0, meta.st_uid == geteuid(), meta.st_nlink == 1,
      meta.st_mode & S_IFMT == S_IFREG, meta.st_mode & 0o777 == 0o600,
      meta.st_size == expected.count,
      Darwin.read(fd, &bytes, bytes.count) == bytes.count, Data(bytes) == expected
    else { throw Fault.unavailable }
    if closing {
      try writeFully(fd, Data("BAMBOO_BROWSER_CLOSED_V1\n\(getpid())\n".utf8))
      guard fsync(fd) == 0 else { throw Fault.unavailable }
    }
  }
}
