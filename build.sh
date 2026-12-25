#!/bin/zsh
# Builds dist/Aloud.app, for Macs with Apple silicon. Needs Rust and Apple's command line tools, not Xcode.
# SIGN="Name of a certificate" signs with that; otherwise the app is signed ad hoc.
set -e
cd "$(dirname "$0")"
export MACOSX_DEPLOYMENT_TARGET=15.0
# Keeps this computer's folder names out of the app.
export RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo --remap-path-prefix=$(rustc --print sysroot)=rust"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=dist/Aloud.app

python3 scripts/fetch_models.py Models
cargo build --release --locked --bin aloud --example compile_models --example icon

if [[ ! -d dist/models/coreml || Models/done -nt dist/models/coreml ]]; then
  rm -rf dist/models
  target/release/examples/compile_models Models dist/models
fi

rm -rf "$app" dist/Aloud.iconset
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/aloud "$app/Contents/MacOS/Aloud"
strip -x "$app/Contents/MacOS/Aloud" 2>/dev/null
sed "s/VERSION/$version/" assets/Info.plist > "$app/Contents/Info.plist"
cp -Rc dist/models "$app/Contents/Resources/Models"
cp LICENSE THIRD-PARTY.md "$app/Contents/Resources/"
target/release/examples/icon assets/icon.svg dist/Aloud.iconset
iconutil -c icns dist/Aloud.iconset -o "$app/Contents/Resources/Aloud.icns"
rm -rf dist/Aloud.iconset

codesign --force --options runtime --sign "${SIGN:--}" "$app"
codesign --verify --strict "$app"
echo "Built $app ($(du -sh "$app" | cut -f1 | tr -d ' '))"

if [[ "$1" == zip ]]; then
  ditto -c -k --keepParent "$app" dist/Aloud-mac-arm64.zip
  echo "Built dist/Aloud-mac-arm64.zip ($(du -h dist/Aloud-mac-arm64.zip | cut -f1 | tr -d ' '))"
fi
