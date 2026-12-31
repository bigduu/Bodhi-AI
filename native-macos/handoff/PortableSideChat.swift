import Foundation

// Only checked, terminal records may enter a snapshot. The file is copied
// byte-for-byte, including replay identities. Never carry a cached model context,
// a progress preview, transport configuration or a side-chat writer lease.
struct PortableSideChat {
  // SideChat has no on-disk schema version. Admit only writers checked against
  // this decoder, in addition to the exact engine and component pair pins.
  static let reviewedWriters: Set<String> = ["2026.12.41", "2026.12.42"]

  private var allowed: Bool
  private var references = Set<Data>()
  private var seen = Set<Data>()
  var portable: Bool { allowed && references == seen }

  init(_ data: Data, main: Object, runtime: Object?, ordinaryRoot: Bool) throws {
    guard !data.starts(with: [0xEF, 0xBB, 0xBF]), !data.contains(0),
      String(data: data, encoding: .utf8) != nil
    else { throw HandoffError.unsupported }
    let record = try ProfileFiles.object(data)
    guard let turns = record["turns"] as? [Object], !turns.isEmpty else {
      throw HandoffError.unsupported
    }
    guard record.count == 8, record.uuid("id") != nil,
      let lifetime = record.text("source_birth"), ComponentRelease.hex(lifetime),
      let revision = record.unsigned("source_revision"),
      record["source_project"] is NSNull || Self.present(record.text("source_project")),
      record["source_clear_epoch"] is NSNull || record.uuid("source_clear_epoch") != nil,
      let context = record["context"] as? [String],
      let model = record["model"] as? Object,
      Self.present(model.text("provider")), Self.present(model.text("model")),
      model.count == 2
        || (model.count == 3
          && ["none", "low", "medium", "high", "xhigh", "max"].contains(
            model.text("reasoning_effort") ?? ""))
    else { throw HandoffError.unsupported }

    var fields = record.count + model.count
    var previous: String?
    var ids = Set<String>()
    for (index, turn) in turns.enumerated() {
      guard turn.count == 7, let id = turn.uuid("id"), ids.insert(id).inserted,
        let status = turn.text("status"),
        ["completed", "failed", "stopped", "interrupted"].contains(status)
          || (status == "running" && index == turns.count - 1),
        let retry = turn["retry"] as? NSNumber, CFGetTypeID(retry) == CFBooleanGetTypeID(),
        Self.present(turn.text("message"), max: 4096),
        let answer = turn.text("answer"), answer.utf8.count <= 16 * 1024,
        status == "completed" ? Self.present(answer) : answer.isEmpty
      else { throw HandoffError.unsupported }
      fields += turn.count
      if retry.boolValue {
        // A retry replaces the failed last turn. Its predecessor is the
        // retired attempt, not a second copy of the previous visible turn.
        guard let retired = turn.uuid("previous_turn_id"), ids.insert(retired).inserted else {
          throw HandoffError.unsupported
        }
      } else if let previous {
        guard turn.text("previous_turn_id") == previous else { throw HandoffError.unsupported }
      } else if !(turn["previous_turn_id"] is NSNull) {
        throw HandoffError.unsupported
      }
      previous = id
      if !(turn["quote"] is NSNull) {
        guard let quote = turn["quote"] as? Object, quote.count == 2,
          let source = quote.text("message_id"), Self.present(source),
          Self.present(quote.text("text"), max: 4096)
        else { throw HandoffError.unsupported }
        fields += quote.count
        references.insert(Data(source.utf8))
      }
    }
    guard Self.hasUniqueFields(data, fields) else { throw HandoffError.unsupported }
    allowed = false
    let running = turns.last?.text("status") == "running"
    guard ordinaryRoot else {
      if running { throw HandoffError.pending }
      return
    }
    let source = try SideChatSource(main, runtime)
    // Bamboo stops publishing to a replaced source. The old last turn can remain
    // "running" on disk even after its independent lease was released. Only a
    // proven generation mismatch can exclude that record instead of blocking.
    guard lifetime == source.birth, revision == source.revision,
      record.text("source_project") == source.project,
      record.text("source_clear_epoch") == source.epoch
    else { return }
    if running { throw HandoffError.pending }
    allowed = context.isEmpty
  }

  private static func present(_ text: String?, max: Int = .max) -> Bool {
    guard let text, text.utf8.count <= max else { return false }
    return !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }

  // Foundation coalesces duplicate keys and accepts trailing commas. We copy
  // the original bytes, so every JSON member must have survived the closed
  // schema above. Count separators outside string values, including escapes.
  private static func hasUniqueFields(_ data: Data, _ expected: Int) -> Bool {
    var fields = 0
    var quoted = false
    var escape = false
    var comma = false
    for byte in data {
      if quoted {
        if escape {
          escape = false
        } else if byte == 92 {
          escape = true
        } else if byte == 34 {
          quoted = false
        }
      } else if ![9, 10, 13, 32].contains(byte) {
        // The one numeric field is a u64. Foundation normalizes -0 to 0.
        if byte == 45 { return false }
        if comma && (byte == 93 || byte == 125) { return false }
        if byte == 34 { quoted = true }
        if byte == 58 { fields += 1 }
        comma = byte == 44
      }
    }
    return fields == expected && !quoted
  }

  // checked_quote accepts a user's selection, not necessarily the raw
  // Markdown bytes. The exact message ID must still name one visible row.
  mutating func observe(_ row: Object) {
    guard allowed, !references.isEmpty, let id = row.text("id") else { return }
    let key = Data(id.utf8)
    guard references.contains(key) else { return }
    let meta = row.object("metadata")
    guard seen.insert(key).inserted,
      let role = row.text("role"), role == "user" || role == "assistant",
      Self.present(row.text("content")), meta["hidden_from_ui"] as? Bool != true,
      meta["bamboo_context_block"] == nil
    else {
      allowed = false
      return
    }
    if role == "user" {
      let resumes = [
        "child_completion_resume", "retry_resume", "conclusion_with_options_resume",
        "clarification_resume", "gold_continue_resume", "gold_goal_resume",
      ]
      let marker = meta.object("session_message")
      let source = marker.object("source")
      let body = marker.object("body")
      let subsystem = source.text("subsystem")
      let instruction = body.text("instruction")
      let internalNotice =
        (subsystem == "supervised_root_outcome"
          && (instruction == "supervised_root_outcome_v1"
            || instruction == "managed_root_blocker_v1"))
        || (subsystem == "supervisor_approval_handoff"
          && instruction == "supervisor_approval_handoff_v1")
      if resumes.contains(meta.text("runtime_kind") ?? "")
        || (internalNotice && marker.text("id") == id && source.text("type") == "runtime"
          && marker.text("kind") == "runtime_instruction"
          && body.text("type") == "runtime_instruction")
      {
        allowed = false
      }
    }
  }
}
