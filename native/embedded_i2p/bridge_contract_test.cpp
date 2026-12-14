#include "tri7_i2p_bridge.h"

#include <cassert>
#include <cstring>

int main() {
  char error[8];
  std::memset(error, 'x', sizeof(error));

  assert(tri_i2p_is_running() == 0);
  assert(tri_i2p_stop(error, sizeof(error)) == 0);
  assert(error[sizeof(error) - 1] == '\0');
  return 0;
}
