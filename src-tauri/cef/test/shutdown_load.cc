// Only the opt-in macOS shutdown regression launches this process. Start
// pressure on a single byte, stop on EOF, and cap duration if the test hangs.
#include <algorithm>
#include <atomic>
#include <cstdint>
#include <cstdio>
#include <thread>
#include <unistd.h>
#include <vector>

int main() {
  alarm(120);
  if (getchar() == EOF)
    return 1;
  alarm(14);
  const unsigned count = std::min(30u, std::max(2u, std::thread::hardware_concurrency() * 3));
  std::atomic<bool> done{false};
  std::vector<std::thread> workers;
  for (unsigned i = 0; i < count; ++i) {
    workers.emplace_back([&done, i] {
      std::uint64_t value = i;
      while (!done.load(std::memory_order_relaxed)) {
        for (int n = 0; n < 64000; ++n)
          value = value * 11400714819323198485ull + 5143;
        asm volatile("" : "+r"(value));
      }
    });
  }
  printf("%u\n", count);
  fflush(stdout);
  getchar();
  done.store(true, std::memory_order_relaxed);
  for (auto& worker : workers)
    worker.join();
}
