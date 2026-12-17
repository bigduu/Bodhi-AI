chrome.runtime.onMessage.addListener((message, sender, respond) => {
  if (message === "ping") respond("pong");
});
