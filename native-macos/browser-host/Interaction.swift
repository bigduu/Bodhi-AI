import Foundation

private struct Point {
  let x: Double
  let y: Double
  init(_ x: Double?, _ y: Double?, _ tab: Tab) throws {
    guard let x, let y, x >= 0, y >= 0, x < Double(tab.width), y < Double(tab.height) else {
      throw Fault.invalid
    }
    self.x = x
    self.y = y
  }
}

// Only fixed DOM operations run in a CDP isolated world. Page-owned globals
// cannot change the locator, file bytes, role queries or selected options.
private let locator = #"""
  function (request) {
    const {action,selector,target,values,text,filename,mime_type,data_base64} = request;
    const one = (items) => {
      if(items.length !== 1) throw new Error(items.length ? "many" : "none");
      return items[0];
    };
    try {
      const doc = target?.frame_selector ? one(document.querySelectorAll(target.frame_selector)).contentDocument : document;
      if(!doc) return {error:"none"};
      const norm = s => (s ?? "").replace(/\s+/g," ").trim();
      const match = (s,q) => target.exact === false ? norm(s).toLowerCase().includes(norm(q).toLowerCase()) : norm(s) === norm(q);
      const labelled = node => Array.from(node.labels||[],label=>label.textContent).join(" ");
      const label = node => node.getAttribute("aria-label") ||
        (node.getAttribute("aria-labelledby")||"").split(" ").map(id=>doc.getElementById(id)?.textContent).join(" ").trim() ||
        labelled(node);
      const role = n => n.getAttribute("role") || ({
        BUTTON:"button", A:n.hasAttribute("href")?"link":"", TEXTAREA:"textbox",
        SELECT:n.multiple?"listbox":"combobox", OPTION:"option", IMG:"img", UL:"list", LI:"listitem",
        INPUT:({checkbox:"checkbox", radio:"radio", search:"searchbox",submit:"button",button:"button",range:"slider",number:"spinbutton"})[n.type] || "textbox"
      })[n.tagName] || (/^H[1-6]$/.test(n.tagName)?"heading":"");
      let node;
      if(selector) node=one(doc.querySelectorAll(selector));
      else {
        const all=Array.from(doc.querySelectorAll("body,body *")).filter(n=>n.getClientRects().length && !n.closest("[hidden],[aria-hidden=true]"));
        if(target.kind==="label") node=one(all.filter(n=>label(n) && match(label(n),target.value)));
        else if(target.kind==="role") node=one(all.filter(n=>role(n)===target.role && (target.name===undefined ||
          match(label(n)||n.alt||n.innerText||n.value||n.title,target.name))));
        else if(target.kind==="text") {
          const found=all.filter(n=>match(n.textContent,target.value));
          node=one(found.filter(n=>!found.some(child=>child!==n&&n.contains(child))));
        } else return {error:"none"};
      }
      if(node.matches(":disabled") || !node.isConnected) return {error:"none"};
      if(action==="select_option") {
        if(node.tagName!=="SELECT" || !node.multiple && values.length>1 ||
           !values.every(v=>Array.from(node.options).some(o=>o.value===v && !o.matches(":disabled")))) return {error:"none"};
        for(const option of node.options) option.selected=values.includes(option.value);
        node.dispatchEvent(new Event("input",{bubbles:true}));
        node.dispatchEvent(new Event("change",{bubbles:true}));
        return {selected_values:Array.from(node.selectedOptions,o=>o.value)};
      }
      if(action==="set_file_input") {
        if(node.tagName!=="INPUT" || node.type!=="file") return {error:"none"};
        const transfer=new DataTransfer();
        transfer.items.add(new File([Uint8Array.from(atob(data_base64),c=>c.charCodeAt(0))],filename,{type:mime_type}));
        node.files=transfer.files;
        node.dispatchEvent(new Event("input",{bubbles:true}));
        node.dispatchEvent(new Event("change",{bubbles:true}));
        return {};
      }
      if(action==="fill_selector" || action==="press_selector") {
        node.focus();
        if(node.ownerDocument.activeElement!==node) return {error:"none"};
        if(action==="fill_selector") {
          if(node.readOnly) return {error:"none"};
          if(node.isContentEditable) {
            const range=doc.createRange(); range.selectNodeContents(node);
            const selection=doc.getSelection(); selection.removeAllRanges(); selection.addRange(range);
          } else if(node.tagName==="TEXTAREA" || node.tagName==="INPUT" && ["text","search","email","password","tel","url","number"].includes(node.type)) node.select();
          else return {error:"none"};
        }
        return {};
      }
      node.scrollIntoView({block:"nearest",inline:"nearest",behavior:"instant"});
      const rect=node.getBoundingClientRect();
      let x=rect.left+rect.width/2, y=rect.top+rect.height/2;
      if(!node.contains(doc.elementFromPoint(x,y))) return {error:"none"};
      if(doc!==document) {
        const frame=doc.defaultView.frameElement;
        const bounds=frame.getBoundingClientRect();
        x+=bounds.left+frame.clientLeft; y+=bounds.top+frame.clientTop;
        if(document.elementFromPoint(x,y)!==frame) return {error:"none"};
      }
      return {x,y};
    } catch(e) { return {error:e.message==="many"?"many":"none"} }
  }
  """#

extension Scope {
  private func resolve(_ tab: Tab, _ action: String, _ request: Object) throws -> Object {
    var data = request
    data["action"] = action
    guard
      let world = try chrome.call(
        "Page.createIsolatedWorld", ["frameId": tab.target], in: tab.session)["executionContextId"]
        as? Int
    else { throw Fault.stale }
    try check(request)
    let response = try chrome.call(
      "Runtime.callFunctionOn",
      [
        "executionContextId": world,
        "functionDeclaration": locator, "arguments": [["value": data]], "returnByValue": true,
      ], in: tab.session)
    guard let result = (response["result"] as? Object)?["value"] as? Object else {
      throw Fault.failed
    }
    if let error = result["error"] as? String {
      throw error == "many" ? Fault.ambiguous : Fault.missing
    }
    return result
  }

  // CDP does not pass through AppKit's key binding interpretation. Supply
  // the missing edit command on keyDown so Blink can respect preventDefault.
  private func editCommand(_ key: String, _ flags: Int) throws -> String? {
    let modifier = flags & 7
    let shift = flags & 8 != 0
    let letter = key.lowercased()
    // Clipboard operations belong to the focused native client alone.
    if (modifier & 6 != 0 && ["c", "v", "x"].contains(letter))
      || (key == "Insert" && (modifier & 2 != 0 || shift)) || (key == "Delete" && shift)
      || ["copy", "paste", "cut"].contains(letter)
    { throw Fault.unsupported }
    if modifier == 4 || modifier == 2 {
      if letter == "a" && !shift { return "SelectAll" }
      if letter == "z" { return shift ? "Redo" : "Undo" }
    }
    let movement: String
    switch (modifier, key) {
    case (4, "ArrowLeft"): movement = "MoveToBeginningOfLine"
    case (4, "ArrowRight"): movement = "MoveToEndOfLine"
    case (4, "ArrowUp"): movement = "MoveToBeginningOfDocument"
    case (4, "ArrowDown"): movement = "MoveToEndOfDocument"
    case (4, "Backspace"): return "DeleteToBeginningOfLine"
    case (1, "ArrowLeft"): movement = "MoveWordLeft"
    case (1, "ArrowRight"): movement = "MoveWordRight"
    case (1, "Backspace"): return "DeleteWordBackward"
    case (1, "Delete"): return "DeleteWordForward"
    default: return nil
    }
    return shift ? movement + "AndModifySelection" : movement
  }

  private func key(_ tab: Tab, _ name: String) throws {
    var parts = name.components(separatedBy: "+")
    guard let value = parts.popLast(), !value.isEmpty, value.utf8.count <= 32 else {
      throw Fault.invalid
    }
    var flags = 0
    for part in parts {
      guard let bit = ["Alt": 1, "Control": 2, "Meta": 4, "Shift": 8, "ControlOrMeta": 4][part]
      else { throw Fault.invalid }
      flags |= bit
    }
    let known = [
      "Enter": 13, "Backspace": 8, "Delete": 46, "Tab": 9, "Space": 32, "Escape": 27,
      "ArrowLeft": 37, "ArrowRight": 39, "ArrowUp": 38, "ArrowDown": 40, "Home": 36, "End": 35,
      "PageUp": 33, "PageDown": 34, "Insert": 45,
    ]
    let vk = known[value] ?? (value.utf8.count == 1 ? Int(value.uppercased().utf8.first ?? 0) : 0)
    var data: Object = [
      "key": value == "Space" ? " " : value, "modifiers": flags,
      "windowsVirtualKeyCode": vk, "type": "keyDown",
    ]
    if let command = try editCommand(value, flags) { data["commands"] = [command] }
    if flags & 7 == 0 {
      if value == "Enter" {
        data["text"] = "\r"
      } else if value == "Space" {
        data["text"] = " "
      } else if value.count == 1 {
        data["text"] = flags & 8 != 0 ? value.uppercased() : value
      }
    }
    try chrome.call("Input.dispatchKeyEvent", data, in: tab.session)
    data.removeValue(forKey: "text")
    data.removeValue(forKey: "commands")
    data["type"] = "keyUp"
    try chrome.call("Input.dispatchKeyEvent", data, in: tab.session)
  }

  func interact(_ tab: Tab, _ command: String, _ args: Object) throws -> Object {
    let action = command == "input" ? args["kind"] as? String ?? "" : command
    func point(_ data: Object, _ prefix: String = "") throws -> Point {
      try Point(data[prefix + "x"] as? Double, data[prefix + "y"] as? Double, tab)
    }
    func coordinates(_ name: String) throws -> Point {
      guard let s = args[name] as? String else { throw Fault.invalid }
      return try point(resolve(tab, action, ["selector": s, "expected_epoch": epoch]))
    }
    func mouse(_ kind: String, _ at: Point, _ button: String = "none", _ mask: Int = 0) throws {
      var data: Object = ["type": kind, "x": at.x, "y": at.y, "button": button, "buttons": mask]
      if kind == "mouseWheel" {
        data["deltaX"] = args["delta_x"] as? Double ?? 0
        data["deltaY"] = args["delta_y"] as? Double ?? 0
      } else if kind != "mouseMoved" {
        data["clickCount"] = 1
      }
      try chrome.call("Input.dispatchMouseEvent", data, in: tab.session)
    }
    switch action {
    case "hover_at", "hover_selector", "drag_selector", "drag_at", "click_selector", "click",
      "scroll":
      let button = args["button"] as? String ?? "left"
      guard let mask = ["left": 1, "right": 2, "middle": 4][button] else { throw Fault.invalid }
      let start: Point
      if action == "drag_selector" {
        start = try coordinates("source_selector")
      } else if action.hasSuffix("_selector") {
        start = try point(resolve(tab, action, args))
      } else {
        start = try point(args)
      }
      try check(args)
      try mouse("mouseMoved", start)
      if action.hasPrefix("hover") { break }
      try check(args)
      if action == "scroll" {
        try mouse("mouseWheel", start)
        break
      }
      try mouse("mousePressed", start, button, mask)
      var destination = start
      do {
        if action.hasPrefix("drag") {
          try check(args)
          destination =
            action == "drag_selector" ? try coordinates("target_selector") : try point(args, "to_")
          for step in 1...8 {
            try check(args)
            let t = Double(step) / 8
            try mouse(
              "mouseMoved",
              Point(
                start.x + (destination.x - start.x) * t, start.y + (destination.y - start.y) * t,
                tab), button, mask)
          }
        }
      } catch {
        try? mouse("mouseReleased", start, button)
        throw error
      }
      try mouse("mouseReleased", destination, button)
    case "fill_selector", "type":
      guard let text = args["text"] as? String else { throw Fault.invalid }
      if action == "fill_selector" {
        _ = try resolve(tab, action, args)
        try check(args)
      }
      if text.isEmpty && action == "fill_selector" {
        try key(tab, "Backspace")
      } else {
        try chrome.call("Input.insertText", ["text": text], in: tab.session)
      }
    case "key", "press_selector":
      guard let name = args["key"] as? String else { throw Fault.invalid }
      if args["selector"] != nil || args["target"] != nil {
        _ = try resolve(tab, action, args)
        try check(args)
      }
      try key(tab, name)
    case "select_option":
      guard let values = args["values"] as? [String], (1...16).contains(values.count),
        values.allSatisfy({ $0.utf8.count <= 512 })
      else { throw Fault.invalid }
      return try resolve(tab, action, args)
    case "download": return try download(tab, args)
    case "set_file_input":
      guard
        Set(args.keys) == ["selector", "filename", "mime_type", "data_base64", "expected_epoch"],
        let name = args["filename"] as? String, !name.isEmpty, name.count <= 128, name != ".",
        name != "..",
        name.rangeOfCharacter(from: .controlCharacters.union(CharacterSet(charactersIn: "/\\:")))
          == nil,
        let mime = args["mime_type"] as? String, mime.utf8.count <= 128,
        mime.range(of: "^[A-Za-z0-9!#$&^_.+-]+/[A-Za-z0-9!#$&^_.+-]+$", options: .regularExpression)
          != nil,
        let data = args["data_base64"] as? String, let bytes = Data(base64Encoded: data),
        bytes.count <= 1_048_576, bytes.base64EncodedString() == data
      else { throw Fault.invalid }
      return try resolve(tab, action, args)
    default: throw Fault.unsupported
    }
    return [:]
  }
}
