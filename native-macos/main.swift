import CryptoKit
// Native NSH supervisor. No shell, WebView, generic IPC or caller-chosen programs.
import Darwin
import Foundation

func fail(_ code: Int32) -> Never { exit(code) }

var stopping: sig_atomic_t = 0

#if BAMBOO_NATIVE
  func randomHex() -> String {
    UUID().uuidString.lowercased().replacingOccurrences(of: "-", with: "")
  }

  func canonical(_ directory: URL) throws -> URL {
    guard let path = realpath(directory.path, nil) else { fail(65) }
    defer { free(path) }
    return URL(fileURLWithPath: String(cString: path), isDirectory: true)
  }

  func verified(_ path: URL, _ expected: String) throws {
    let meta = try path.resourceValues(forKeys: [.isSymbolicLinkKey, .isRegularFileKey])
    guard meta.isRegularFile == true, meta.isSymbolicLink == false else { fail(65) }
    let digest = SHA256.hash(data: try Data(contentsOf: path, options: .mappedIfSafe))
    guard digest.map({ String(format: "%02x", $0) }).joined() == expected else { fail(65) }
  }

  func stopRequested(_ pending: inout Data) -> Bool {
    var event = pollfd(fd: STDIN_FILENO, events: Int16(POLLIN), revents: 0)
    guard poll(&event, 1, 0) > 0 else { return false }
    var input = [UInt8](repeating: 0, count: 16)
    let n = Darwin.read(STDIN_FILENO, &input, input.count)
    if n < 0 && errno == EINTR { return false }
    if n <= 0 { return true }
    pending.append(contentsOf: input.prefix(n))
    let request = Data("shutdown\n".utf8)
    return pending == request || !request.starts(with: pending)
  }
#endif

