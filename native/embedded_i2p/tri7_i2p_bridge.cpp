#include "tri7_i2p_bridge.h"

#include "Daemon.h"

#include <cstring>
#include <exception>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

namespace {

class EmbeddedDaemon final : public i2p::util::Daemon_Singleton {
 public:
  EmbeddedDaemon() = default;
  ~EmbeddedDaemon() override = default;
};

std::mutex g_mutex;
std::unique_ptr<EmbeddedDaemon> g_daemon;
std::string g_data_dir;
std::string g_conf_path;
bool g_running = false;

void set_error(char *out, size_t len, const std::string &message) noexcept {
  if (!out || len == 0) return;
  const size_t n = message.size() < len - 1 ? message.size() : len - 1;
  if (n) std::memcpy(out, message.data(), n);
  out[n] = '\0';
}

void clear_error(char *out, size_t len) noexcept { set_error(out, len, ""); }

int fail(char *out, size_t len, const std::string &message) noexcept {
  set_error(out, len, message);
  return 1;
}

}  // namespace

extern "C" int tri_i2p_start(const char *data_dir,
                              const char *conf_path,
                              char *error,
                              size_t error_len) {
  std::lock_guard<std::mutex> lock(g_mutex);
  clear_error(error, error_len);
  try {
    if (!data_dir || !*data_dir || !conf_path || !*conf_path)
      return fail(error, error_len, "embedded I2P requires data and config paths");

    if (g_running) {
      if (g_data_dir == data_dir && g_conf_path == conf_path) return 0;
      return fail(error, error_len,
                  "embedded I2P is already running with different paths");
    }

    std::vector<std::string> args{
        "tri7-wallet-i2p",
        std::string("--datadir=") + data_dir,
        std::string("--conf=") + conf_path,
        "--daemon=false",
        "--service=false",
    };
    std::vector<char *> argv;
    argv.reserve(args.size());
    for (auto &arg : args) argv.push_back(arg.data());

    auto daemon = std::make_unique<EmbeddedDaemon>();
    if (!daemon->init(static_cast<int>(argv.size()), argv.data()))
      return fail(error, error_len, "embedded I2P initialization failed");
    if (!daemon->start()) {
      daemon->stop();
      return fail(error, error_len, "embedded I2P startup failed");
    }

    g_data_dir = data_dir;
    g_conf_path = conf_path;
    g_daemon = std::move(daemon);
    g_running = true;
    return 0;
  } catch (const std::exception &e) {
    return fail(error, error_len, e.what());
  } catch (...) {
    return fail(error, error_len, "unknown embedded I2P failure");
  }
}

extern "C" int tri_i2p_stop(char *error, size_t error_len) {
  std::lock_guard<std::mutex> lock(g_mutex);
  clear_error(error, error_len);
  if (!g_running) return 0;
  try {
    if (!g_daemon->stop())
      return fail(error, error_len, "embedded I2P shutdown failed");
    g_daemon.reset();
    g_data_dir.clear();
    g_conf_path.clear();
    g_running = false;
    return 0;
  } catch (const std::exception &e) {
    return fail(error, error_len, e.what());
  } catch (...) {
    return fail(error, error_len, "unknown embedded I2P shutdown failure");
  }
}

extern "C" int tri_i2p_is_running(void) {
  std::lock_guard<std::mutex> lock(g_mutex);
  return g_running ? 1 : 0;
}
