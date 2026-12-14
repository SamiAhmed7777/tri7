cmake_minimum_required(VERSION 3.22)
project(tri7_embedded_i2p LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

set(I2PD_ROOT "${CMAKE_CURRENT_LIST_DIR}/../../vendor/i2pd")
set(WITH_BINARY OFF CACHE BOOL "" FORCE)
set(WITH_LIBRARY ON CACHE BOOL "" FORCE)
set(WITH_STATIC OFF CACHE BOOL "" FORCE)
set(WITH_UPNP OFF CACHE BOOL "" FORCE)
set(WITH_TORRENTS OFF CACHE BOOL "" FORCE)
set(WITH_GIT_VERSION OFF CACHE BOOL "" FORCE)
set(BUILD_TESTING OFF CACHE BOOL "" FORCE)
find_package(Boost REQUIRED COMPONENTS program_options)
find_package(OpenSSL REQUIRED)
find_package(ZLIB REQUIRED)
find_package(Threads REQUIRED)
add_subdirectory("${I2PD_ROOT}/build" i2pd-build)

# UnixDaemon.cpp provides the DaemonUnix vtable that Daemon.cpp's
# Daemon_Singleton references; without it the archive links but the final
# binary fails on "vtable for i2p::util::DaemonUnix".
add_library(tri7_embedded_i2p STATIC
  tri7_i2p_bridge.cpp
  "${I2PD_ROOT}/daemon/Daemon.cpp"
  "${I2PD_ROOT}/daemon/UnixDaemon.cpp"
  "${I2PD_ROOT}/daemon/HTTPServer.cpp"
  "${I2PD_ROOT}/daemon/I2PControl.cpp"
  "${I2PD_ROOT}/daemon/I2PControlHandlers.cpp"
  "${I2PD_ROOT}/daemon/UPnP.cpp"
)
target_compile_definitions(tri7_embedded_i2p PRIVATE NO_TORRENTS)
target_include_directories(tri7_embedded_i2p PRIVATE
  "${I2PD_ROOT}/libi2pd"
  "${I2PD_ROOT}/libi2pd_client"
  "${I2PD_ROOT}/daemon"
  "${I2PD_ROOT}/i18n"
)
# A static archive carries no link information of its own: whatever links
# tri7_embedded_i2p must also see i2pd's libraries and their system
# dependencies, or the final link fails on undefined symbols. PUBLIC makes
# those transitive.
target_link_libraries(tri7_embedded_i2p PUBLIC
  libi2pd
  libi2pdclient
  libi2pdlang
  Boost::program_options
  OpenSSL::SSL
  OpenSSL::Crypto
  ZLIB::ZLIB
  Threads::Threads
  ${CMAKE_DL_LIBS}
)
set_target_properties(tri7_embedded_i2p PROPERTIES
  CXX_VISIBILITY_PRESET hidden
  VISIBILITY_INLINES_HIDDEN YES
)

add_executable(tri7_i2p_bridge_contract bridge_contract_test.cpp)
target_link_libraries(tri7_i2p_bridge_contract PRIVATE tri7_embedded_i2p)

include(GNUInstallDirs)
install(TARGETS tri7_embedded_i2p
  RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR}
  LIBRARY DESTINATION ${CMAKE_INSTALL_LIBDIR}
  ARCHIVE DESTINATION ${CMAKE_INSTALL_LIBDIR}
)
