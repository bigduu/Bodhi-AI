import AppKit
import Darwin
import Foundation

private func finish(_ result: BrowserPolicy.Object) -> Never {
  do {
    var bytes = try JSONSerialization.data(
      withJSONObject: result, options: [.withoutEscapingSlashes])
    bytes.append(10)
    try FileHandle.standardOutput.write(contentsOf: bytes)
    exit(0)
  } catch {
    exit(74)
  }
}

private func fail(_ error: Error) -> Never {
  finish(["ok": false, "code": ((error as? BrowserToolError) ?? .failed).rawValue])
}

// A standalone accessory needs an application event loop before the first
// system picker. Calling runModal directly from main can leave the visible
// panel without a key window, keyboard focus or accessibility controls.
private final class ConsentApplication: NSObject, NSApplicationDelegate {
  let management: BrowserManagement
  let parent: pid_t

  init(_ management: BrowserManagement, parent: pid_t) {
    self.management = management
    self.parent = parent
  }

  func applicationDidFinishLaunching(_ notification: Notification) {
    RunLoop.main.perform {
      guard getppid() == self.parent else { exit(74) }
      do { finish(try self.management.run()) } catch { fail(error) }
    }
  }

  func run() -> Never {
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    app.delegate = self
    let watcher = Timer(timeInterval: 1, repeats: true) { [parent] _ in
      if getppid() != parent { exit(74) }
    }
    RunLoop.main.add(watcher, forMode: .default)
    RunLoop.main.add(watcher, forMode: .modalPanel)
    app.run()
    exit(74)
  }
}

private func runBrowserTools() throws -> Never {
  guard CommandLine.arguments.count == 1 else { throw BrowserToolError.invalid }
  let owner = getppid()
  let request = try ToolRequest(readToolLine(STDIN_FILENO))
  let channel = try HostChannel(request)
  guard let workingDirectory = realpath(".", nil) else { throw BrowserToolError.storage }
  defer { free(workingDirectory) }
  let dialogs = BrowserDialogs(language: request.language)
  let management = BrowserManagement(
    request: request, root: String(cString: workingDirectory),
    send: channel.send, choose: dialogs.choose, confirm: dialogs.confirm
  )
  if !request.action.requiresConsent { finish(try management.run()) }
  let consent = ConsentApplication(management, parent: owner)
  withExtendedLifetime(consent) { consent.run() }
}

signal(SIGPIPE, SIG_IGN)
do { try runBrowserTools() } catch { fail(error) }
