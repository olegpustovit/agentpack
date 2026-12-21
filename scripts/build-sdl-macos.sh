#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
target=$(mkdir -p "$1" && cd "$1" && pwd)
set -- $(awk '/^\(\(sdl3 / { gsub(/[()]/, ""); print $5, $7; exit }' pxui/packaging/sdl3.lock)
version=$1
sha=$2
archive="$target/downloads/SDL3-$version.tar.gz"
mkdir -p "$target/downloads"
if [ ! -f "$archive" ]; then
    curl --fail --location --retry 2 "https://www.libsdl.org/release/SDL3-$version.tar.gz" -o "$archive.part"
    mv "$archive.part" "$archive"
fi
echo "$sha  $archive" | shasum -a 256 --check
if [ ! -d "$target/SDL3-$version" ]; then tar -xzf "$archive" -C "$target"; fi
# The app uses SDL for Cocoa windows, events, dialogs and the Metal view.
cmake -S "$target/SDL3-$version" -B "$target/sdl-build" \
    -DCMAKE_BUILD_TYPE=MinSizeRel -DCMAKE_INSTALL_PREFIX="$target/sdl" \
    -DCMAKE_OSX_DEPLOYMENT_TARGET=15.0 -DCMAKE_INSTALL_LIBDIR=lib \
    -DSDL_SHARED=OFF -DSDL_STATIC=ON -DSDL_TESTS=OFF -DSDL_TEST_LIBRARY=OFF \
    -DSDL_EXAMPLES=OFF -DSDL_AUDIO=OFF -DSDL_CAMERA=OFF -DSDL_GPU=OFF \
    -DSDL_HAPTIC=OFF -DSDL_HIDAPI=OFF -DSDL_JOYSTICK=OFF -DSDL_RENDER=OFF \
    -DSDL_SENSOR=OFF -DSDL_OPENGL=OFF -DSDL_OPENGLES=OFF -DSDL_VULKAN=OFF
cmake --build "$target/sdl-build" --parallel "$(sysctl -n hw.ncpu)"
cmake --install "$target/sdl-build"
