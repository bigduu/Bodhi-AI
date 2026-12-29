import Foundation

extension Dictionary where Key == String, Value == Any {
  // Foundation can bridge JSON booleans and floats to integers. Serde's u64
  // does not accept either spelling for a conversation revision.
  func unsigned(_ key: String) -> UInt64? {
    guard let number = self[key] as? NSNumber,
      CFGetTypeID(number) != CFBooleanGetTypeID(),
      !["f", "d"].contains(String(cString: number.objCType))
    else { return nil }
    return UInt64(number.stringValue)
  }

  func uuid(_ key: String) -> String? {
    guard let value = text(key), let uuid = UUID(uuidString: value),
      value == uuid.uuidString.lowercased(), value != "00000000-0000-0000-0000-000000000000"
    else { return nil }
    return value
  }
}

// Bamboo 2026.12.41, SideChat::belongs_to. A title, metadata_version or
// root-mode epoch is not a conversation revision. Never transplant a generation
// from the attached file into Main or try to repair a stale side record.
struct SideChatSource {
  let birth: String
  let revision: UInt64
  let epoch, project: String?

  init(_ main: Object, _ runtime: Object?) throws {
    guard let id = main.text("id"), let created = main.text("created_at") else {
      throw HandoffError.conflict
    }
    let lifetime = try Self.birthToken(id, created)
    let reset = try Self.ledger(main, lifetime)
    let owner = try Self.project(main)
    let metadata = main.object("metadata")
    if metadata["side_chat_clear_epoch"] != nil && metadata.uuid("side_chat_clear_epoch") == nil {
      throw HandoffError.conflict
    }
    var roots = [main]
    if let runtime {
      // Runtime can supply the active project. Main alone owns the clear epoch.
      guard try Self.project(runtime) == owner else { throw HandoffError.conflict }
      roots.append(runtime)
    }
    if main["_bamboo_main_authority"] != nil {
      let header = main.object("_bamboo_main_authority")
      let payload = header.object("payload")
      guard header.unsigned("version") == (reset == nil ? 1 : 3),
        payload.text("project_id") == owner, !payload.has("project_id") || owner != nil,
        payload.object("authority_identity").text("kind") == "ordinary"
      else { throw HandoffError.conflict }
      roots.append(payload)
    }
    for root in roots {
      guard root.text("id") == id, root.text("created_at") == created,
        root.text("kind") == "root", root.text("root_session_id") == id,
        !root.has("parent_session_id"), !root.has("parent_created_at"),
        !root.has("spawn_depth") || root.unsigned("spawn_depth") == 0,
        !root.has("authority_identity")
          || (root.object("authority_identity") as? [String: String]) == ["kind": "ordinary"],
        try Self.ledger(root, lifetime) == reset
      else { throw HandoffError.conflict }
    }
    birth = lifetime
    revision = main.object("conversation_reset").unsigned("conversation_revision") ?? 0
    epoch = metadata.text("side_chat_clear_epoch")
    project = owner
  }

  private static func project(_ session: Object) throws -> String? {
    var project: String?
    for key in ["metadata", "runtime_metadata"] where session.has(key) {
      guard let plane = session[key] as? Object else { throw HandoffError.conflict }
      if plane.has("project_id") {
        guard let id = plane.text("project_id"), !id.isEmpty, project == nil || project == id
        else { throw HandoffError.conflict }
        project = id
      }
    }
    return project
  }

  // Chrono serializes the stored UTC instant with Z but to_rfc3339() uses
  // +00:00. Preserve all nanoseconds instead of round-tripping through Date.
  private static func timestamp(_ stored: String?) -> String? {
    guard let stored, stored.last == "Z", stored.utf8.count <= 30,
      stored.range(
        of: #"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]{1,9})?Z$"#,
        options: .regularExpression) != nil
    else { return nil }
    let second = String(stored.prefix(19))
    let formatter = ISO8601DateFormatter()
    guard let instant = formatter.date(from: second + "Z"),
      formatter.string(from: instant) == second + "Z"
    else { return nil }
    var digits = String(stored.dropFirst(20).dropLast())
    while digits.last == "0" { digits.removeLast() }
    while !digits.count.isMultiple(of: 3) { digits.append("0") }
    return second + (digits.isEmpty ? "" : "." + digits) + "+00:00"
  }

  private static func birthToken(_ id: String, _ created: String) throws -> String {
    guard let instant = timestamp(created) else { throw HandoffError.conflict }
    let prefix = "bamboo.root-mode-birth.v1\0\(id)\0\(instant)\0"
    return ProfileFiles.digest(Data((prefix + #"{"kind":"ordinary"}"#).utf8))
  }

  // Mirrors ConversationResetState::valid_for. Zero is encoded only by
  // absence. Require the entire ledger, including its receipts, to agree.
  private static func ledger(_ owner: Object, _ birth: String) throws -> Data? {
    guard owner["conversation_reset"] != nil else { return nil }
    let state = owner.object("conversation_reset")
    guard state.count == 3, state.unsigned("schema_version") == 1,
      let revision = state.unsigned("conversation_revision"), revision > 0,
      let receipts = state["receipts"] as? [Object], (1...8).contains(receipts.count)
    else { throw HandoffError.conflict }
    var last: UInt64?
    for row in receipts {
      guard row.count == 7, row.text("birth_token") == birth,
        ComponentRelease.hex(row.text("expected_snapshot_sha256") ?? ""),
        let previous = row.unsigned("previous_revision"), previous < UInt64.max,
        last == nil || last == previous, row.unsigned("conversation_revision") == previous + 1,
        let retained = row.unsigned("retained_system_messages"), retained <= 1,
        timestamp(row.text("reset_at")) != nil,
        let operation = row.text("operation_id"), operation.hasPrefix("\(previous):"),
        let id = UUID(uuidString: String(operation.suffix(36))),
        id.uuidString != "00000000-0000-0000-0000-000000000000",
        operation == "\(previous):\(id.uuidString.lowercased())"
      else { throw HandoffError.conflict }
      last = previous + 1
    }
    guard revision == last else { throw HandoffError.conflict }
    return try JSONSerialization.data(withJSONObject: state, options: [.sortedKeys])
  }
}
