(() => {
  let locale = "en-US";
  let messages;
  let pending = Promise.resolve();
  const mirrors = { "gh-proxy": "gh-proxy.com", "gh-fast": "ghfast.top", "npm-mirror": "npmmirror" };

  function text(key, values = {}) {
    return (messages?.[key] || key).replace(/\{([A-Za-z]+)\}/g, (match, name) =>
      Object.hasOwn(values, name) ? values[name] : match,
    );
  }

  function sync(expectedLocale) {
    pending = pending.then(() => refresh(expectedLocale));
    return pending;
  }

  async function refresh(expectedLocale) {
    if ((messages && (!expectedLocale || expectedLocale === locale)) || !window.__TAURI_INTERNALS__) return;
    try {
      ({ locale, messages } = await window.__TAURI_INTERNALS__.invoke("shell_translations"));
    } catch (error) {
      console.warn("Bodhi translations are unavailable", error);
      return;
    }
    document.documentElement.lang = locale;
    for (const node of document.querySelectorAll("[data-i18n]")) {
      node.textContent = text(node.dataset.i18n);
    }
    for (const node of document.querySelectorAll("[data-i18n-label]")) {
      node.setAttribute("aria-label", text(node.dataset.i18nLabel));
    }
  }

  function bytes(size) {
    if (size < 1024) return size.toLocaleString(locale) + " B";
    const [divisor, unit] = size < 1024 ** 2 ? [1024, "KiB"] : [1024 ** 2, "MiB"];
    return (size / divisor).toLocaleString(locale, { maximumFractionDigits: 1 }) + " " + unit;
  }

  // Each window polls one active transfer. Start from the first observed offset,
  // including for a resumed download, and average a short window of progress.
  let samples = [];
  let lastAdvance = 0;
  function transferRate(progress) {
    if (!progress || (progress.total > 0 && progress.received >= progress.total)) {
      samples = [];
      return "";
    }
    const now = performance.now();
    const { file, source, received, total } = progress;
    const previous = samples.at(-1);
    if (!previous || previous.file !== file || previous.source !== source ||
        previous.total !== total || received < previous.received || now - lastAdvance >= 5000) {
      samples = [];
      lastAdvance = now;
    } else if (received > previous.received) {
      lastAdvance = now;
    }
    samples.push({ file, source, received, total, time: now });
    while (samples.length > 1 && samples[1].time <= now - 5000) samples.shift();
    const elapsed = now - samples[0].time;
    const delta = received - samples[0].received;
    if (elapsed < 1000 || delta <= 0) return "";
    const rate = delta * 1000 / elapsed;
    const speed = bytes(Math.max(1, Math.round(rate))) + "/s";
    if (!total) return speed;
    const seconds = (total - received) / rate;
    const [scale, unit] = seconds < 60 ? [1, "second"] : seconds < 3600 ? [60, "minute"] : [3600, "hour"];
    const time = Math.ceil(seconds / scale).toLocaleString(locale, { style: "unit", unit, unitDisplay: "short" });
    return speed + " · " + text("progress.remaining", { time });
  }

  function transferText(progress) {
    const rate = transferRate(progress);
    if (!progress) return "";
    const { file, source, received, total } = progress;
    let counter = bytes(received);
    if (total > 0) {
      const percent = (Math.floor(100 * received / total) / 100).toLocaleString(locale, { style: "percent" });
      counter += " / " + bytes(total) + " · " + percent;
    }
    const sourceName = source === "github" || source === "custom" || source === "tencent"
      ? text(`source.${source}`) : mirrors[source] || "npm";
    return file + " · " + sourceName + " · " + counter + (rate ? "\n" + rate : "");
  }

  function renderNpmFallback(node, { display, settings }) {
    const notices = settings.source === "npm"
      ? display.npmFallbacks.map((reason) => text(`source.npmFallback.${reason}`))
      : [];
    if (settings.source === "auto" && display.npmFallbacks.length) notices.push(text("source.autoFallback"));
    if (notices.length && display.error) notices.push(text("source.npmFallback.retry"));
    const message = notices.join(" ");
    node.hidden = !message;
    if (node.textContent !== message) node.textContent = message;
  }

  window.bodhiI18n = {
    text, sync, transferText, renderNpmFallback,
    date: (value) => new Date(value).toLocaleString(locale),
  };
})();