func start() throws {
  let client = getppid()
  guard client > 1 else { fail(74) }
  let work = URL(fileURLWithPath: FileManager.default.currentDirectoryPath, isDirectory: true)
  #if BAMBOO_NATIVE
    let handoff = ProfileHandoff(work: work)
    if CommandLine.arguments.dropFirst().first == "handoff" {
      handoff.command(Array(CommandLine.arguments.dropFirst(2)))
    }
  #endif
  signal(SIGTERM) { _ in stopping = 1 }
  signal(SIGINT) { _ in stopping = 1 }
  signal(SIGPIPE, SIG_IGN)
  #if BAMBOO_NATIVE
    let args = CommandLine.arguments
    guard (2...3).contains(args.count), args[1] == "serve" else { fail(64) }
    let selection = args.count == 3 ? args[2] : nil
    if let value = selection, value != "new" {
      guard value.utf8.count == 32,
        value.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) })
      else { fail(64) }
    }
  #else
    guard CommandLine.arguments == [CommandLine.arguments[0], "serve"] else { fail(64) }
  #endif
  let executable = URL(fileURLWithPath: CommandLine.arguments[0]).standardizedFileURL
  let engine = executable.deletingLastPathComponent().appendingPathComponent("bamboo")
  let meta = try engine.resourceValues(forKeys: [.isSymbolicLinkKey, .isRegularFileKey])
  guard meta.isRegularFile == true, meta.isSymbolicLink == false else { fail(65) }
  let digest = SHA256.hash(data: try Data(contentsOf: engine, options: .mappedIfSafe))
  guard digest.map({ String(format: "%02x", $0) }).joined() == Sidecar.sha256 else { fail(65) }

  // This directory is relative to NSH's private application data directory.
  // A normal launch never imports data.
  let profile = work.appendingPathComponent("Bamboo", isDirectory: true)
  let kernel = profile.appendingPathComponent(".bodhi-kernel", isDirectory: true)
  #if BAMBOO_NATIVE
    let lease: ProfileHandoff.Writer
    do { lease = try handoff.admitServe(selection) } catch HandoffError.busy { fail(75) } catch {
      fail(65)
    }
    let lock = lease.desktop.fileDescriptor
    defer { withExtendedLifetime(lease) {} }
  #else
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
  #endif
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
  #if BAMBOO_NATIVE
    let binaries = try canonical(executable.deletingLastPathComponent())
    let framework = binaries.deletingLastPathComponent().deletingLastPathComponent()
      .deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent("Frameworks")
    let chrome = framework.appendingPathComponent("Chromium.app/Contents/MacOS/Chromium")
    let host = binaries.appendingPathComponent("browser-host")
    let ext = try canonical(work).appendingPathComponent("BrowserExtensions")
    if mkdir(ext.path, 0o700) == -1 && errno != EEXIST { fail(73) }
    var folder = stat()
    guard lstat(ext.path, &folder) == 0, folder.st_uid == geteuid(),
      folder.st_mode & S_IFMT == S_IFDIR, folder.st_mode & 0o777 == 0o700
    else { fail(73) }
    try verified(host, Sidecar.host)
    try verified(binaries.appendingPathComponent("browser-tools"), Sidecar.tools)
    try verified(chrome, Sidecar.chromium)
    let privatePath = "/tmp/bamboo-" + randomHex()
    let socketPath = privatePath + "/browser.sock"
    guard mkdir(privatePath, 0o700) == 0 else { fail(73) }
    defer {
      unlink(socketPath)
      rmdir(privatePath)
    }
    var secret = [UInt8](repeating: 0, count: 32)
    arc4random_buf(&secret, secret.count)
    let token = secret.map { String(format: "%02x", $0) }.joined()
    env["BAMBOO_NATIVE_BROWSER_HOST"] = host.path
    env["BAMBOO_NATIVE_BROWSER_SOCKET"] = socketPath
    env["BAMBOO_NATIVE_BROWSER_TOKEN"] = token
    env["BAMBOO_NATIVE_EXTENSIONS"] = ext.path
    env["BAMBOO_BROWSER_EXECUTABLE"] = chrome.path
    let handshake = "lotus-ready-v2 \(Sidecar.version) \(token) \(socketPath)\n"
    var pending = Data()
  #else
    let handshake = "lotus-ready-v1 " + Sidecar.version + "\n"
  #endif
  child.environment = env
  // The engine retains the same flock even if the supervisor crashes during startup or drain.
  child.standardInput = FileHandle(fileDescriptor: lock, closeOnDealloc: false)
  child.standardOutput = FileHandle.nullDevice
  child.standardError = FileHandle.nullDevice
  guard getppid() == client && stopping == 0 else { return }
  try child.run()
  #if BAMBOO_NATIVE
    // Set up the private channel before announcing readiness. Fail through
    // the normal supervised drain if binding fails after the engine starts.
    let vault = try? VaultChannel(
      directory: privatePath, token: token, executable: host.path, engine: child.processIdentifier
    ) { try VaultSecret.load(in: kernel) }
    defer { vault?.stop() }
    if vault == nil { stopping = 1 }
  #endif

  // Bamboo only creates this process-specific marker after binding. Never trust a log line
  // or a response from an unrelated service. Hold the profile lock until the engine exits.
  let ready = control.appendingPathComponent("ready")
  var announced = false
  while child.isRunning {
    #if BAMBOO_NATIVE
      if stopRequested(&pending) { stopping = 1 }
    #endif
    if getppid() != client || stopping != 0 {
      let stop = open(
        control.appendingPathComponent("stop").path, O_CREAT | O_EXCL | O_WRONLY, 0o600)
      if stop >= 0 { close(stop) }
      #if BAMBOO_NATIVE
        let drainLimit = 400
      #else
        let drainLimit = 100
      #endif
      for _ in 0..<drainLimit {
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
        contentsOf: Data(handshake.utf8))
      announced = true
    }
    Thread.sleep(forTimeInterval: announced ? 0.3 : 0.05)
  }
  child.waitUntilExit()
  #if BAMBOO_NATIVE
    guard vault != nil else { throw CocoaError(.executableRuntimeMismatch) }
  #endif
  if child.terminationStatus != 0 || child.terminationReason != .exit {
    try? FileManager.default.removeItem(at: control)
    throw CocoaError(.executableRuntimeMismatch)
  }
}
do { try start() } catch { fail(74) }
