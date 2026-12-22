// Disposable parent chain for the real packaged browser binary. The Python
// test is the protocol client and supplies its temporary password over stdin.
// Do not compile this launcher into the application.
import Darwin
import Foundation

let env = ProcessInfo.processInfo.environment
let binary = URL(fileURLWithPath: CommandLine.arguments[0])
let dir = binary.deletingLastPathComponent()
let socketURL = URL(fileURLWithPath: env["BAMBOO_NATIVE_BROWSER_SOCKET"]!)
let privateDir = socketURL.deletingLastPathComponent()
let gate = privateDir.appendingPathComponent("test-ready")
let browser = dir.appendingPathComponent("browser-host")
let child = Process()
child.standardInput = FileHandle.standardInput
child.standardOutput = FileHandle.standardOutput
child.standardError = FileHandle.standardError
if binary.lastPathComponent == "host" {
  guard let secret = try FileHandle.standardInput.read(upToCount: 32), secret.count == 32 else {
    exit(2)
  }
  child.executableURL = dir.appendingPathComponent("bamboo")
  try child.run()
  let channel = try VaultChannel(
    directory: privateDir.path, token: env["BAMBOO_NATIVE_BROWSER_TOKEN"]!,
    executable: browser.path, engine: child.processIdentifier
  ) {
    if env["FIXTURE_KEYCHAIN_LOCKED"] == "1" { throw VaultWire.Failure.unavailable }
    return secret
  }
  try Data().write(to: gate)
  child.waitUntilExit()
  channel.stop()
} else {
  for _ in 0..<500 {
    if FileManager.default.fileExists(atPath: gate.path) { break }
    usleep(10_000)
  }
  guard FileManager.default.fileExists(atPath: gate.path) else { exit(3) }
  child.executableURL = browser
  try child.run()
  let pidFile = privateDir.appendingPathComponent("test-browser-pid")
  try Data(String(child.processIdentifier).utf8).write(to: pidFile, options: .withoutOverwriting)
  child.waitUntilExit()
}
exit(child.terminationReason == .exit ? child.terminationStatus : 4)
