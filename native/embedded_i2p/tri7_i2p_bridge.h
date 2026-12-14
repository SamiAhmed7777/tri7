#ifndef TRI7_I2P_BRIDGE_H
#define TRI7_I2P_BRIDGE_H

#include <stddef.h>

#ifdef _WIN32
#define TRI7_I2P_EXPORT __declspec(dllexport)
#else
#define TRI7_I2P_EXPORT __attribute__((visibility("default")))
#endif

#ifdef __cplusplus
extern "C" {
#endif

TRI7_I2P_EXPORT int tri_i2p_start(const char *data_dir,
                                  const char *conf_path,
                                  char *error,
                                  size_t error_len);
TRI7_I2P_EXPORT int tri_i2p_stop(char *error, size_t error_len);
TRI7_I2P_EXPORT int tri_i2p_is_running(void);

#ifdef __cplusplus
}
#endif

#endif
