import CryptoKit
import Darwin
import Foundation

// Handoff runs synchronously in a short-lived host. Its only inputs are commands,
// a comparison token and fixed profile paths. Errors must never disclose content.
enum HandoffError: String, Error {
  case busy, version, conflict, pending, unsupported, unsafe, io
}

struct FileStamp: Codable, Equatable {
  let bytes: Int64
  let sha256: String
}

typealias Object = [String: Any]

enum ProfileFiles {
  static func hex(_ digest: SHA256.Digest) -> String {
    digest.map { String(format: "%02x", $0) }.joined()
  }

  static func digest(_ data: Data) -> String { hex(SHA256.hash(data: data)) }

  static func encode<T: Encodable>(_ value: T) throws -> Data {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
    return try encoder.encode(value)
  }

  static func exists(_ url: URL) throws -> Bool {
    var info = stat()
    if lstat(url.path, &info) == 0 { return true }
    guard errno == ENOENT else { throw HandoffError.unsafe }
    return false
  }

  // O_NOFOLLOW_ANY covers intermediate components as well as the leaf. O_NONBLOCK
  // keeps a FIFO in a profile from hanging inspection before fstat rejects it.
  static func openOwned(
    _ url: URL, directory: Bool = false, lease: Bool = false,
    bundled: Bool = false
  ) throws -> FileHandle {
    let flags = O_CLOEXEC | O_NOFOLLOW_ANY | O_NONBLOCK | O_RDONLY | (directory ? O_DIRECTORY : 0)
    let fd = open(url.path, flags)
    guard fd >= 0 else { throw HandoffError.unsafe }
    let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
    var info = stat()
    guard fstat(fd, &info) == 0, info.st_uid == geteuid() || (bundled && info.st_uid == 0),
      info.st_mode & 0o022 == 0,
      info.st_mode & S_IFMT == (directory ? S_IFDIR : S_IFREG),
      directory || (lease ? info.st_size == 0 : info.st_nlink == 1)
    else { throw HandoffError.unsafe }
    return file
  }

  static func identity(_ url: URL, directory: Bool = true) throws -> String {
    let file = try openOwned(url, directory: directory, lease: !directory)
    var info = stat()
    guard fstat(file.fileDescriptor, &info) == 0 else { throw HandoffError.io }
    // Device numbers may change across a reboot. A directory rename keeps
    // its volume UUID, file number and birth time.
    guard let volume = try url.resourceValues(forKeys: [.volumeUUIDStringKey]).volumeUUIDString
    else {
      throw HandoffError.unsafe
    }
    let birth = info.st_birthtimespec
    let key = "\(volume)/\(info.st_ino)/\(birth.tv_sec)/\(birth.tv_nsec)"
    return String(digest(Data(key.utf8)).prefix(32))
  }

  static func claim(_ url: URL, directory: Bool = false, singleLink: Bool = false) throws
    -> FileHandle
  {
    let file = try openOwned(url, directory: directory, lease: !directory)
    if singleLink {
      var info = stat()
      guard fstat(file.fileDescriptor, &info) == 0, info.st_nlink == 1 else {
        throw HandoffError.unsafe
      }
    }
    guard flock(file.fileDescriptor, LOCK_EX | LOCK_NB) == 0 else { throw HandoffError.busy }
    return file
  }

  static func entries(_ url: URL, optional: Bool = false) throws -> [String] {
    if optional, try !exists(url) { return [] }
    _ = try openOwned(url, directory: true)
    return try FileManager.default.contentsOfDirectory(atPath: url.path).sorted()
  }

  static func read(_ url: URL, maxBytes: Int = 64 * 1024 * 1024) throws -> Data {
    let file = try openOwned(url)
    var info = stat()
    guard fstat(file.fileDescriptor, &info) == 0, info.st_size <= maxBytes else {
      throw HandoffError.unsupported
    }
    let data = try file.read(upToCount: Int(info.st_size) + 1) ?? Data()
    guard data.count == info.st_size else { throw HandoffError.conflict }
    return data
  }

  static func object(_ data: Data) throws -> Object {
    guard let value = try? JSONSerialization.jsonObject(with: data) as? Object else {
      throw HandoffError.unsupported
    }
    return value
  }

  static func createDirectory(_ url: URL) throws {
    guard mkdir(url.path, 0o700) == 0 else { throw HandoffError.io }
  }

  static func sync(_ directory: URL) throws {
    let file = try openOwned(directory, directory: true)
    guard fsync(file.fileDescriptor) == 0 else { throw HandoffError.io }
  }

  static func create(_ url: URL, readOnly: Bool = false) throws -> FileHandle {
    let fd = open(
      url.path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW_ANY | O_CLOEXEC,
      readOnly ? 0o400 : 0o600)
    guard fd >= 0 else { throw HandoffError.io }
    return FileHandle(fileDescriptor: fd, closeOnDealloc: true)
  }

  static func write(_ data: Data, to url: URL, readOnly: Bool = false) throws {
    let file = try create(url, readOnly: readOnly)
    try file.write(contentsOf: data)
    try file.synchronize()
    try file.close()
  }

  // A separate read verifies each destination after synchronization. Neither the
  // working tree nor the snapshot shares a data inode with another profile.
  static func stream(
    _ source: URL, to target: URL? = nil, readOnly: Bool = false,
    bundled: Bool = false, executable: Bool = false, message: ((Object) throws -> Void)? = nil
  ) throws -> FileStamp {
    let input = try openOwned(source, bundled: bundled)
    let output = try target.map { try create($0, readOnly: readOnly) }
    var hash = SHA256()
    var size: Int64 = 0
    var line = Data()
    while let chunk = try input.read(upToCount: 1024 * 1024), !chunk.isEmpty {
      size += Int64(chunk.count)
      hash.update(data: chunk)
      try output?.write(contentsOf: chunk)
      if let message {
        var start = chunk.startIndex
        for end in chunk.indices where chunk[end] == 10 {
          line.append(chunk[start..<end])
          if !line.isEmpty { try message(object(line)) }
          line.removeAll(keepingCapacity: true)
          start = end + 1
        }
        line.append(chunk[start...])
        guard line.count <= 64 * 1024 * 1024 else { throw HandoffError.unsupported }
      }
    }
    if let message, !line.isEmpty { try message(object(line)) }
    if let output, executable, fchmod(output.fileDescriptor, 0o700) != 0 {
      throw HandoffError.io
    }
    try output?.synchronize()
    try output?.close()
    return FileStamp(bytes: size, sha256: hex(hash.finalize()))
  }

  static func copy(
    _ files: [String: FileStamp], from source: URL, to target: URL,
    snapshot: Bool, executables: Set<String> = []
  ) throws {
    var directories = Set<String>()
    for relative in files.keys.sorted() {
      // Only paths discovered and validated in this process reach copy().
      var path = target
      for component in relative.split(separator: "/").dropLast() {
        path.appendPathComponent(String(component), isDirectory: true)
        if directories.insert(path.path).inserted { try createDirectory(path) }
      }
      let destination = target.appendingPathComponent(relative)
      let copied = try stream(
        source.appendingPathComponent(relative), to: destination, readOnly: snapshot,
        executable: !snapshot && executables.contains(relative))
      guard copied == files[relative], try stream(destination) == copied else {
        throw HandoffError.conflict
      }
    }
    for path in directories.sorted(by: >) + [target.path] {
      if snapshot && chmod(path, 0o500) != 0 { throw HandoffError.io }
      try sync(URL(fileURLWithPath: path, isDirectory: true))
    }
  }
}
