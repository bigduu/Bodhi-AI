import Foundation

extension Dictionary where Key == String, Value == Any {
  func object(_ key: String) -> Object { self[key] as? Object ?? [:] }
  func has(_ key: String) -> Bool { self[key] != nil && !(self[key] is NSNull) }
  func text(_ key: String) -> String? { self[key] as? String }

  fileprivate func requireStopped() throws {
    let state = object("agent_runtime_state")
    let meta = object("metadata")
    let typed = object("runtime_metadata")
    let cursor = typed.object("session_inbox_admission")
    for record in [self, meta, typed, state] {
      let waits = [
        "pending_question", "pending_permission", "pending_permission_since",
        "suspension", "managed_task_blocker", "execute.pending_turn_message_id",
        "chat.queued_ingress.v1", "execute.startup_handoff_at",
        "waiting_for_children", "waiting_for_bash", "waiting_for_conditions",
      ]
      for key in waits where record.has(key) && (record[key] as? Bool) != false {
        throw HandoffError.pending
      }
      for key in [
        "has_pending_question", "pending_timeout_handoff", "pending_material_run",
        "delivery_watch_hint",
      ] where record[key] as? Bool == true {
        throw HandoffError.pending
      }
      if record.has("pending_injected_messages"),
        (record["pending_injected_messages"] as? [Any])?.isEmpty != true,
        record.text("pending_injected_messages") != "[]"
      {
        throw HandoffError.pending
      }
      if record.has("last_run_status"),
        !["completed", "cancelled", "error", "timeout", "skipped"].contains(
          record.text("last_run_status") ?? "")
      {
        throw HandoffError.pending
      }
      if record.object("plan_mode").text("status") == "awaiting_approval" {
        throw HandoffError.pending
      }
    }
    // A finished child retains its launch generation as deduplication evidence.
    // Only a terminal status can disarm a durable launch intent for transfer.
    if typed.has("child_auto_run_launch_intent_generation"),
      typed.text("last_run_status") == nil && meta.text("last_run_status") == nil
    {
      throw HandoffError.pending
    }
    guard
      !has("agent_runtime_state")
        || ["idle", "completed", "cancelled", "failed"].contains(state.text("status") ?? ""),
      (state.object("tools")["active_tool_calls"] as? Int ?? 0) == 0,
      (state.object("children")["active_children"] as? Int ?? 0) == 0,
      (cursor["last_observed_sequence"] as? UInt64 ?? 0)
        <= (cursor["last_admitted_sequence"] as? UInt64 ?? 0)
    else { throw HandoffError.pending }
  }

  // Preserve permissions only for an ordinary, human-approved conversation.
  // Do not rewrite an authority proof, unlock a disabled role or grant a mode.
  fileprivate func portable(projectIDs: Set<String>) -> Bool {
    for record in [
      self, object("_bamboo_main_authority").object("payload"),
      object("metadata"), object("runtime_metadata"), object("agent_runtime_state"),
    ] {
      if record.has("project_id"), !projectIDs.contains(record.text("project_id") ?? "") {
        return false
      }
      if record.has("authority_identity"),
        record.object("authority_identity").text("kind") != "ordinary"
      {
        return false
      }
      if record.has("supervisor_management") || record.has("supervised_root_outcomes")
        || record["root_orchestration_only"] as? Bool == true
        || record["bypass_permissions"] as? Bool == true
        || record["no_human_approver"] as? Bool == true
        || (record["root_tool_authority_revision"] as? Int ?? 0) != 0
        || (record["root_mode_transition_epoch"] as? Int ?? 0) != 0
      {
        return false
      }
      for key in ["permission_mode", "permission.effective_mode", "permission.requested_mode"]
      where record.has(key) && record.text(key) != "default" { return false }
    }
    return true
  }
}

