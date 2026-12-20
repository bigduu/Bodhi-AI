import Darwin
import Foundation

// Page-realm browser_eval is a distinct, root-authorized operation. Install in
// the main document before its scripts run, with no bindings into the host.
// Only a bounded string crosses CDP. Page-owned serialization hooks, getters
// and thrown values never become host diagnostics.
private func evaluationSource(_ key: String) throws -> String {
  let encoded = try JSONEncoder().encode(key)
  let name = String(decoding: encoded, as: UTF8.self)
  return #"""
    (() => {
      "use strict";
      if (globalThis !== top) return;
      const root = globalThis, evaluate = root.eval, stringify = JSON.stringify;
      const own = Object.hasOwn, descriptor = Object.getOwnPropertyDescriptor;
      const prototype = Object.getPrototypeOf, plain = Object.prototype, keys = Object.keys;
      const create = Object.create, setPrototype = Object.setPrototypeOf;
      const array = Array.isArray, finite = Number.isFinite, integer = Number.isSafeInteger;
      const Seen = WeakSet, seenHas = Seen.prototype.has, add = Seen.prototype.add, drop = Seen.prototype.delete;
      const apply = Reflect.apply, unit = String.prototype.charCodeAt;
      const failure = '{"ok":false}', stale = '{"ok":false,"stale":true}';
      const bounded = (s, limit) => {
        let bytes = 0;
        for (let i = 0; i < s.length; i++) {
          const point = apply(unit, s, [i]);
          if (point < 128) bytes++;
          else if (point < 2048) bytes += 2;
          else if (point >= 0xd800 && point <= 0xdbff &&
                   (apply(unit, s, [i+1]) & 0xfc00) === 0xdc00) { i++; bytes += 4; }
          else bytes += 3;
          if (bytes > limit) return false;
        }
        return true;
      };
      const run = async (source, expected) => {
        try {
          if (root.location.href !== expected) return stale;
          const value = await (0,evaluate)(source);
          const seen = new Seen();
          let entries = 0, units = 0;
          const copy = (item, depth) => {
            if (++entries > 256 || depth > 8) throw null;
            if (item === null || typeof item === "boolean" || finite(item)) return item;
            if (typeof item === "string") {
              units += item.length;
              if (units > 65536) throw null;
              return item;
            }
            if (typeof item !== "object" || apply(seenHas, seen, [item])) throw null;
            apply(add, seen, [item]);
            const list = array(item);
            if (!list && prototype(item) !== plain && prototype(item) !== null) throw null;
            const names = list ? null : keys(item);
            const length = list ? item.length : names.length;
            if (!integer(length) || length < 0 || length > 64) throw null;
            const result = list ? setPrototype([], null) : create(null);
            for (let i = 0; i < length; i++) {
              const k = list ? i : names[i];
              if (!list && k.length > 256) throw null;
              const field = descriptor(item, k);
              if (!field || !own(field, "value")) throw null;
              result[k] = copy(field.value, depth+1);
            }
            apply(drop, seen, [item]);
            return result;
          };
          const response = create(null);
          response.value = copy(value, 0);
          if (!bounded(stringify(response.value), 65536)) return failure;
          response.observed_url = root.location.href;
          if (response.observed_url !== expected) return stale;
          response.ok = true;
          const serialized = stringify(response);
          return bounded(serialized, 75000) ? serialized : failure;
        } catch { return failure; }
      };
      Object.defineProperty(root, \#(name), {value: run});
    })()
    """#
}

private func verifiedValue(_ serialized: String, url: String) throws -> Any {
  guard serialized.utf8.count <= 75000,
    let reply = try? BrowserPolicy.json(Data(serialized.utf8)) as? Object
  else { throw Fault.failed }
  if BrowserPolicy.bool(reply["stale"]) == true { throw Fault.stale }
  guard BrowserPolicy.bool(reply["ok"]) == true, let value = reply["value"] else {
    throw Fault.failed
  }
  guard let observed = reply["observed_url"] as? String, observed.utf8.elementsEqual(url.utf8)
  else { throw Fault.stale }
  var entries = 0
  var units = 0
  func validate(_ item: Any, _ depth: Int) throws {
    entries += 1
    guard depth <= 8 && entries <= 256 else { throw Fault.failed }
    switch item {
    case is NSNull: return
    case let number as NSNumber where number.doubleValue.isFinite: return
    case let string as String:
      units += string.utf16.count
      guard units <= 65536 else { throw Fault.failed }
    case let array as [Any] where array.count <= 64:
      for element in array { try validate(element, depth + 1) }
    case let dict as Object where dict.count <= 64:
      for (key, element) in dict {
        guard key.utf16.count <= 256 else { throw Fault.failed }
        try validate(element, depth + 1)
      }
    default: throw Fault.failed
    }
  }
  try validate(value, 0)
  let data = try JSONSerialization.data(
    withJSONObject: value, options: [.fragmentsAllowed, .withoutEscapingSlashes])
  guard data.count <= 65536 else { throw Fault.failed }
  return value
}

extension Scope {
  func setupEvaluation(_ tab: Tab) throws {
    let script = try evaluationSource(tab.evaluationKey)
    try chrome.call("Page.addScriptToEvaluateOnNewDocument", ["source": script], in: tab.session)
    // Only initialize the host's pristine blank document immediately. An
    // already-loaded popup has run untrusted code and must navigate first.
    let target = try chrome.call("Target.getTargetInfo", ["targetId": tab.target])
    guard let info = target["targetInfo"] as? Object, info["targetId"] as? String == tab.target,
      info["openerId"] == nil, info["url"] as? String == "about:blank"
    else { return }
    let initial = try chrome.call(
      "Runtime.evaluate",
      [
        "expression": script, "silent": true, "returnByValue": true,
      ], in: tab.session)
    guard initial["exceptionDetails"] == nil else { throw Fault.failed }
  }

  func evaluate(_ tab: Tab, _ args: Object) throws -> Object {
    guard Set(args.keys) == ["code", "expected_epoch", "expected_url"],
      let code = args["code"] as? String, code.utf8.count <= 8192,
      !code.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
      let url = args["expected_url"] as? String, (1...8192).contains(url.utf8.count),
      url == "about:blank" || (try? browserURL(url)) != nil
    else { throw Fault.invalid }
    let popup = popupVersion
    let document = tab.document
    let session = tab.session
    func unchanged() throws {
      try check(args)
      guard active === tab, !retired, tab.dialog == nil, !tab.navigating,
        popupVersion == popup, tab.document == document, tab.address.utf8.elementsEqual(url.utf8)
      else { throw Fault.stale }
    }
    try unchanged()
    // A remote function handle belongs to one execution context. Navigating
    // between the checks cannot run the source in a replacement document.
    let key = String(decoding: try JSONEncoder().encode(tab.evaluationKey), as: UTF8.self)
    let lookup = try chrome.call(
      "Runtime.evaluate",
      [
        "expression": "this[" + key + "]", "silent": true, "returnByValue": false,
      ], in: session, timeout: 1)
    try unchanged()
    guard lookup["exceptionDetails"] == nil, let helper = lookup["result"] as? Object,
      helper["type"] as? String == "function", let object = helper["objectId"] as? String
    else { throw Fault.failed }
    // Release before the final page check. The CDP round trip can itself
    // deliver navigation or popup events that invalidate this result.
    func release() {
      _ = try? chrome.call("Runtime.releaseObject", ["objectId": object], in: session, timeout: 0.4)
    }
    let result: Object
    do {
      result = try chrome.call(
        "Runtime.callFunctionOn",
        [
          "objectId": object,
          "functionDeclaration": "function(source, expected) { return this(source, expected) }",
          "arguments": [["value": code], ["value": url]], "awaitPromise": true,
          "returnByValue": true, "silent": true,
        ], in: session, timeout: 3.5)
    } catch {
      release()
      try unchanged()
      throw error
    }
    usleep(25_000)
    release()
    if chrome.uncertain { throw Fault.uncertain }
    try unchanged()
    guard result["exceptionDetails"] == nil, let value = result["result"] as? Object,
      value["type"] as? String == "string", let text = value["value"] as? String
    else { throw Fault.failed }
    let verified = try verifiedValue(text, url: url)
    try unchanged()
    return ["page_epoch": epoch, "active_tab_id": tab.id, "url": url, "value": verified]
  }
}
