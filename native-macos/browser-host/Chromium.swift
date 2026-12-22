import Darwin
import Foundation

// The native host and all descendants stay in Bamboo's managed group. Only
// descriptors 3 and 4 cross the browser boundary. No localhost debugging port.
final class Chromium {
  private let input: Int32
  private let responses: PacketReader
  private let pid: pid_t
  private var next = 0
  private var closed = false
  private(set) var uncertain = false
  var events: (String, String, Object) -> Void = { _, _, _ in }

  init(_ grant: Grant, extensions: [String]) throws {
    var incoming = [Int32](repeating: -1, count: 2)
    var outgoing = incoming
    defer { for fd in incoming + outgoing where fd != -1 { close(fd) } }
    guard pipe(&incoming) == 0, pipe(&outgoing) == 0 else { throw Fault.unavailable }
    var actions: posix_spawn_file_actions_t?
    var attrs: posix_spawnattr_t?
    guard posix_spawn_file_actions_init(&actions) == 0 else { throw Fault.unavailable }
    defer { posix_spawn_file_actions_destroy(&actions) }
    guard posix_spawnattr_init(&attrs) == 0 else { throw Fault.unavailable }
    defer { posix_spawnattr_destroy(&attrs) }
    let browserRead = fcntl(incoming[0], F_DUPFD_CLOEXEC, 10)
    let browserWrite = fcntl(outgoing[1], F_DUPFD_CLOEXEC, 10)
    defer {
      close(browserRead)
      close(browserWrite)
    }
    guard browserRead >= 0, browserWrite >= 0,
      posix_spawn_file_actions_addopen(&actions, 0, "/dev/null", O_RDONLY, 0) == 0,
      posix_spawn_file_actions_addopen(&actions, 1, "/dev/null", O_WRONLY, 0) == 0,
      posix_spawn_file_actions_addopen(&actions, 2, "/dev/null", O_WRONLY, 0) == 0,
      posix_spawn_file_actions_adddup2(&actions, browserRead, 3) == 0,
      posix_spawn_file_actions_adddup2(&actions, browserWrite, 4) == 0,
      posix_spawnattr_setflags(&attrs, Int16(POSIX_SPAWN_CLOEXEC_DEFAULT)) == 0
    else { throw Fault.unavailable }

    let profile = grant.profile + "/native-v1"
    if mkdir(profile, 0o700) != 0 && errno != EEXIST { throw Fault.unavailable }
    _ = try directory(profile, device: directory(grant.profile).st_dev)
    var args = [
      grant.executable, "--remote-debugging-pipe", "--headless=new",
      "--user-data-dir=" + profile, "--no-first-run", "--no-default-browser-check",
      "--no-startup-window", "--disable-background-mode",
      "--disable-features=OptimizationHints,MediaRouter,AutofillServerCommunication",
      "--disable-background-networking", "--disable-sync",
      "--disable-component-update", "--disable-crash-reporter", "--disable-breakpad",
      "--disable-default-apps", "--disable-background-timer-throttling",
      "--disable-renderer-backgrounding", "--disable-backgrounding-occluded-windows",
      "--disk-cache-size=33554432", "--media-cache-size=8388608",
      "--no-service-autorun", "--disable-search-engine-choice-screen",
      "--disable-session-crashed-bubble",
    ]
    if extensions.isEmpty {
      args.append("--disable-extensions")
    } else {
      let paths = extensions.joined(separator: ",")
      args += ["--disable-extensions-except=" + paths, "--load-extension=" + paths]
    }
    // Do not inherit the management token or any of the engine's variables.
    let allowed = ["HOME", "TMPDIR", "XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "LANG"]
    let environment = ProcessInfo.processInfo.environment
    let env =
      ["PATH=/usr/bin:/bin:/usr/sbin:/sbin", "CFFIXED_USER_HOME=" + (environment["HOME"] ?? "")]
      + allowed.compactMap { key in
        environment[key].map { key + "=" + $0 }
      }
    var argv = args.map { strdup($0) } + [nil]
    var envp = env.map { strdup($0) } + [nil]
    defer { for s in argv + envp { free(s) } }
    var child: pid_t = -1
    guard posix_spawn(&child, grant.executable, &actions, &attrs, &argv, &envp) == 0
    else { throw Fault.unavailable }
    pid = child
    input = incoming[1]
    incoming[1] = -1
    responses = PacketReader(outgoing[0], separator: 0, maximum: 24 * 1024 * 1024)
    outgoing[0] = -1
  }

  func submit(_ method: String, _ params: Object, in session: String?) throws {
    guard !closed, !uncertain || method == "Browser.close" else { throw Fault.unavailable }
    next += 1
    var packet: Object = ["id": next, "method": method, "params": params]
    if let session { packet["sessionId"] = session }
    var data = try json(packet)
    data.append(0)
    try writeFully(input, data)
  }

  @discardableResult
  func call(
    _ method: String, _ params: Object = [:], in session: String? = nil,
    timeout: Double = 12
  ) throws -> Object {
    do { return try exchange(method, params, in: session, timeout: timeout) } catch Fault.busy {
      uncertain = true
      throw Fault.uncertain
    }
  }

  // Ordinary calls must still fail closed on timeout. These fixed queries
  // may discard a late response because exchange matches a unique request ID.
  func probe(_ probe: TextProbe, _ tab: Tab, current: () -> Bool) throws -> Object {
    try probe.read(tab, current: current, exchange: exchange)
  }

  private func exchange(_ method: String, _ params: Object, in session: String?, timeout: Double)
    throws -> Object
  {
    try submit(method, params, in: session)
    let limit = now() + timeout
    while now() < limit {
      guard let bytes = try responses.read(until: limit) else { throw Fault.unavailable }
      let msg = try parse(bytes)
      if let event = msg["method"] as? String {
        events(msg["sessionId"] as? String ?? "", event, msg["params"] as? Object ?? [:])
        if event == "Page.javascriptDialogOpening" && msg["sessionId"] as? String == session {
          throw Fault.dialog
        }
        continue
      }
      if msg["id"] as? Int != next { continue }
      guard let result = msg["result"] as? Object else { throw Fault.failed }
      return result
    }
    throw Fault.busy
  }

  func pump() throws {
    var event = pollfd(fd: responses.fd, events: Int16(POLLIN), revents: 0)
    if responses.pending || poll(&event, 1, 0) > 0 {
      try call("Browser.getVersion", timeout: 1)
    }
  }

  func finish() -> Bool {
    guard !closed else { return false }
    _ = try? call("Browser.close", timeout: 2)
    closed = true
    defer {
      close(input)
      close(responses.fd)
    }
    var status: Int32 = 0
    let deadline = now() + 29
    while now() < deadline {
      let result = waitpid(pid, &status, WNOHANG)
      if result == pid { return status == 0 }
      if result < 0 && errno != EINTR { return false }
      usleep(25_000)
    }
    _ = kill(pid, SIGTERM)
    return false
  }
}
