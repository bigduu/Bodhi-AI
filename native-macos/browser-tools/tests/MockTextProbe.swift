// Exercise the real isolated-world query with the fixture's CDP responder.
extension Chromium {
  func probe(_ probe: TextProbe, _ tab: Tab, current: () -> Bool) throws -> Object {
    try probe.read(tab, current: current, exchange: call)
  }
}
