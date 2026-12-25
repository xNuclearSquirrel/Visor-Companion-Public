#!/bin/sh
# Builds "macos/build/Visor Companion.app": one ad-hoc signed process, Apple silicon, macOS 12+.
#   macos/build.sh           build the app
#   macos/build.sh --tests   also run the shared Rust tests and the native C++ tests on macOS
# Needs: Xcode command line tools, rustup, python3 and curl. The Rust version is the one pinned
# in rust-toolchain.toml for Windows; libusb is built from its pinned release source for macOS 12+
# (macos/tools/build-libusb.sh), unless LIBUSB_DIR names another libusb-1.0 prefix.
set -eu
MAC=$(cd "$(dirname "$0")" && pwd -P)
REPO=$(cd "$MAC/.." && pwd -P)
cd "$MAC"

# Oldest macOS the app supports. Without this, cc, rustc and swiftc target the build machine's.
export MACOSX_DEPLOYMENT_TARGET=12.0
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO/Cargo.toml" | head -1)
MAC_VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' runtime/Cargo.toml | head -1)
[ "$VERSION" = "$MAC_VERSION" ] || { echo "macos/runtime/Cargo.toml is $MAC_VERSION but the companion is $VERSION" >&2; exit 1; }
BUILD=2   # 2: OTG menu path in the setup guide
[ "$(uname -m)" = arm64 ] || { echo "build on a Mac with Apple silicon" >&2; exit 1; }

# Same compiler as Windows: the channel pinned in rust-toolchain.toml, through rustup.
# (Its Windows target list does not apply here, so the toolchain is selected by name.)
[ -d /opt/homebrew/opt/rustup/bin ] && PATH="/opt/homebrew/opt/rustup/bin:$PATH"
command -v rustup >/dev/null || { echo "install rustup (brew install rustup, or rustup.rs)" >&2; exit 1; }
RUSTUP_TOOLCHAIN=$(sed -n 's/^channel = "\(.*\)"/\1/p' "$REPO/rust-toolchain.toml")
export RUSTUP_TOOLCHAIN
rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal >/dev/null 2>&1 || true
case "$(rustc --version)" in "rustc $RUSTUP_TOOLCHAIN "*) ;; *) echo "rustc $RUSTUP_TOOLCHAIN is required" >&2; exit 1;; esac

if [ -z "${LIBUSB_DIR:-}" ]; then
  LIBUSB_DIR="$MAC/build/libusb"
  "$MAC/tools/build-libusb.sh" "$LIBUSB_DIR"
fi
export LIBUSB_DIR

# Keep build-machine paths out of the app: panic locations and C++ __FILE__ strings would
# otherwise carry $HOME (crate sources), the toolchain location and this checkout's path.
# With several matches rustc uses the last one, so the general $HOME rule comes first.
CARGO_DIR=${CARGO_HOME:-$HOME/.cargo}
RUST_SRC="$(rustc --print sysroot)/lib/rustlib/src/rust"
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/home --remap-path-prefix=$CARGO_DIR/registry/src=/cargo/registry/src --remap-path-prefix=$CARGO_DIR/git/checkouts=/cargo/git --remap-path-prefix=$RUST_SRC=/rustc/src --remap-path-prefix=$REPO=/visor"
export CFLAGS="${CFLAGS:-} -ffile-prefix-map=$REPO=/visor -ffile-prefix-map=$HOME=/home"
export CXXFLAGS="${CXXFLAGS:-} -ffile-prefix-map=$REPO=/visor -ffile-prefix-map=$HOME=/home"

if [ "${1:-}" = --tests ]; then
  (cd runtime && cargo test --release --locked --features trace)
  mkdir -p build/tests
  for test in "$REPO/native/usb_diagnostics_test.cpp" "$REPO/tests/memory_stage_test.cpp" \
      "$REPO/tests/stock_bootstrap_builds_test.cpp"; do
    name=$(basename "$test" .cpp)
    clang++ -std=c++20 -I "$REPO/native" -I "$REPO/engine" -I "$REPO/vendor" "$test" -o "build/tests/$name"
    "build/tests/$name" >/dev/null && echo "$name: ok"
  done
fi

(cd runtime && cargo build --release --locked --features trace)
LIB=runtime/target/release/libvisor_companion_macos.a

APP="build/Visor Companion.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" build/obj
swiftc -O -target arm64-apple-macos12.0 -import-objc-header app/VisorRuntime.h \
  -file-prefix-map "$REPO=/visor" \
  app/main.swift app/Guide.swift app/DiagnosticLog.swift "$LIB" \
  -framework IOKit -framework CoreFoundation -framework Security -lc++ \
  -o "$APP/Contents/MacOS/Visor Companion"
strip -x "$APP/Contents/MacOS/Visor Companion"   # no local symbols in the shipped binary
cp resources/AppIcon.icns "$APP/Contents/Resources/"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Visor Companion</string>
  <key>CFBundleDisplayName</key><string>Visor Companion</string>
  <key>CFBundleIdentifier</key><string>technology.visor.companion</string>
  <key>CFBundleExecutable</key><string>Visor Companion</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$BUILD</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST

# A release must not carry this machine's paths, its user's name, or link a libusb installed on it.
BIN="$APP/Contents/MacOS/Visor Companion"
LEAKS="$HOME|$REPO|/opt/homebrew|/usr/local/Cellar|/Users/|\.rustup|$(id -un)"
FULLNAME=$(id -F 2>/dev/null || true)
[ -n "$FULLNAME" ] && LEAKS="$LEAKS|$FULLNAME"
find "$APP" -type f | while read -r file; do
  if strings -a "$file" | grep -qiE "$LEAKS"; then echo "build-machine data leaked into $file" >&2; exit 1; fi
done
if otool -L "$BIN" | grep -q libusb; then echo "libusb must be linked statically" >&2; exit 1; fi

codesign --force --sign - "$APP"
echo "built $APP ($VERSION build $BUILD)"
