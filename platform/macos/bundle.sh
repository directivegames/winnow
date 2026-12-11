#!/usr/bin/env bash
# Builds target/macos/winnow.app: the app and its icon, signed ad hoc (or
# with $SIGN_IDENTITY).
#
#   platform/macos/bundle.sh
#
# Builds for Apple silicon only: the app is not built for Intel Macs. On an
# Intel Mac, add the target first: rustup target add aarch64-apple-darwin.
#
# Environment:
#   BUNDLE_ID      bundle identifier (default io.github.directivegames.winnow)
#   SIGN_IDENTITY  codesign identity (default "-": ad hoc, this Mac only)
#
# Needs Rust and the Xcode command line tools (codesign, lipo, plutil).
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
BUNDLE_ID="${BUNDLE_ID:-io.github.directivegames.winnow}"
SIGN_IDENTITY="${SIGN_IDENTITY:--}"
export MACOSX_DEPLOYMENT_TARGET=11.0

target=aarch64-apple-darwin
for arg in "$@"; do
    case "$arg" in
        -h|--help) sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done

version="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$root/Cargo.toml")"
app="$root/target/macos/winnow.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

echo "== Rust ($target)"
cargo build --manifest-path "$root/Cargo.toml" --release --locked --target "$target" -p winnow-app

echo "== Bundle"
cp "$root/target/$target/release/winnow" "$app/Contents/MacOS/winnow"
sed -e "s/@BUNDLE_ID@/$BUNDLE_ID/g" -e "s/@VERSION@/$version/g" \
    "$here/Info.plist" > "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"
cp "$root/crates/winnow/resources/winnow.icns" "$app/Contents/Resources/winnow.icns"
printf 'APPL????' > "$app/Contents/PkgInfo"

echo "== Sign ($SIGN_IDENTITY)"
# Ad hoc: no timestamp. A real identity (Developer ID, for notarization)
# also gets the hardened runtime and a secure timestamp.
if [[ $SIGN_IDENTITY == - ]]; then
    sign_opts=(--timestamp=none)
else
    sign_opts=(--timestamp --options runtime)
fi
codesign --force --sign "$SIGN_IDENTITY" "${sign_opts[@]}" "$app"
codesign --verify --strict --deep "$app"

echo
echo "Built $app ($(lipo -archs "$app/Contents/MacOS/winnow"))"
