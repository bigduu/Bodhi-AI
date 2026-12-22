import Darwin
import Foundation
import Security

// The supervisor is the only component that can access this app's credential
// in the signed-in user's keychain. The profile keeps just the opaque account ID.
enum VaultSecret {
  enum Failure: Error { case identity, unavailable, invalid }

  private static func account(at path: String) throws -> String? {
    let input = open(path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK)
    if input < 0 {
      if errno == ENOENT { return nil }
      throw Failure.identity
    }
    defer { close(input) }
    var info = stat()
    var bytes = [UInt8](repeating: 0, count: 37)
    guard fstat(input, &info) == 0, info.st_uid == geteuid(), info.st_nlink == 1,
      info.st_mode & S_IFMT == S_IFREG, info.st_mode & 0o7777 == 0o600,
      Darwin.read(input, &bytes, 37) == 36,
      let id = String(bytes: bytes.prefix(36), encoding: .utf8),
      UUID(uuidString: id)?.uuidString == id
    else { throw Failure.identity }
    return id
  }

  private static func publish(_ id: String, at path: String) throws {
    let stage = path + "." + UUID().uuidString
    let out = open(stage, O_CREAT | O_EXCL | O_WRONLY | O_CLOEXEC | O_NOFOLLOW, 0o600)
    guard out >= 0 else { throw Failure.identity }
    defer {
      close(out)
      unlink(stage)
    }
    guard id.withCString({ Darwin.write(out, $0, 36) }) == 36, fsync(out) == 0,
      renamex_np(stage, path, UInt32(RENAME_EXCL)) == 0
    else { throw Failure.identity }
  }

  static func load(in kernel: URL) throws -> Data {
    let path = kernel.appendingPathComponent("browser-vault-id").path
    let store: any AppCredential.Type = DefaultKeychain.self
    if let id = try account(at: path) {
      // A missing or inaccessible item must not replace an existing credential.
      return try store.password(id, create: false)
    }
    // A missing account ID must not rotate the secret for a restored profile.
    let mount = kernel.deletingLastPathComponent().appendingPathComponent(
      "browser-storage-v1/mounted")
    // The browser has already rejected any existing native profile without
    // its database before asking for this credential.
    let database = mount.appendingPathComponent("home/Library/Keychains/login.keychain-db")
    var info = stat()
    guard lstat(database.path, &info) != 0, errno == ENOENT else { throw Failure.identity }
    let id = UUID().uuidString
    let secret = try store.password(id, create: true)
    try publish(id, at: path)
    return secret
  }
}

private protocol AppCredential {
  static func password(_ id: String, create: Bool) throws -> Data
}

// SecItem otherwise searches every keychain. Limit lookup and creation to
// one unlocked user-domain keychain and never change the system's preferences.
private enum DefaultKeychain: AppCredential {
  @available(macOS, deprecated: 10.10)
  static func password(_ id: String, create: Bool) throws -> Data {
    var selected: SecKeychain?
    var status = SecKeychainStatus()
    guard SecKeychainSetUserInteractionAllowed(false) == errSecSuccess,
      SecKeychainCopyDomainDefault(.user, &selected) == errSecSuccess, let selected,
      SecKeychainGetStatus(selected, &status) == errSecSuccess,
      status & SecKeychainStatus(kSecUnlockStateStatus) != 0
    else { throw VaultSecret.Failure.unavailable }
    var attributes: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: "com.bamboo.desktop.browser.v1",
      kSecAttrAccount as String: id,
      kSecAttrSynchronizable as String: false,
    ]
    if !create {
      attributes[kSecMatchSearchList as String] = [selected]
      attributes[kSecReturnData as String] = true
      attributes[kSecMatchLimit as String] = kSecMatchLimitOne
      var item: CFTypeRef?
      guard SecItemCopyMatching(attributes as CFDictionary, &item) == errSecSuccess,
        let data = item as? Data, data.count == 32
      else { throw VaultSecret.Failure.invalid }
      return data
    }
    var secret = Data(count: 32)
    guard
      secret.withUnsafeMutableBytes({ buf in
        SecRandomCopyBytes(kSecRandomDefault, buf.count, buf.baseAddress!)
      }) == errSecSuccess
    else { throw VaultSecret.Failure.unavailable }
    attributes[kSecUseKeychain as String] = selected
    attributes[kSecAttrLabel as String] = "Bamboo Browser"
    attributes[kSecValueData as String] = secret
    guard SecItemAdd(attributes as CFDictionary, nil) == errSecSuccess else {
      throw VaultSecret.Failure.unavailable
    }
    return secret
  }
}
