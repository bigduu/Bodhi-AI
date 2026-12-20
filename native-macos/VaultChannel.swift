#if BAMBOO_NATIVE
  import Darwin
  import Foundation

  // The engine starts before this listener exists. Only its verified direct
  // browser-host child can cause a keychain read, never the UI or browser-tools.
  final class VaultChannel {
    private let path: String
    private let pinned: stat
    private let incoming: DispatchSourceRead

    init(
      directory: String, token: String, executable: String, engine: pid_t,
      load: @escaping () throws -> Data
    ) throws {
      guard engine > 1, executable.hasPrefix("/"), executable.hasSuffix("/browser-host"),
        VaultWire.hex(token, count: 64)
      else { throw VaultWire.Failure.unavailable }
      let path = try VaultWire.endpoint(directory)
      let fd = socket(AF_UNIX, SOCK_STREAM, 0)
      guard fd >= 0 else { throw VaultWire.Failure.unavailable }
      var listening = false
      defer { if !listening { close(fd) } }
      try VaultWire.configure(fd)
      guard try VaultWire.address(path, { bind(fd, $0, $1) }) == 0 else {
        throw VaultWire.Failure.unavailable
      }
      var bound = stat()
      guard lstat(path, &bound) == 0, bound.st_mode & S_IFMT == S_IFSOCK,
        bound.st_uid == geteuid(), bound.st_nlink == 1
      else { throw VaultWire.Failure.unavailable }
      defer { if !listening { Self.remove(path, bound) } }
      guard fchmodat(AT_FDCWD, path, 0o600, AT_SYMLINK_NOFOLLOW) == 0 else {
        throw VaultWire.Failure.unavailable
      }
      pinned = try VaultWire.node(path)
      guard pinned.st_dev == bound.st_dev, pinned.st_ino == bound.st_ino, listen(fd, 4) == 0 else {
        throw VaultWire.Failure.unavailable
      }
      self.path = path
      incoming = DispatchSource.makeReadSource(
        fileDescriptor: fd, queue: DispatchQueue(label: "desktop.browser.vault"))
      let expected = Data(token.utf8)
      incoming.setEventHandler { [weak self] in
        guard let self, !self.incoming.isCancelled else { return }
        let client = accept(fd, nil, nil)
        guard client >= 0 else { return }
        defer { close(client) }
        let started = VaultWire.now
        do {
          try VaultWire.configure(client)
          func authorize() throws {
            guard !self.incoming.isCancelled else { throw VaultWire.Failure.unavailable }
            let peer = try VaultWire.peer(client, executable: executable)
            try VaultWire.verify(
              supervisor: getpid(), engine: engine, browser: peer, executable: executable)
          }
          try authorize()
          let request = try VaultWire.receive(client, count: expected.count, deadline: started + 2)
          var mismatch: UInt8 = 0
          for index in expected.indices { mismatch |= expected[index] ^ request[index] }
          guard mismatch == 0 else { return }
          try authorize()
          let key = try load()
          guard key.count == 32 else { return }
          try authorize()
          try VaultWire.send(client, key, deadline: started + 5)
        } catch {
          // EOF is the only failure response. Never relay credential or provider errors.
        }
      }
      incoming.setCancelHandler { close(fd) }
      listening = true
      incoming.resume()
    }

    private static func remove(_ path: String, _ pinned: stat) {
      var current = stat()
      if lstat(path, &current) == 0, current.st_dev == pinned.st_dev,
        current.st_ino == pinned.st_ino, current.st_mode & S_IFMT == S_IFSOCK
      {
        unlink(path)
      }
    }

    func stop() {
      guard !incoming.isCancelled else { return }
      incoming.cancel()
      Self.remove(path, pinned)
    }

    deinit { stop() }
  }
#endif
