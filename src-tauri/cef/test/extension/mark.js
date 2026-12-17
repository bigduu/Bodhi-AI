const marker = document.querySelector("#extension");
if (marker) {
  marker.textContent = "已注入";
  chrome.runtime.sendMessage("ping", (reply) => {
    if (reply === "pong") marker.textContent = "内容脚本与后台已连接";
  });
}
