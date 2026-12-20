// Compile as host + bamboo with BAMBOO_NATIVE, or as browser-host without it.
// Only the transport is linked. The provider reports calls, never credential data.
import Darwin
import Foundation

enum ProbeFailure: Error { case unexpected, unavailable }

let binary = URL(fileURLWithPath: CommandLine.arguments[0])
let package = binary.deletingLastPathComponent()
let mode = CommandLine.arguments[1]
let folder = CommandLine.arguments[2]
let endpoint = folder + "/browser.sock"
let token = String(repeating: "ab", count: 32)
let payload = Data((0..<32).map(UInt8.init))

#if BAMBOO_NATIVE
  func runChild() throws {
    let child = Process()
    child.arguments = [mode, folder]
    let browser = package.appendingPathComponent("browser-host")
    if binary.lastPathComponent == "host" {
      let gate = Pipe()
      child.standardInput = gate
      child.executableURL = package.appendingPathComponent(
        mode == "foreign-engine" ? "other-engine" : "bamboo")
      try child.run()
      defer { gate.fileHandleForWriting.closeFile() }
      let channel = try VaultChannel(
        directory: folder, token: token, executable: browser.path,
        engine: mode == "wrong-parent" ? getpid() : child.processIdentifier
      ) {
        FileHandle.standardOutput.write(Data([1]))
        switch mode {
        case "provider-error": throw ProbeFailure.unavailable
        case "short-key": return Data(count: 31)
        case "long-key": return Data(count: 33)
        default: return payload
        }
      }
      defer { channel.stop() }
      // A second bind must not replace or remove the live listener.
      let duplicate = try? VaultChannel(
        directory: folder, token: token, executable: browser.path, engine: child.processIdentifier
      ) { throw ProbeFailure.unexpected }
      guard duplicate == nil else { throw ProbeFailure.unexpected }
      gate.fileHandleForWriting.write(Data([1]))
      child.waitUntilExit()
    } else {
      if mode != "foreign-server" {
        guard try FileHandle.standardInput.read(upToCount: 1) == Data([1]) else {
          throw ProbeFailure.unexpected
        }
      }
      child.executableURL =
        mode == "foreign-client" ? package.appendingPathComponent("other-client") : browser
      try child.run()
      child.waitUntilExit()
    }
    guard child.terminationReason == .exit, child.terminationStatus == 0 else {
      throw ProbeFailure.unexpected
    }
  }
#else
  // Bypass the client's own validation to exercise the server independently.
  func rejectedRequest() throws {
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    guard fd >= 0 else { throw ProbeFailure.unexpected }
    defer { close(fd) }
    try VaultWire.configure(fd)
    let path = try VaultWire.endpoint(folder)
    guard try VaultWire.address(path, { connect(fd, $0, $1) }) == 0 else {
      throw ProbeFailure.unexpected
    }
    let start = VaultWire.now
    var request = Data(token.utf8)
    switch mode {
    case "short": request.removeLast()
    case "long": request.append(0)
    case "stall":
      guard request.withUnsafeBytes({ Darwin.write(fd, $0.baseAddress, 1) }) == 1 else {
        throw ProbeFailure.unexpected
      }
    default: break
    }
    if mode != "stall" {
      do {
        try VaultWire.send(fd, request, deadline: start + 2)
      } catch {
        // A forged process can be dropped before its first write.
        guard ["foreign-client", "foreign-engine", "wrong-parent"].contains(mode) else {
          throw error
        }
      }
    }
    try VaultWire.wait(fd, POLLIN, start + 7)
    var byte: UInt8 = 0
    let n = Darwin.read(fd, &byte, 1)
    guard n == 0 || (n < 0 && errno == ECONNRESET) else { throw ProbeFailure.unexpected }
    if mode == "stall", VaultWire.now - start < 1.5 { throw ProbeFailure.unexpected }
  }

  func runClient() throws {
    switch mode {
    case "short", "long", "stall", "foreign-client", "foreign-engine", "wrong-parent":
      try rejectedRequest()
    case "valid":
      for _ in 0..<2 {
        guard try VaultClient.load(browserSocket: endpoint, token: token) == payload else {
          throw ProbeFailure.unexpected
        }
      }
    default:
      let auth = mode == "wrong-token" ? String(repeating: "00", count: 32) : token
      let socket = mode == "wrong-socket" ? endpoint + ".other" : endpoint
      guard (try? VaultClient.load(browserSocket: socket, token: auth)) == nil else {
        throw ProbeFailure.unexpected
      }
    }
  }
#endif

// Bound each of our own processes even if the test runner is interrupted.
alarm(15)
do {
  #if BAMBOO_NATIVE
    try runChild()
  #else
    try runClient()
  #endif
} catch {
  FileHandle.standardError.write(
    Data("Vault probe failed in \(binary.lastPathComponent) for \(mode)\n".utf8))
  exit(1)
}
