import Darwin
import Foundation

// Linked into the supervisor and browser-host only. One connection carries
// exactly 64 ASCII bytes followed by EOF, then 32 opaque bytes followed by EOF.
enum VaultWire {
  enum Failure: Error { case unavailable }

  static var now: Double { ProcessInfo.processInfo.systemUptime }

  static func hex(_ string: String, count: Int) -> Bool {
    string.utf8.count == count
      && string.utf8.allSatisfy {
        (48...57).contains($0) || (97...102).contains($0)
      }
  }

  static func endpoint(_ directory: String) throws -> String {
    let prefix = "/tmp/bamboo-"
    guard getuid() == geteuid(), directory.hasPrefix(prefix),
      hex(String(directory.dropFirst(prefix.count)), count: 32)
    else { throw Failure.unavailable }
    let path = "/private" + directory
    var info = stat()
    guard lstat(path, &info) == 0, info.st_uid == geteuid(),
      info.st_mode & S_IFMT == S_IFDIR, info.st_mode & 0o7777 == 0o700
    else { throw Failure.unavailable }
    return path + "/vault.sock"
  }

  static func node(_ path: String) throws -> stat {
    var info = stat()
    guard lstat(path, &info) == 0, info.st_uid == geteuid(), info.st_nlink == 1,
      info.st_mode & S_IFMT == S_IFSOCK, info.st_mode & 0o7777 == 0o600
    else { throw Failure.unavailable }
    return info
  }

  static func path(_ pid: pid_t) throws -> String {
    var bytes = [UInt8](repeating: 0, count: 4 * Int(MAXPATHLEN))
    let length = proc_pidpath(pid, &bytes, UInt32(bytes.count))
    guard length > 0, let value = String(bytes: bytes.prefix(Int(length)), encoding: .utf8)
    else { throw Failure.unavailable }
    return value
  }

  // Require three live siblings in the same bundle and a direct parent chain.
  static func verify(supervisor: pid_t, engine: pid_t, browser: pid_t, executable: String) throws {
    let suffix = "/browser-host"
    guard supervisor > 1, engine > 1, browser > 1, executable.hasSuffix(suffix)
    else { throw Failure.unavailable }
    let prefix = String(executable.dropLast(suffix.count))
    let chain: [(pid_t, pid_t?, String)] = [
      (browser, engine, executable), (engine, supervisor, prefix + "/bamboo"),
      (supervisor, nil, prefix + "/host"),
    ]
    for (pid, parent, expected) in chain {
      var info = proc_bsdinfo()
      let size = Int32(MemoryLayout<proc_bsdinfo>.size)
      guard proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, size) == size,
        info.pbi_pid == UInt32(pid), info.pbi_uid == geteuid(),
        try path(pid).utf8.elementsEqual(expected.utf8)
      else { throw Failure.unavailable }
      if let parent, info.pbi_ppid != UInt32(parent) { throw Failure.unavailable }
    }
  }

  // The audit token also binds the executable lookup to the connecting process,
  // so a peer exiting and its PID being reused does not satisfy the path check.
  static func peer(_ fd: Int32, executable: String) throws -> pid_t {
    var uid = uid_t.max
    var gid = gid_t.max
    var pid: pid_t = 0
    var size = socklen_t(MemoryLayout<pid_t>.size)
    var audit = audit_token_t()
    var length = socklen_t(MemoryLayout<audit_token_t>.size)
    guard getpeereid(fd, &uid, &gid) == 0, uid == geteuid(),
      getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &pid, &size) == 0,
      size == MemoryLayout<pid_t>.size, pid > 1,
      getsockopt(fd, SOL_LOCAL, LOCAL_PEERTOKEN, &audit, &length) == 0,
      length == MemoryLayout<audit_token_t>.size
    else { throw Failure.unavailable }
    var bytes = [UInt8](repeating: 0, count: 4 * Int(MAXPATHLEN))
    let n = proc_pidpath_audittoken(&audit, &bytes, UInt32(bytes.count))
    guard n > 0, bytes.prefix(Int(n)).elementsEqual(executable.utf8) else {
      throw Failure.unavailable
    }
    return pid
  }

  static func configure(_ fd: Int32) throws {
    var yes: Int32 = 1
    guard fcntl(fd, F_SETFD, FD_CLOEXEC) == 0, fcntl(fd, F_SETFL, O_NONBLOCK) == 0,
      setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, socklen_t(MemoryLayout<Int32>.size)) == 0
    else { throw Failure.unavailable }
  }

  static func address(_ path: String, _ operation: (UnsafePointer<sockaddr>, socklen_t) -> Int32)
    throws -> Int32
  {
    var address = sockaddr_un()
    address.sun_family = sa_family_t(AF_UNIX)
    address.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
    let bytes = Array(path.utf8) + [UInt8(0)]
    guard bytes.count <= MemoryLayout.size(ofValue: address.sun_path) else {
      throw Failure.unavailable
    }
    withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: bytes) }
    return withUnsafePointer(to: &address) { ptr in
      ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) {
        operation($0, socklen_t(MemoryLayout<sockaddr_un>.size))
      }
    }
  }

  // Use a single absolute deadline even for byte-at-a-time reads and EINTR.
  static func wait(_ fd: Int32, _ event: Int32, _ deadline: Double) throws {
    var watch = pollfd(fd: fd, events: Int16(event), revents: 0)
    while true {
      let ms = Int32((deadline - now) * 1000)
      guard ms > 0 else { throw Failure.unavailable }
      let ready = poll(&watch, 1, ms)
      if ready < 0 && errno == EINTR { continue }
      guard ready > 0 else { throw Failure.unavailable }
      return
    }
  }

  static func receive(_ fd: Int32, count: Int, deadline: Double) throws -> Data {
    var bytes = Data(count: count + 1)
    var offset = 0
    while offset <= count {
      try wait(fd, POLLIN, deadline)
      let n = bytes.withUnsafeMutableBytes { buffer in
        Darwin.read(fd, buffer.baseAddress!.advanced(by: offset), buffer.count - offset)
      }
      if n < 0 && (errno == EINTR || errno == EAGAIN) { continue }
      if n == 0 && offset == count {
        bytes.removeLast()
        return bytes
      }
      guard n > 0 else { throw Failure.unavailable }
      offset += n
    }
    throw Failure.unavailable
  }

  static func send(_ fd: Int32, _ bytes: Data, deadline: Double) throws {
    try bytes.withUnsafeBytes { buffer in
      var offset = 0
      while offset < buffer.count {
        try wait(fd, POLLOUT, deadline)
        let n = Darwin.write(fd, buffer.baseAddress!.advanced(by: offset), buffer.count - offset)
        if n < 0 && (errno == EINTR || errno == EAGAIN) { continue }
        guard n > 0 else { throw Failure.unavailable }
        offset += n
      }
    }
    guard shutdown(fd, SHUT_WR) == 0 else { throw Failure.unavailable }
  }
}

