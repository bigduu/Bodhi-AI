import CryptoKit
import Darwin
import Foundation
import Security

// Grant has already checked the mount and exclusive browser profile lease.
// No Security call can run until both Foundation and the environment select
// that same private home. Chromium uses the file-based login keychain there.
enum ProfileVault {
  static func prepare(home: String, password: Data, allowCreation: Bool = true) throws {
    let env = ProcessInfo.processInfo.environment
    guard password.count == 32,
      let root = env["BAMBOO_BROWSER_STORAGE_DATA_ROOT"],
      let profile = env["BAMBOO_BROWSER_PROFILE_DIR"],
      let volume = env["BAMBOO_BROWSER_STORAGE_VOLUME_UUID"], UUID(uuidString: volume) != nil,
      env["HOME"] == home, env["CFFIXED_USER_HOME"] ?? home == home,
      home == root + "/browser-storage-v1/mounted/home"
    else { throw Fault.unavailable }
    let mounted = root + "/browser-storage-v1/mounted"
    let disk = try directory(mounted)
    _ = try directory(home, device: disk.st_dev)
    var fs = statfs()
    guard statfs(home, &fs) == 0,
      matches(&fs.f_fstypename, "apfs"), matches(&fs.f_mntonname, mounted),
      setenv("CFFIXED_USER_HOME", home, 0) == 0,
      privatePath(NSHomeDirectory(), matches: home)
    else { throw Fault.unavailable }
    let identity = try URL(fileURLWithPath: mounted).resourceValues(forKeys: [.volumeUUIDStringKey])
    guard identity.volumeUUIDString?.lowercased() == volume.lowercased() else {
      throw Fault.unavailable
    }
    let existing = try existingProfile(profile, mounted: mounted, device: disk.st_dev)
    let mayCreate = !existing && allowCreation
    let library = home + "/Library"
    let keys = library + "/Keychains"
    for path in [library, keys] {
      if mayCreate, mkdir(path, 0o700) != 0, errno != EEXIST { throw Fault.unavailable }
      _ = try directory(path, device: disk.st_dev)
    }
    try checkPreferences(library + "/Preferences", device: disk.st_dev)
    let store: any FileKeychain.Type = LoginKeychain.self
    try store.prepare(
      path: keys + "/login.keychain", device: disk.st_dev, password: password, mayCreate: mayCreate)
  }

  private static func checkPreferences(_ path: String, device: dev_t) throws {
    var info = stat()
    if lstat(path, &info) != 0 {
      guard errno == ENOENT else { throw Fault.unavailable }
      return
    }
    _ = try directory(path, device: device)
    if lstat(path + "/com.apple.security.plist", &info) != 0 {
      guard errno == ENOENT else { throw Fault.unavailable }
      return
    }
    guard info.st_mode & S_IFMT == S_IFREG, info.st_mode & 0o7133 == 0,
      info.st_nlink == 1, info.st_dev == device, info.st_uid == geteuid()
    else { throw Fault.unavailable }
  }

  // Never initialize a replacement keychain for an existing Chromium profile.
  // Walk the parents first so a dangling link cannot impersonate a missing file.
  private static func existingProfile(_ profile: String, mounted: String, device: dev_t) throws
    -> Bool
  {
    let parent = mounted + "/profiles"
    let name = (profile as NSString).lastPathComponent
    var info = stat()
    guard !name.isEmpty, name != ".", name != "..", profile == parent + "/" + name,
      lstat(parent, &info) == 0, info.st_mode & S_IFMT == S_IFDIR, info.st_dev == device,
      info.st_uid == geteuid(), info.st_mode & 0o022 == 0
    else { throw Fault.unavailable }
    _ = try directory(profile, device: device)
    if lstat(profile + "/native-v1", &info) != 0 {
      guard errno == ENOENT else { throw Fault.unavailable }
      return false
    }
    guard info.st_mode & S_IFMT == S_IFDIR, info.st_dev == device, info.st_uid == geteuid(),
      info.st_mode & 0o022 == 0
    else { throw Fault.unavailable }
    return true
  }

  private static func matches<T>(_ field: inout T, _ value: String) -> Bool {
    withUnsafeBytes(of: &field) { $0.prefix { $0 != 0 }.elementsEqual(value.utf8) }
  }
}

// Foundation can shorten /private/tmp to /tmp. Do not accept arbitrary aliases.
private func privatePath(_ path: String, matches expected: String) -> Bool {
  if path.utf8.elementsEqual(expected.utf8) { return true }
  guard path.hasPrefix("/tmp/"), ("/private" + path).utf8.elementsEqual(expected.utf8),
    let resolved = realpath(path, nil)
  else { return false }
  defer { free(resolved) }
  return String(cString: resolved).utf8.elementsEqual(expected.utf8)
}

// SecItem cannot create or unlock a file keychain. Confine the legacy SDK
// declarations to this implementation, leaving all other warnings enabled.
private protocol FileKeychain {
  static func prepare(path: String, device: dev_t, password: Data, mayCreate: Bool) throws
}

