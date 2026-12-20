import AppKit
import Darwin
import Foundation

func runBrowserTools() throws -> BrowserPolicy.Object {
  guard CommandLine.arguments.count == 1 else { throw BrowserToolError.invalid }
  let owner = getppid()
  let request = try ToolRequest(readToolLine(STDIN_FILENO))
  let channel = try HostChannel(request)
  guard let workingDirectory = realpath(".", nil) else { throw BrowserToolError.storage }
  defer { free(workingDirectory) }
  let dialogs = BrowserDialogs(language: request.language)
  // End a modal interaction if its originating NSH process has gone away.
  let watcher = Timer(timeInterval: 1, repeats: true) { _ in
    if getppid() != owner { exit(74) }
  }
  RunLoop.main.add(watcher, forMode: .modalPanel)
  defer { watcher.invalidate() }
  return try BrowserManagement(
    request: request, root: String(cString: workingDirectory),
    send: channel.send, choose: dialogs.choose, confirm: dialogs.confirm
  ).run()
}

signal(SIGPIPE, SIG_IGN)
let result: BrowserPolicy.Object
do {
  result = try runBrowserTools()
} catch {
  result = ["ok": false, "code": ((error as? BrowserToolError) ?? .failed).rawValue]
}
do {
  var bytes = try JSONSerialization.data(withJSONObject: result, options: [.withoutEscapingSlashes])
  bytes.append(10)
  try FileHandle.standardOutput.write(contentsOf: bytes)
} catch {
  exit(74)
}
