import Darwin
import Foundation

struct ToolRequest {
  enum Action: String {
    case list, copy, install, remove, importCookies = "import"

    var requiresConsent: Bool { self != .list && self != .copy }
  }
  let action: Action
  let address: String
  let language: String
  let url: String
  let origin: String
  let extensionID: String?
  private let context: BrowserPolicy.Object

  init(_ bytes: Data) throws {
    let input = try BrowserPolicy.object(BrowserPolicy.json(bytes), only: [
      "action", "token", "socket", "session_id", "active_tab_id", "page_epoch", "url", "extension_id", "locale",
    ])
    guard let name = input["action"] as? String, let action = Action(rawValue: name),
      let address = input["socket"] as? String, address.hasPrefix("/tmp/bamboo-"), address.hasSuffix("/browser.sock"),
      BrowserPolicy.hex(String(address.dropFirst("/tmp/bamboo-".count).dropLast("/browser.sock".count)), count: 32),
      let token = input["token"] as? String, BrowserPolicy.isDigest(token),
      let session = input["session_id"] as? String, (1...256).contains(session.utf8.count),
      session.rangeOfCharacter(from: .controlCharacters) == nil,
      let tab = input["active_tab_id"] as? String, BrowserPolicy.hex(tab, count: 24),
      let epoch = BrowserPolicy.unsigned(input["page_epoch"]), (1...9_007_199_254_740_991).contains(epoch),
      let url = input["url"] as? String,
      let language = (input["locale"] ?? "en-US") as? String,
      ["zh-CN", "en-US", "zh-TW", "ja-JP", "fr-FR", "hi-IN"].contains(language)
    else { throw BrowserToolError.invalid }
    if action == .remove {
      guard let id = input["extension_id"] as? String, BrowserPolicy.isDigest(id) else {
        throw BrowserToolError.invalid
      }
      extensionID = id
    } else {
      guard input["extension_id"] == nil else { throw BrowserToolError.invalid }
      extensionID = nil
    }
    self.action = action
    self.language = language
    self.address = address
    self.url = url
    self.origin = try action == .copy ? BrowserPolicy.selectionSite(url) : BrowserPolicy.site(url)
    context = [
      "token": token, "session_id": session, "active_tab_id": tab, "page_epoch": epoch, "url": url,
    ]
  }

  func message(
    _ action: Action, id: String? = nil, cookies: [BrowserPolicy.Object]? = nil
  ) -> BrowserPolicy.Object {
    var values = context
    values["action"] = action.rawValue
    values["extension_id"] = id
    values["cookies"] = cookies
    return values
  }
}

func readToolLine(_ fd: Int32) throws -> Data {
  var bytes = Data()
  var buffer = [UInt8](repeating: 0, count: 4096)
  let deadline = ProcessInfo.processInfo.systemUptime + 20
  while bytes.count <= 64 * 1024 {
    let remaining = Int32((deadline - ProcessInfo.processInfo.systemUptime) * 1000)
    guard remaining > 0 else { throw BrowserToolError.unavailable }
    var watch = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
    let ready = poll(&watch, 1, remaining)
    if ready < 0 && errno == EINTR { continue }
    guard ready > 0 else { throw BrowserToolError.unavailable }
    let n = read(fd, &buffer, buffer.count)
    if n < 0 && errno == EINTR { continue }
    guard n > 0 else { throw BrowserToolError.invalid }
    let slice = buffer.prefix(n)
    if let end = slice.firstIndex(of: 10) {
      guard end == n - 1, bytes.count + end <= 64 * 1024 else { throw BrowserToolError.invalid }
      bytes.append(contentsOf: slice.prefix(end))
      return bytes
    }
    bytes.append(contentsOf: slice)
  }
  throw BrowserToolError.invalid
}

// Lock only the private launch directory, never an arbitrary path supplied by a caller.
// Pin directory and socket identities for the whole interaction, including picker time.
final class HostChannel {
  private let folder: String
  private let directory: Int32
  private let endpoint: String
  private let pinned: stat
  private let client = getppid()

  init(_ request: ToolRequest) throws {
    guard client > 1, getuid() == geteuid() else { throw BrowserToolError.forbidden }
    endpoint = "/private" + request.address
    folder = (endpoint as NSString).deletingLastPathComponent
    let fd = open(folder, O_RDONLY | O_DIRECTORY | O_NOFOLLOW_ANY | O_CLOEXEC)
    guard fd >= 0 else { throw BrowserToolError.unavailable }
    do {
      pinned = try Self.validate(fd, folder, endpoint)
      if request.action.requiresConsent && flock(fd, LOCK_EX | LOCK_NB) != 0 { throw BrowserToolError.busy }
      directory = fd
    } catch {
      close(fd)
      throw error
    }
  }

  deinit { close(directory) }

  private static func validate(_ fd: Int32, _ parent: String, _ socketPath: String) throws -> stat {
    var dir = stat(), current = stat(), node = stat()
    guard fstat(fd, &dir) == 0, dir.st_uid == geteuid(), dir.st_mode & 0o777 == 0o700,
      lstat(parent, &current) == 0, current.st_dev == dir.st_dev, current.st_ino == dir.st_ino,
      lstat(socketPath, &node) == 0, node.st_uid == geteuid(), node.st_nlink == 1,
      node.st_mode & S_IFMT == S_IFSOCK, node.st_mode & 0o077 == 0
    else { throw BrowserToolError.forbidden }
    return node
  }

  private func recheck() throws {
    let current = try Self.validate(directory, folder, endpoint)
    guard getppid() == client, current.st_dev == pinned.st_dev, current.st_ino == pinned.st_ino else {
      throw BrowserToolError.stale
    }
  }

  func send(_ request: BrowserPolicy.Object) throws -> BrowserPolicy.Object {
    try recheck()
    var target = sockaddr_un()
    let path = Array(endpoint.utf8) + [UInt8(0)]
    guard path.count <= MemoryLayout.size(ofValue: target.sun_path) else { throw BrowserToolError.invalid }
    target.sun_family = sa_family_t(AF_UNIX)
    target.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
    withUnsafeMutableBytes(of: &target.sun_path) { buffer in buffer.copyBytes(from: path) }
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    guard fd >= 0 else { throw BrowserToolError.unavailable }
    defer { close(fd) }
    var timeout = timeval(tv_sec: 15, tv_usec: 0)
    guard setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size)) == 0
    else { throw BrowserToolError.unavailable }
    let result = withUnsafePointer(to: &target) { ptr in
      ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) {
        connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
      }
    }
    var uid: uid_t = 0, gid: gid_t = 0
    guard result == 0, getpeereid(fd, &uid, &gid) == 0, uid == geteuid() else {
      throw BrowserToolError.unavailable
    }
    try recheck()
    var bytes = try JSONSerialization.data(withJSONObject: request, options: [.withoutEscapingSlashes])
    guard bytes.count < 4 * 1024 * 1024 else { throw BrowserToolError.invalid }
    bytes.append(10)
    try FileHandle(fileDescriptor: fd, closeOnDealloc: false).write(contentsOf: bytes)
    let response = try BrowserPolicy.json(readToolLine(fd))
    try recheck()
    guard let message = response as? BrowserPolicy.Object else { throw BrowserToolError.failed }
    return message
  }
}