struct PortableHistory: Encodable {
  private(set) var sessions = 0, projects = 0, attachments = 0
  private(set) var excludedSessions = 0, excludedProjects = 0, excludedAttachments = 0
  private(set) var files: [String: FileStamp] = [:]
  // Keep excluded identities and derived hints in the comparison, never in the transfer.
  private var observations: [String: FileStamp] = [:]
  // Derive counts from the same evidence used by the token. Do not change the
  // encoded history of profiles with no side chats (including older receipts).
  private static func isSideChat(_ path: String) -> Bool {
    guard path.hasSuffix("/side-chat.json") else { return false }
    let parts = path.split(separator: "/")
    return parts.first == "sessions"
      && (parts.count == 3 || (parts.count == 5 && parts[2] == "children"))
  }
  var sideChats: Int { files.keys.filter(Self.isSideChat).count }
  var excludedSideChats: Int { observations.keys.filter(Self.isSideChat).count }
  var partial: Bool {
    excludedSessions + excludedProjects + excludedAttachments + excludedSideChats > 0
  }
  var bytes: Int64 { files.values.reduce(0) { $0 + $1.bytes } }
  func fingerprint() throws -> String { ProfileFiles.digest(try ProfileFiles.encode(self)) }

  private static func component(_ name: String) throws {
    guard !name.isEmpty, name.utf8.count <= 255,
      name.utf8.allSatisfy({
        (48...57).contains($0) || (65...90).contains($0)
          || (97...122).contains($0) || $0 == 45 || $0 == 95
      })
    else { throw HandoffError.unsafe }
  }

  private mutating func read(_ root: URL, _ path: String) throws -> Object {
    let data = try ProfileFiles.read(root.appendingPathComponent(path))
    observations[path] = FileStamp(bytes: Int64(data.count), sha256: ProfileFiles.digest(data))
    return try ProfileFiles.object(data)
  }

  private mutating func include(_ paths: [String]) {
    for path in paths { files[path] = observations.removeValue(forKey: path) }
  }

  private mutating func checkActivity(_ root: URL) throws {
    for path in [
      ".runtime-task-transactions", ".session-copy-transactions", ".session-version-migrations",
    ] {
      guard try ProfileFiles.entries(root.appendingPathComponent(path), optional: true).isEmpty
      else {
        throw HandoffError.pending
      }
    }
    guard try !ProfileFiles.exists(root.appendingPathComponent(".sessions-index-recovery")) else {
      throw HandoffError.pending
    }
    for id in try ProfileFiles.entries(root.appendingPathComponent("workflow-runs"), optional: true)
    {
      try Self.component(id)
      let path = "workflow-runs/\(id)"
      let files = try ProfileFiles.entries(root.appendingPathComponent(path))
      guard files.contains("snapshot.json"), !files.contains(where: { $0.hasSuffix(".tmp") }) else {
        throw HandoffError.pending
      }
      let run = try read(root, "\(path)/snapshot.json")
      guard run.text("run_id") == id,
        ["succeeded", "failed", "cancelled"].contains(run.text("status") ?? "")
      else { throw HandoffError.pending }
    }
    if try ProfileFiles.exists(root.appendingPathComponent("schedules.json")) {
      let schedule = try read(root, "schedules.json")
      guard let records = schedule["run_records"] as? Object else { throw HandoffError.unsupported }
      for record in records.values {
        guard let row = record as? Object,
          ["success", "failed", "skipped", "missed", "cancelled"].contains(row.text("status") ?? "")
        else { throw HandoffError.pending }
      }
    }
    if try ProfileFiles.exists(root.appendingPathComponent("sessions.json")) {
      let index = try read(root, "sessions.json")
      guard let rows = index["sessions"] as? Object, index["rebuild_in_progress"] as? Bool != true
      else {
        throw HandoffError.pending
      }
      for value in rows.values {
        guard let row = value as? Object else { throw HandoffError.unsupported }
        try row.requireStopped()
      }
    }
  }

  private mutating func inspectProjects(_ root: URL) throws -> Set<String> {
    var included = Set<String>()
    let names = try ProfileFiles.entries(root.appendingPathComponent("projects"))
    for name in names where !["index.json", ".index.lock", ".registry.lock"].contains(name) {
      try Self.component(name)
      let path = "projects/\(name)/project.json"
      let lock = root.appendingPathComponent("projects/\(name)/.project.lock")
      let claim = try ProfileFiles.exists(lock) ? ProfileFiles.claim(lock) : nil
      defer { withExtendedLifetime(claim) {} }
      let project = try read(root, path)
      guard project.text("id") == name else { throw HandoffError.conflict }
      // settings.json, skills, memory, commands, manager state and backups stay
      // with the original. Bamboo derives index.json and revision state on open.
      if project["schema_version"] as? Int == 3 && !project.has("project_manager") {
        included.insert(name)
        include([path])
        projects += 1
      } else {
        excludedProjects += 1
      }
    }
    return included
  }

