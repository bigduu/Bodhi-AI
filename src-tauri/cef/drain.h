#pragma once

#include <mach/mach.h>
#include <pthread.h>
#include <pthread/qos.h>

#include <cstring>
#include <vector>

namespace bodhi {

// CefShutdown synchronously waits for Chromium's network service and its own
// thread pool. Background workers can be runnable yet receive no CPU for the
// entire watchdog interval. Lend this user-initiated shutdown's QoS to those
// workers only. Each process enumerates its own threads, never another task.
class ShutdownPriority final {
 public:
  ShutdownPriority() {
    thread_act_array_t threads = nullptr;
    mach_msg_type_number_t count = 0;
    auto self = mach_task_self();
    if (task_threads(self, &threads, &count) != KERN_SUCCESS)
      return;
    for (mach_msg_type_number_t i = 0; i < count; ++i) {
      Boost(threads[i]);
      mach_port_deallocate(self, threads[i]);
    }
    vm_deallocate(self, reinterpret_cast<vm_address_t>(threads),
                  count * sizeof(*threads));
  }
  ShutdownPriority(const ShutdownPriority&) = delete;
  ShutdownPriority& operator=(const ShutdownPriority&) = delete;
  ~ShutdownPriority() {
    for (auto token : tokens_)
      pthread_override_qos_class_end_np(token);
  }

 private:
  void Boost(thread_t port) {
    thread_extended_info_data_t info{};
    mach_msg_type_number_t size = THREAD_EXTENDED_INFO_COUNT;
    if (thread_info(port, THREAD_EXTENDED_INFO,
                    reinterpret_cast<thread_info_t>(&info), &size) != KERN_SUCCESS ||
        std::strncmp(info.pth_name, "ThreadPool", 10) != 0)
      return;
    auto thread = pthread_from_mach_thread_np(port);
    qos_class_t qos = QOS_CLASS_UNSPECIFIED;
    if (!thread || pthread_get_qos_class_np(thread, &qos, nullptr) ||
        qos != QOS_CLASS_BACKGROUND || pthread_mach_thread_np(thread) != port)
      return;
    if (auto token = pthread_override_qos_class_start_np(
            thread, QOS_CLASS_USER_INITIATED, 0))
      tokens_.push_back(token);
  }
  std::vector<pthread_override_t> tokens_;
};

}  // namespace bodhi