#if !BAMBOO_NATIVE
  enum VaultClient {
    static func load(browserSocket: String, token: String) throws -> Data {
      let suffix = "/browser.sock"
      guard browserSocket.hasSuffix(suffix), VaultWire.hex(token, count: 64) else {
        throw VaultWire.Failure.unavailable
      }
      let engine = getppid()
      let executable = try VaultWire.path(getpid())
      let supervisor = String(executable.dropLast("/browser-host".count)) + "/host"
      let path = try VaultWire.endpoint(String(browserSocket.dropLast(suffix.count)))
      let node = try VaultWire.node(path)
      let fd = socket(AF_UNIX, SOCK_STREAM, 0)
      guard fd >= 0 else { throw VaultWire.Failure.unavailable }
      defer { close(fd) }
      try VaultWire.configure(fd)
      let deadline = VaultWire.now + 6
      if try VaultWire.address(path, { connect(fd, $0, $1) }) != 0 {
        guard errno == EINPROGRESS else { throw VaultWire.Failure.unavailable }
        try VaultWire.wait(fd, POLLOUT, deadline)
        var status: Int32 = 0
        var length = socklen_t(MemoryLayout<Int32>.size)
        guard getsockopt(fd, SOL_SOCKET, SO_ERROR, &status, &length) == 0, status == 0 else {
          throw VaultWire.Failure.unavailable
        }
      }
      let peer = try VaultWire.peer(fd, executable: supervisor)
      try VaultWire.verify(
        supervisor: peer, engine: engine, browser: getpid(), executable: executable)
      let current = try VaultWire.node(path)
      guard current.st_dev == node.st_dev, current.st_ino == node.st_ino else {
        throw VaultWire.Failure.unavailable
      }
      try VaultWire.send(fd, Data(token.utf8), deadline: deadline)
      let key = try VaultWire.receive(fd, count: 32, deadline: deadline)
      try VaultWire.verify(
        supervisor: peer, engine: engine, browser: getpid(), executable: executable)
      return key
    }
  }
#endif