  // Check all queues, including those on excluded trees. Only final receipts and
  // sequence watermarks survive. Never replay a queued request or an intent.
  private mutating func inspectInbox(_ root: URL, _ path: String) throws -> [String] {
    let inbox = "\(path)/inbox"
    var kept: [String] = []
    for name in try ProfileFiles.entries(root.appendingPathComponent(inbox), optional: true) {
      let item = "\(inbox)/\(name)"
      switch name {
      case ".session-inbox.lock": continue
      case "new", "cur", "dead", "corrupt":
        guard try ProfileFiles.entries(root.appendingPathComponent(item)).isEmpty else {
          throw HandoffError.pending
        }
      case "generation", "activation-generation", "interrupt-generation":
        let data = try ProfileFiles.read(root.appendingPathComponent(item), maxBytes: 256)
        if UInt64(
          String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines))
          == nil
        {
          let watermark = try ProfileFiles.object(data)
          guard name != "generation", watermark["version"] as? Int == 3,
            watermark["generation"] is UInt64
          else { throw HandoffError.pending }
        }
        observations[item] = FileStamp(bytes: Int64(data.count), sha256: ProfileFiles.digest(data))
        kept.append(item)
      case "admitted":
        for filename in try ProfileFiles.entries(root.appendingPathComponent(item)) {
          guard filename.hasSuffix(".json") else { throw HandoffError.pending }
          try Self.component(String(filename.dropLast(5)))
          let file = "\(item)/\(filename)"
          let doc = try read(root, file)
          guard doc.has("admitted_at"), doc.has("semantic_digest"), doc.has("generation") else {
            throw HandoffError.pending
          }
          kept.append(file)
        }
      default: throw HandoffError.pending
      }
    }
    return kept
  }

  private mutating func inspectSession(
    _ root: URL, path: String, id: String,
    rootID: String, members: Set<String>, projectIDs: Set<String>
  ) throws -> (paths: [String], attachments: Int, portable: Bool) {
    let main = try read(root, "\(path)/session.json")
    guard main.text("id") == id, let birth = main.text("created_at") else {
      throw HandoffError.conflict
    }
    try main.requireStopped()
    var supported = main["session_version"] as? Int == 2 && main.portable(projectIDs: projectIDs)
    if supported {
      guard main.text("root_session_id") == rootID,
        main.text("kind") == (rootID == id ? "root" : "child"),
        rootID == id
          ? !main.has("parent_session_id") : members.contains(main.text("parent_session_id") ?? "")
      else { throw HandoffError.conflict }
    }

    var kept = try inspectInbox(root, path)
    kept.append("\(path)/session.json")
    let items = try ProfileFiles.entries(root.appendingPathComponent(path))
    var runtime: Object?
    for name in [
      "runtime.json", "metadata.json", "actor-authority.json", "actor-authority.initialized.json",
      "root-tool-authority.json", ".actor-tree-revision.json",
    ] where items.contains(name) {
      let file = "\(path)/\(name)"
      let record = try read(root, file)
      switch name {
      case "actor-authority.json":
        let actor = record.object("actor")
        guard actor.text("actor_id") == id, actor.text("session_created_at") == birth else {
          throw HandoffError.conflict
        }
        guard ["cold", "failed", "retired"].contains(actor.text("state") ?? ""),
          !record.has("activation")
            || ["succeeded", "cancelled", "failed"].contains(
              record.object("activation").text("status") ?? "")
        else { throw HandoffError.pending }
        if actor.has("placement_intent") || actor.has("policy_revision") { supported = false }
      case "actor-authority.initialized.json":
        guard record.text("actor_id") == id, record.text("session_created_at") == birth else {
          throw HandoffError.conflict
        }
      case ".actor-tree-revision.json":
        guard record.text("root_id") == rootID, record.text("root_created_at") == birth else {
          throw HandoffError.conflict
        }
      default:
        if name == "runtime.json" { runtime = record }
        guard record.text("id") == id, record.text("created_at") == birth else {
          throw HandoffError.conflict
        }
        if name == "root-tool-authority.json" && record.text("state") != "committed" {
          throw HandoffError.pending
        }
        try record.requireStopped()
        if !record.portable(projectIDs: projectIDs) { supported = false }
      }
      kept.append(file)
    }
    if items.contains("actor-authority.initialized.json") && !items.contains("actor-authority.json")
    {
      throw HandoffError.conflict
    }
    let attachments = try ProfileFiles.entries(
      root.appendingPathComponent("\(path)/attachments"), optional: true)
    var attachmentIDs = Set<String>()
    for name in attachments {
      let parts = name.split(separator: ".", omittingEmptySubsequences: false)
      guard parts.count == 2 else { throw HandoffError.unsafe }
      for part in parts { try Self.component(String(part)) }
      let file = "\(path)/attachments/\(name)"
      guard attachmentIDs.insert(String(parts[0])).inserted else { throw HandoffError.conflict }
      observations[file] = try ProfileFiles.stream(root.appendingPathComponent(file))
      kept.append(file)
    }
    let sidePath = "\(path)/side-chat.json"
    var side: PortableSideChat?
    if try ProfileFiles.exists(root.appendingPathComponent(sidePath)) {
      guard items.contains("side-chat.json") else { throw HandoffError.unsafe }
      guard PortableSideChat.reviewedWriters.contains(Sidecar.version) else {
        throw HandoffError.version
      }
      let data = try ProfileFiles.read(
        root.appendingPathComponent(sidePath), maxBytes: 2 * 1024 * 1024)
      observations[sidePath] = FileStamp(
        bytes: Int64(data.count), sha256: ProfileFiles.digest(data))
      side = try PortableSideChat(
        data, main: main, runtime: runtime, ordinaryRoot: supported && id == rootID)
    }
    func verifyMessage(_ row: Object) throws {
      side?.observe(row)
      let prefix = "bamboo-attachment://\(id)/"
      for item in row["content_parts"] as? [Object] ?? [] {
        guard let url = item.object("image_url").text("url"), url.hasPrefix("bamboo-attachment://")
        else { continue }
        guard url.hasPrefix(prefix), attachmentIDs.contains(String(url.dropFirst(prefix.count)))
        else {
          throw HandoffError.conflict
        }
      }
    }
    let messages = main.object("messages")
    if let uuid = messages.text("_bamboo_jsonl_v1") {
      try Self.component(uuid)
      let file = "\(path)/session.messages-\(uuid).jsonl"
      let stamp = try ProfileFiles.stream(root.appendingPathComponent(file), message: verifyMessage)
      guard stamp.bytes == messages["bytes"] as? Int64, stamp.sha256 == messages.text("sha256")
      else {
        throw HandoffError.conflict
      }
      observations[file] = stamp
      kept.append(file)
    } else if let inline = main["messages"] as? [Object] {
      try inline.forEach(verifyMessage)
    } else {
      throw HandoffError.unsupported
    }
    if side?.portable == true { kept.append(sidePath) }
    return (kept, attachments.count, supported)
  }

  init(_ root: URL) throws {
    try checkActivity(root)
    let projectIDs = try inspectProjects(root)
    var seen = Set<String>()
    for rootID in try ProfileFiles.entries(root.appendingPathComponent("sessions")) {
      try Self.component(rootID)
      let directory = "sessions/\(rootID)"
      let children = try ProfileFiles.entries(
        root.appendingPathComponent("\(directory)/children"), optional: true)
      let ids = [rootID] + children
      let members = Set(ids)
      var kept: [String] = []
      var count = 0
      var supported = true
      for id in ids {
        try Self.component(id)
        guard seen.insert(id).inserted else { throw HandoffError.conflict }
        let path = id == rootID ? directory : "\(directory)/children/\(id)"
        let result = try inspectSession(
          root, path: path, id: id, rootID: rootID, members: members, projectIDs: projectIDs)
        supported = supported && result.portable
        kept.append(contentsOf: result.paths)
        count += result.attachments
      }
      if supported {
        include(kept)
        sessions += ids.count
        attachments += count
      } else {
        excludedSessions += ids.count
        excludedAttachments += count
      }
    }
  }
}
