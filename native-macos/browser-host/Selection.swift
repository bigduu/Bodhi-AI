import Foundation

// Run only for an explicit local copy request. No page-owned JS functions,
// clipboard commands, selectors or caller-supplied expressions are involved.
let readSelection = #"""
  function(limit) {
    let doc = document, root = doc;
    for (let i = 0; i < 32; ++i) {
      // Named form controls can shadow properties of HTMLDocument.
      const proto = root === doc ? Document.prototype : ShadowRoot.prototype;
      const node = Reflect.get(proto, "activeElement", root);
      if (node?.shadowRoot?.activeElement) {
        root = node.shadowRoot;
        continue;
      }
      if (node?.matches("iframe, frame")) {
        doc = node.contentDocument;
        if (!doc) return null;
        root = doc;
        continue;
      }
      if (node && getComputedStyle(node).webkitTextSecurity !== "none") return null;
      let text;
      if (node?.matches("input, textarea")) {
        if (node.matches("input") && !["text","search","tel","url","number","email"].includes(node.type))
          return null;
        const start = node.selectionStart, end = node.selectionEnd;
        if (start != null && end != null) {
          if (end - start > limit) return null;
          text = node.value.slice(start, end);
        } else text = Document.prototype.getSelection.call(doc)?.toString() || "";
      } else {
        // A blurred control or closed shadow root may leave a collapsed
        // document Selection whose string still reflects the hidden field.
        const selected = proto.getSelection.call(root);
        text = selected && !selected.isCollapsed ? selected.toString() : "";
      }
      return text.length <= limit && new TextEncoder().encode(text).length <= limit ? text : null;
    }
    return null;
  }
  """#

extension Scope {
  func selection(_ tab: Tab) throws -> String {
    let before = epoch, document = tab.document
    func current() -> Bool {
      !retired && active === tab && epoch == before && tab.document == document
        && !tab.navigating && tab.dialog == nil
    }
    let response = try chrome.probe(.selection, tab, current: current)
    guard response["exceptionDetails"] == nil,
      let text = (response["result"] as? Object)?["value"] as? String
    else { throw BrowserToolError.forbidden }
    return text
  }
}
