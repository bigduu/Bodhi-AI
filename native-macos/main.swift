import CryptoKit
// Native NSH development assembly. No shell, WebView, generic IPC or caller-chosen programs.
import Darwin
import Foundation

func fail(_ code: Int32) -> Never { exit(code) }

var stopping: sig_atomic_t = 0

func start() throws {
  let client = getppid()
  guard client > 1 else { fail(74) }
  signal(SIGTERM) { _ in stopping = 1 }
  signal(SIGINT) { _ in stopping = 1 }
  signal(SIGPIPE, SIG_IGN)
  guard CommandLine.arguments == [CommandLine.arguments[0], "serve"] else { fail(64) }
  let executable = URL(fileURLWithPath: CommandLine.arguments[0]).standardizedFileURL
  let engine = executable.deletingLastPathComponent().appendingPathComponent("bamboo")
  let meta = try engine.resourceValues(forKeys: [.isSymbolicLinkKey, .isRegularFileKey])
  guard meta.isRegularFile == true, meta.isSymbolicLink == false else { fail(65) }
  let digest = SHA256.hash(data: try Data(contentsOf: engine, options: .mappedIfSafe))
  guard digest.map({ String(format: "%02x", $0) }).joined() == Sidecar.sha256 else { fail(65) }

  // This directory is relative to NSH's private application data directory.
  // Never adopt another process's listening port or migrate an existing Bodhi profile.
  let work = URL(fileURLWithPath: FileManager.default.currentDirectoryPath, isDirectory: true)
  let profile = work.appendingPathComponent("Bamboo", isDirectory: true)
  let kernel = profile.appendingPathComponent(".bodhi-kernel", isDirectory: true)
  for folder in [profile, kernel] {
    if mkdir(folder.path, 0o700) == -1 && errno != EEXIST { fail(73) }
    var info = stat()
    guard lstat(folder.path, &info) == 0, info.st_uid == getuid(),
      (info.st_mode & S_IFMT) == S_IFDIR, (info.st_mode & 0o022) == 0
    else { fail(73) }
  }
  let lock = open(
    kernel.appendingPathComponent("writer.lock").path, O_CREAT | O_RDWR | O_NOFOLLOW | O_CLOEXEC,
    0o600)
  guard lock >= 0 && flock(lock, LOCK_EX | LOCK_NB) == 0 else { fail(75) }
  defer { close(lock) }
  let port = "49562"
  let listener = socket(AF_INET, SOCK_STREAM, 0)
  var reuse: Int32 = 1
  guard
    setsockopt(
      listener, SOL_SOCKET, SO_REUSEADDR, &reuse, socklen_t(MemoryLayout.size(ofValue: reuse))) == 0
  else { fail(76) }
  var addr = sockaddr_in()
  addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
  addr.sin_family = sa_family_t(AF_INET)
  addr.sin_port = UInt16(port)!.bigEndian
  addr.sin_addr.s_addr = inet_addr("127.0.0.1")
  let free = withUnsafePointer(to: &addr) { ptr in
    ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) {
      Darwin.bind(listener, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0
    }
  }
  close(listener)
  guard free else { fail(76) }
  let child = Process()
  child.executableURL = engine
  child.currentDirectoryURL = profile
  child.arguments = [
    "serve", "--parent-pid", String(getpid()), "--bind", "127.0.0.1",
    "--port", port, "--workers", "2", "--data-dir", profile.path,
  ]
  let control = kernel.appendingPathComponent(UUID().uuidString, isDirectory: true)
  guard mkdir(control.path, 0o700) == 0 else { fail(73) }
  defer { try? FileManager.default.removeItem(at: control) }
  var env = ProcessInfo.processInfo.environment.filter {
    ["HOME", "CFFIXED_USER_HOME", "LANG", "TMPDIR", "USER", "LOGNAME"].contains($0.key)
  }
  env["BAMBOO_MANAGED_SHUTDOWN_DIR"] = control.path
  env["PATH"] = "/usr/bin:/bin:/usr/sbin:/sbin"
  child.environment = env
  // The engine retains the same flock even if the supervisor crashes during startup or drain.
  child.standardInput = FileHandle(fileDescriptor: lock, closeOnDealloc: false)
  child.standardOutput = FileHandle.nullDevice
  child.standardError = FileHandle.nullDevice
  guard getppid() == client && stopping == 0 else { return }
  try child.run()

  // Bamboo only creates this process-specific marker after binding. Never trust a log line
  // or a response from an unrelated service. Hold the profile lock until the engine exits.
  let ready = control.appendingPathComponent("ready")
  var announced = false
  while child.isRunning {
    if getppid() != client || stopping != 0 {
      let stop = open(
        control.appendingPathComponent("stop").path, O_CREAT | O_EXCL | O_WRONLY, 0o600)
      if stop >= 0 { close(stop) }
      for _ in 0..<100 {
        if !child.isRunning { break }
        Thread.sleep(forTimeInterval: 0.1)
      }
      if child.isRunning { child.terminate() }
      for _ in 0..<30 {
        if !child.isRunning { break }
        Thread.sleep(forTimeInterval: 0.1)
      }
      if child.isRunning { kill(child.processIdentifier, SIGKILL) }
      break
    }
    if !announced && FileManager.default.fileExists(atPath: ready.path) {
      try? FileHandle.standardOutput.write(
        contentsOf: Data(("lotus-ready-v1 " + Sidecar.version + "\n").utf8))
      announced = true
    }
    Thread.sleep(forTimeInterval: announced ? 0.3 : 0.05)
  }
  child.waitUntilExit()
  if child.terminationStatus != 0 {
    try? FileManager.default.removeItem(at: control)
    fail(74)
  }
}
do { try start() } catch { fail(74) }
