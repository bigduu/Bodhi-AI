import Foundation

// Query the renderer's actual text range. No DOM mutation, text mirror, or field
// contents in the CDP reply. Coordinates are CSS pixels in the top viewport.
let caretExpression = #"""
  (() => {
    let root = document, proto = Document.prototype;
    let left = 0, top = 0, scaleX = 1, scaleY = 1;
    for (let depth = 0; depth < 24; depth++) {
      // A named form can shadow document.activeElement.
      const el = Reflect.get(proto, 'activeElement', root);
      if (!el) return null;
      if (el.shadowRoot?.activeElement) {
        root = el.shadowRoot;
        proto = ShadowRoot.prototype;
        continue;
      }
      const box = el.getBoundingClientRect();
      if (!box.width || !box.height) return null;
      const sx = box.width / el.offsetWidth, sy = box.height / el.offsetHeight;
      if (el.localName === 'iframe' || el.localName === 'frame') {
        // Respect the origin boundary. An inaccessible frame has no contentDocument.
        root = el.contentDocument;
        if (!root) return null;
        proto = Document.prototype;
        left += (box.left + el.clientLeft * sx) * scaleX;
        top += (box.top + el.clientTop * sy) * scaleY;
        scaleX *= sx;
        scaleY *= sy;
        continue;
      }

      const single = el.localName === 'input';
      let rect, trailingBreak = false;
      if (single || el.localName === 'textarea') {
        if (el.disabled || el.readOnly ||
            (single && !['text','search','tel','url','password','email','number'].includes(el.type)))
          return null;
        const pos = el.selectionDirection === 'backward' ? el.selectionStart : el.selectionEnd;
        if (pos !== null && el.createValueRange) {
          const measure = start => {
            const range = el.createValueRange(start, pos);
            try { return range.getBoundingClientRect(); }
            finally { range.disconnect(); }
          };
          rect = measure(pos);
          // At a final line break Chromium gives the preceding line's end.
          // Check just the last glyph's geometry, without reading the value.
          if (!single && pos > 0 && pos === el.textLength && rect.height) {
            const last = measure(pos - 1);
            trailingBreak = last.width === 0 && last.top === rect.top;
          }
        }
      } else if (el.isContentEditable) {
        const selection = proto.getSelection.call(root);
        if (!selection?.focusNode || !el.contains(selection.focusNode)) return null;
        const range = el.ownerDocument.createRange();
        range.setStart(selection.focusNode, selection.focusOffset);
        range.collapse(true);
        rect = range.getBoundingClientRect();
      } else return null;

      // Empty controls and empty contenteditable lines can have no glyph box.
      const style = getComputedStyle(el);
      if (style.visibility !== 'visible') return null;
      const px = key => parseFloat(style[key]) || 0;
      const line = px('lineHeight') || px('fontSize') * 1.2;
      const rtl = style.direction === 'rtl';
      const start = box.left + (px('borderLeftWidth') + px('paddingLeft')) * sx;
      const end = box.right - (px('borderRightWidth') + px('paddingRight')) * sx;
      const align = style.textAlign;
      const right = align === 'right' || (align === 'start' && rtl) || (align === 'end' && !rtl);
      let x = align === 'center' ? (start + end) / 2 : right ? end : start;
      let y = single ? box.top + (box.height - line * sy) / 2
                     : box.top + (el.clientTop + px('paddingTop')) * sy;
      let height = line * sy;
      if (rect?.height) {
        if (!trailingBreak) x = rect.left;
        y = rect.top + (trailingBreak ? line * sy : 0);
        height = rect.height;
      }
      return {x: left + x * scaleX, y: top + y * scaleY, height: height * scaleY};
    }
    return null;
  })()
  """#

extension Scope {
  func textCaret(after action: String) -> Object? {
    // Never run script on the recurring frame capture or frame lease paths.
    switch action {
    case "state", "input", "click", "click_selector", "drag_at", "drag_selector", "scroll",
      "type", "key", "press_selector", "fill_selector", "viewport", "navigate", "history",
      "tab_activate", "tab_create", "tab_close", "dialog_respond": break
    default: return nil
    }
    guard let tab = active, (try? browserURL(tab.address)) != nil else { return nil }
    let generation = epoch, frame = sequence, document = tab.document
    func current() -> Bool {
      !retired && active === tab && !tab.navigating && tab.dialog == nil && epoch == generation
        && frame == sequence && document == tab.document
    }
    guard let response = try? chrome.probe(.caret, tab, current: current),
      response["exceptionDetails"] == nil,
      let result = response["result"] as? Object, let value = result["value"] as? Object,
      Set(value.keys) == ["x", "y", "height"]
    else { return nil }
    func coordinate(_ key: String) -> Double? {
      guard BrowserPolicy.bool(value[key]) == nil, let n = value[key] as? Double, n.isFinite
      else { return nil }
      return n
    }
    guard let x = coordinate("x"), let y = coordinate("y"), let height = coordinate("height"),
      x >= 0, x < Double(tab.width), y >= 0, height > 0, y + height <= Double(tab.height)
    else { return nil }
    return ["x": x, "y": y, "height": height]
  }
}
