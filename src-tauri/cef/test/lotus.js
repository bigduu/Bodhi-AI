// AppKit can run this test on a locked build machine. Only the fixture page
// simulates foreground visibility. Record whether that was necessary.
if (document.hidden) {
  Object.defineProperty(document, "hidden", {
    get: () => false,
    configurable: true,
  });
  window.__simVisible = true;
  document.dispatchEvent(new Event("visibilitychange"));
}
void (async () => {
  const session = window.__testSessionId;
  const report = new URL(window.__testReport);
  if (
    report.protocol !== "http:" ||
    !["localhost", "127.0.0.1", "[::1]"].includes(report.hostname) ||
    report.username ||
    report.password
  )
    throw Error("Expected local test endpoint");
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const visible = (node) =>
    !!(node?.getClientRects().length && !node.closest("[hidden],[inert]"));
  const one = (selector) =>
    [...document.querySelectorAll(selector)].find(visible);
  const wait = async (stage, fn, timeout = 15000) => {
    const until = Date.now() + timeout;
    for (;;) {
      const result = fn();
      if (result) return result;
      if (Date.now() >= until) throw Error(stage);
      await sleep(75);
    }
  };
  const send = async (fields) => {
    const result = {
      session,
      width: innerWidth,
      height: innerHeight,
      dpr: devicePixelRatio,
      ...fields,
    };
    window.__testResult = result;
    await fetch(report.href, {
      method: "POST",
      credentials: "omit",
      mode: "no-cors",
      headers: { "Content-Type": "text/plain" },
      body: JSON.stringify(result),
    });
  };
  try {
    if (!session || typeof session !== "string")
      throw Error("Missing session ID");
    localStorage.setItem("bodhi_onboarded_v1", "1");
    localStorage.setItem("lotus_next_last_session", session);
    const id = CSS.escape(session);
    const current = () =>
      one(
        `[data-sidebar-session="${id}"] [data-sidebar-session-open],[data-sidebar-pinned-session="${id}"] [data-sidebar-session-open],[data-sidebar-session-shortcut="${id}"]`,
      );
    const row = await wait("session list", current);
    if (row.getAttribute("aria-current") !== "page") row.click();
    await wait(
      "session selection",
      () => current()?.getAttribute("aria-current") === "page",
    );
    await sleep(200);
    const panel = () => one("#right-workbench");
    if (!panel())
      (
        await wait("workbench trigger", () =>
          one('button[aria-controls="right-workbench"]'),
        )
      ).click();
    await wait("workbench", panel);
    const tab = () =>
      one(
        '#right-workbench [data-workbench-tab-handle^="browser:"] ~ [role="tab"]',
      );
    const launch = () =>
      one(
        '#right-workbench button[title="输入网址后打开"],#right-workbench button[title="Enter a URL to open"]',
      );
    await wait(
      "browser launcher or tab",
      () =>
        launch() ||
        tab() ||
        one(
          '#right-workbench button[aria-label="打开工作面板标签页"],#right-workbench button[aria-label="Open workbench tab"]',
        ),
    );
    if (!tab() && !one("[data-browser-toolbar]")) {
      if (launch()) launch().click();
      else {
        one(
          '#right-workbench button[aria-label="打开工作面板标签页"],#right-workbench button[aria-label="Open workbench tab"]',
        ).click();
        const item = await wait("browser menu", () =>
          [...document.querySelectorAll('[role="menuitem"]')].find(
            (node) =>
              visible(node) &&
              /^(浏览器|Browser)$/i.test(node.textContent.trim()),
          ),
        );
        item.focus();
        item.dispatchEvent(
          new KeyboardEvent("keydown", {
            key: "Enter",
            bubbles: true,
            cancelable: true,
          }),
        );
        item.dispatchEvent(
          new KeyboardEvent("keyup", {
            key: "Enter",
            bubbles: true,
            cancelable: true,
          }),
        );
      }
    }
    const first = await wait("browser tab", tab);
    if (first.getAttribute("aria-selected") !== "true") {
      first.focus();
      first.click();
      first.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "Enter",
          bubbles: true,
          cancelable: true,
        }),
      );
      first.dispatchEvent(
        new KeyboardEvent("keyup", {
          key: "Enter",
          bubbles: true,
          cancelable: true,
        }),
      );
    }
    await wait(
      "selected browser tab",
      () => tab()?.getAttribute("aria-selected") === "true",
    );
    const slot = await wait("native slot", () => one("[data-browser-native]"));
    await sleep(1150);
    if (!visible(slot) || slot.querySelector('[role="alert"]'))
      throw Error("native unavailable");
    const { x, y, width, height } = one(
      "[data-browser-viewport]",
    ).getBoundingClientRect();
    const tabId = tab()
      .closest("[data-workbench-tab]")
      .querySelector("[data-workbench-tab-handle]")
      .getAttribute("data-workbench-tab-handle")
      .slice(8);
    await send({
      ok: true,
      tabId,
      fixtureVisibility: !!window.__simVisible,
      hidden: document.hidden,
      rect: { x, y, width, height },
    });
  } catch (error) {
    await send({
      ok: false,
      error: String(error.message).slice(0, 120),
      sessions: document.querySelectorAll("[data-sidebar-session]").length,
      tabs: document.querySelectorAll("[data-workbench-tab]").length,
      panel: !!one("#right-workbench"),
      native: !!one("[data-browser-native]"),
      legacy: !!one("[data-browser-viewport] img"),
    });
  }
})();