private enum LoginKeychain: FileKeychain {
  private static func file(_ path: String, device: dev_t) throws -> ino_t? {
    var info = stat()
    if lstat(path, &info) != 0 {
      guard errno == ENOENT else { throw Fault.unavailable }
      return nil
    }
    guard info.st_mode & S_IFMT == S_IFREG, info.st_mode & 0o7777 == 0o600,
      info.st_uid == geteuid(), info.st_nlink == 1, info.st_dev == device
    else { throw Fault.unavailable }
    return info.st_ino
  }

  @available(macOS, deprecated: 10.10)
  private static func verify(_ keychain: SecKeychain, password: Data, creating: Bool) throws {
    // Never store the file password inside the profile. A scoped authentication
    // code also verifies the supplied seed when the keychain is already open.
    let service = "com.bamboo.desktop.browser.profile.v1"
    let challenge = Data(service.utf8)
    let key = SymmetricKey(data: password)
    let item: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: service,
      kSecAttrAccount as String: "profile",
      kSecAttrSynchronizable as String: false,
    ]
    if creating {
      var add = item
      add[kSecUseKeychain as String] = keychain
      add[kSecValueData as String] = Data(
        HMAC<SHA256>.authenticationCode(for: challenge, using: key))
      guard SecItemAdd(add as CFDictionary, nil) == errSecSuccess else { throw Fault.unavailable }
    }
    var query = item
    query[kSecMatchSearchList as String] = [keychain]
    query[kSecReturnData as String] = true
    query[kSecMatchLimit as String] = kSecMatchLimitOne
    var result: CFTypeRef?
    guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
      let code = result as? Data,
      HMAC<SHA256>.isValidAuthenticationCode(code, authenticating: challenge, using: key)
    else { throw Fault.unavailable }
  }

  @available(macOS, deprecated: 10.10)
  static func prepare(path: String, device: dev_t, password: Data, mayCreate: Bool) throws {
    let database = path + "-db"
    let original = try file(database, device: device)
    guard original != nil || mayCreate, try file(path, device: device) == nil else {
      throw Fault.unavailable
    }

    func check(_ key: SecKeychain) throws {
      var name = [CChar](repeating: 0, count: Int(PATH_MAX))
      var count = UInt32(name.count)
      guard SecKeychainGetPath(key, &count, &name) == errSecSuccess, count < name.count,
        privatePath(String(cString: name), matches: database)
      else { throw Fault.unavailable }
    }

    func userDomain() throws -> SecKeychain? {
      var key: SecKeychain?
      var list: CFArray?
      let status = SecKeychainCopyDomainDefault(.user, &key)
      guard SecKeychainCopyDomainSearchList(.user, &list) == errSecSuccess,
        let keys = list as? [SecKeychain]
      else { throw Fault.unavailable }
      if status == errSecNoDefaultKeychain, key == nil, keys.isEmpty { return nil }
      guard status == errSecSuccess, let key, keys.count == 1 else { throw Fault.unavailable }
      try check(key)
      try check(keys[0])
      return key
    }

    func unlocked(_ key: SecKeychain) throws -> Bool {
      var status = SecKeychainStatus()
      guard SecKeychainGetStatus(key, &status) == errSecSuccess else { throw Fault.unavailable }
      return status & SecKeychainStatus(kSecUnlockStateStatus) != 0
    }

    var interactive = DarwinBoolean(false)
    guard SecKeychainGetUserInteractionAllowed(&interactive) == errSecSuccess,
      SecKeychainSetUserInteractionAllowed(false) == errSecSuccess
    else { throw Fault.unavailable }
    defer { _ = SecKeychainSetUserInteractionAllowed(interactive.boolValue) }
    // File keychain passwords must be canonical UTF-8. Keep the random seed
    // binary on the launch channel, including any embedded NUL.
    var encoded = password.base64EncodedData()
    defer { encoded.resetBytes(in: 0..<encoded.count) }
    try encoded.withUnsafeBytes { bytes in
      guard let secret = bytes.baseAddress else { throw Fault.unavailable }
      let size = UInt32(bytes.count)
      let current = try userDomain()
      if let original {
        guard let current, try file(database, device: device) == original else {
          throw Fault.unavailable
        }
        if try !unlocked(current) {
          // macOS 26.6 can report errSecAuthFailed for login.keychain-db even
          // after unlocking the file. Require unlocked status AND a verified
          // item in that exact keychain in both cases, never status alone.
          let code = SecKeychainUnlock(current, size, secret, true)
          guard code == errSecSuccess || code == errSecAuthFailed else { throw Fault.unavailable }
        }
      } else {
        var created: SecKeychain?
        guard current == nil, try file(database, device: device) == nil,
          SecKeychainCreate(path, size, secret, false, nil, &created) == errSecSuccess, let created
        else { throw Fault.unavailable }
        try check(created)
      }
      guard let after = try file(database, device: device), original == nil || original == after,
        try file(path, device: device) == nil, let selected = try userDomain(),
        try unlocked(selected)
      else { throw Fault.unavailable }
      try verify(selected, password: password, creating: original == nil)
      guard try userDomain() != nil else { throw Fault.unavailable }
    }
  }
}
