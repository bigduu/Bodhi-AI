#include "include/cef_app.h"
#include "include/cef_sandbox_mac.h"
#include "include/wrapper/cef_library_loader.h"
#include "drain.h"

#include <dispatch/dispatch.h>
#include <notify.h>
#include <cstdio>
#include <memory>
#include <string_view>

namespace {
void ObserveShutdown(int argc, char** argv) {
  constexpr std::string_view prefix = "--bodhi-drain=";
  bool network = false;
  bool diagnostic = false;
  const char* topic = nullptr;
  for (int i = 1; i < argc; ++i) {
    std::string_view arg(argv[i]);
    if (arg == "--utility-sub-type=network.mojom.NetworkService")
      network = true;
    if (arg == "--bodhi-drain-test")
      diagnostic = true;
    if (arg.starts_with("--bodhi-drain=com.bodhi.cef.shutdown."))
      topic = argv[i] + prefix.size();
  }
  if (!network || !topic)
    return;
  // A one-way scheduling hint only. No IPC payload, privilege change or
  // authority to close the service. Chromium still owns the full teardown.
  int token;
  auto queue = dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0);
  notify_register_dispatch(topic, &token, queue, ^(int registration) {
    if (notify_cancel(registration) != NOTIFY_STATUS_OK)
      return;
    // Keep the donation through normal helper exit, with a hard lifetime
    // bound even if a hint arrives early. This timer never exits a process.
    auto priority = std::make_shared<bodhi::ShutdownPriority>();
    if (diagnostic)
      fprintf(stderr, "CEF network shutdown hint received\n");
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC), queue, ^{
      (void)priority;
    });
  });
}
}  // namespace

int main(int argc, char** argv) {
  CefScopedSandboxContext sandbox;
  if (!sandbox.Initialize(argc, argv))
    return 2;
  CefScopedLibraryLoader loader;
  if (!loader.LoadInHelper())
    return 3;
  ObserveShutdown(argc, argv);
  return CefExecuteProcess(CefMainArgs(argc, argv), nullptr, nullptr);
}
