cmake_minimum_required(VERSION 3.16)
project(fcitx5-voicetype VERSION 0.1.0 LANGUAGES CXX)

find_package(Fcitx5Core 5.0 REQUIRED)
find_package(Fcitx5Module REQUIRED COMPONENTS DBus)
include("${FCITX_INSTALL_CMAKECONFIG_DIR}/Fcitx5Utils/Fcitx5CompilerSettings.cmake")

add_library(voicetype MODULE src/voicetype.cpp)
target_link_libraries(voicetype PRIVATE Fcitx5::Core Fcitx5::Module::DBus)
target_include_directories(voicetype PRIVATE "${FCITX_INSTALL_INCLUDEDIR}/Fcitx5/Module")
set_target_properties(voicetype PROPERTIES PREFIX "lib")

install(TARGETS voicetype DESTINATION "${FCITX_INSTALL_ADDONDIR}")
install(FILES voicetype.conf DESTINATION "${FCITX_INSTALL_PKGDATADIR}/addon")
