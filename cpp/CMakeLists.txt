cmake_minimum_required(VERSION 3.20)
project(mp3enc_cpp LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release)
endif()

option(MP3ENC_SANITIZE "Build with -fsanitize=address,undefined" OFF)
option(MP3ENC_WERROR "Treat warnings as errors" ON)

# Bit-identical output to the Rust encoder needs IEEE semantics: no fast-math and no fused
# multiply-add contraction (Rust never fuses a*b+c).
add_compile_options(-ffp-contract=off -fno-fast-math
  -Wall -Wextra -Wpedantic -Wconversion -Wsign-conversion -Wshadow)
if(MP3ENC_WERROR)
  add_compile_options(-Werror)
endif()
if(MP3ENC_SANITIZE)
  add_compile_options(-fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer)
  add_link_options(-fsanitize=address,undefined -fno-sanitize-recover=all)
endif()

add_library(mp3enc STATIC
  src/bands.cpp
  src/bitstream.cpp
  src/blockswitch.cpp
  src/encoder.cpp
  src/ffi.cpp
  src/filterbank.cpp
  src/huffman.cpp
  src/mdct.cpp
  src/psy.cpp
  src/quantize.cpp
  src/resample.cpp
  src/tables.cpp
  src/tuning.cpp
  src/wav.cpp
  src/xing.cpp)
target_include_directories(mp3enc PUBLIC include PRIVATE src)

add_executable(mp3enc-cpp cli/main.cpp)
target_link_libraries(mp3enc-cpp PRIVATE mp3enc)

add_executable(mp3enc-tests tests/tests.cpp)
target_include_directories(mp3enc-tests PRIVATE src)
target_link_libraries(mp3enc-tests PRIVATE mp3enc)

enable_testing()
add_test(NAME mp3enc-tests COMMAND mp3enc-tests)
