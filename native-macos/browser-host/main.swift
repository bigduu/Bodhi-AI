import Darwin
import Foundation

final class LocalTools {
  private let socketPath: String
  private let incoming: DispatchSourceRead
  init(_ path: String, _ service: Service, _ commands: DispatchQueue) throws {
    guard path.hasPrefix("/tmp/bamboo-"), path.hasSuffix("/browser.sock"),
      BrowserPolicy.hex(String(path.dropFirst(12).dropLast(13)), count: 32)
    else { throw Fault.invalid }
    socketPath = "/private" + path
    _ = try directory((socketPath as NSString).deletingLastPathComponent)
    var address = sockaddr_un()
    address.sun_family = sa_family_t(AF_UNIX)
    address.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
    let bytes = Array(socketPath.utf8) + [UInt8(0)]
    guard bytes.count <= MemoryLayout.size(ofValue: address.sun_path) else { throw Fault.invalid }
    withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: bytes) }
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    guard fd >= 0 else { throw Fault.unavailable }
    let status = withUnsafePointer(to: &address) { ptr in
      ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) {
        bind(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
      }
    }
    guard status == 0, chmod(socketPath, 0o600) == 0, listen(fd, 4) == 0,
      fcntl(fd, F_SETFL, O_NONBLOCK) == 0
    else {
      close(fd)
      throw Fault.unavailable
    }
    incoming = DispatchSource.makeReadSource(
      fileDescriptor: fd, queue: DispatchQueue(label: "desktop.consent"))
    incoming.setEventHandler {
      let client = accept(fd, nil, nil)
      guard client >= 0 else { return }
      defer { close(client) }
      var uid = uid_t.max
      var gid = gid_t.max
      var timeout = timeval(tv_sec: 2, tv_usec: 0)
      guard getpeereid(client, &uid, &gid) == 0, uid == geteuid(),
        fcntl(client, F_SETFL, 0) == 0,
        setsockopt(client, SOL_SOCKET, SO_SNDTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
          == 0
      else { return }
      do {
        guard let data = try PacketReader(client).read(until: now() + 3),
          let request = try BrowserPolicy.json(data) as? Object
        else { throw Fault.invalid }
        let answer = commands.sync { service.manage(request) }
        try reply(answer, to: client)
      } catch { try? reply(["ok": false, "code": "invalid"], to: client) }
    }
    incoming.setCancelHandler { close(fd) }
    incoming.resume()
  }
  func stop() {
    incoming.cancel()
    unlink(socketPath)
  }
}

func start() throws {
  signal(SIGPIPE, SIG_IGN)
  umask(0o077)
  let input = PacketReader(STDIN_FILENO)
  let grant: Grant
  do {
    var password = Data()
    defer { password.resetBytes(in: 0..<password.count) }
    grant = try Grant.accept(input) { address, token, home, profile in
      // No profile writes before the engine records its writer grant.
      var info = stat()
      let existing = lstat(profile + "/native-v1", &info) == 0
      guard existing || errno == ENOENT else { throw Fault.unavailable }
      let hasDatabase = lstat(home + "/Library/Keychains/login.keychain-db", &info) == 0
      guard hasDatabase || (!existing && errno == ENOENT) else { throw Fault.unavailable }
      password = try VaultClient.load(browserSocket: address, token: token)
      if hasDatabase {
        try ProfileVault.prepare(home: home, password: password, allowCreation: false)
      }
    }
    guard let home = ProcessInfo.processInfo.environment["HOME"] else { throw Fault.unavailable }
    try ProfileVault.prepare(home: home, password: password)
  }
  let store = try ExtensionStore(path: grant.extensions)
  let chrome = try Chromium(grant, extensions: store.paths())
  var finished = false
  defer { if !finished { _ = chrome.finish() } }
  let service = try Service(grant, chrome, store)
  let commands = DispatchQueue(label: "browser.commands")
  let tools = try LocalTools(grant.address, service, commands)
  let frames = DispatchSource.makeTimerSource(queue: commands)
  frames.setEventHandler { autoreleasepool { service.tick() } }
  frames.schedule(deadline: .now(), repeating: .milliseconds(90), leeway: .milliseconds(10))
  frames.resume()
  do {
    defer {
      tools.stop()
      frames.cancel()
    }
    while let line = try input.read() {
      try commands.sync { try autoreleasepool { try service.serve(line) } }
    }
  } catch {
    finished = commands.sync { service.stop() }
    throw error
  }
  finished = commands.sync { service.stop() }
  guard finished else { throw Fault.unavailable }
  try grant.checkMarker(closing: true)
}

do { try start() } catch {
  // Deliberately omit page text, cookies, tokens, paths and child diagnostics.
  FileHandle.standardError.write(Data("Native browser host stopped.\n".utf8))
  exit(74)
}
