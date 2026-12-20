import Darwin
import Foundation
import Security

private protocol TestLock {
  static func lock(home: String) -> Bool
}

// Cold-start fixture only. Never lock an unverified default or use a nil handle.
private enum IsolatedLogin: TestLock {
  @available(macOS, deprecated: 10.10)
  static func lock(home: String) -> Bool {
    var selected: SecKeychain?
    var list: CFArray?
    var name = [CChar](repeating: 0, count: Int(PATH_MAX))
    var count = UInt32(name.count)
    var status = SecKeychainStatus()
    guard SecKeychainCopyDomainDefault(.user, &selected) == errSecSuccess, let selected,
      SecKeychainCopyDomainSearchList(.user, &list) == errSecSuccess,
      let keys = list as? [SecKeychain], keys.count == 1, CFEqual(keys[0], selected),
      SecKeychainGetPath(selected, &count, &name) == errSecSuccess, count < name.count,
      let resolved = realpath(String(cString: name), nil)
    else { return false }
    defer { free(resolved) }
    return String(cString: resolved) == home + "/Library/Keychains/login.keychain-db"
      && SecKeychainLock(selected) == errSecSuccess
      && SecKeychainGetStatus(selected, &status) == errSecSuccess
      && status & SecKeychainStatus(kSecUnlockStateStatus) == 0
  }
}

// The fixture is only usable inside test_vault.py's disposable mounted HOME.
umask(0o077)
let env = ProcessInfo.processInfo.environment
guard let home = env["HOME"], home.hasPrefix("/private/tmp/bamboo-vault-test."),
  home.hasSuffix("/browser-storage-v1/mounted/home"), !home.contains(".."),
  let root = env["BAMBOO_BROWSER_STORAGE_DATA_ROOT"],
  root + "/browser-storage-v1/mounted/home" == home
else { exit(64) }

do {
  let password = FileHandle.standardInput.readDataToEndOfFile()
  try ProfileVault.prepare(home: home, password: password)
} catch {
  exit(65)
}

if CommandLine.arguments.contains("--supervisor") {
  do {
    let kernel = URL(fileURLWithPath: home).appendingPathComponent("kernel")
    try FileManager.default.createDirectory(at: kernel, withIntermediateDirectories: true)
    let secret = try VaultSecret.load(in: kernel)
    guard secret.count == 32, try VaultSecret.load(in: kernel) == secret else { exit(66) }
  } catch {
    exit(67)
  }
}

if CommandLine.arguments.contains("--lock") {
  let fixture: any TestLock.Type = IsolatedLogin.self
  guard fixture.lock(home: home) else { exit(68) }
}
