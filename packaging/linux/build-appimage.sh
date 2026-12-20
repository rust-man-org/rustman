#!/usr/bin/env bash
# Builds Rustman-linux-<arch>.AppImage from target/release/rustman.
#
# The AppImage bundles the binary, desktop entry, icon and the shared
# libraries the binary links beyond the base system set. appimagetool and the
# type 2 runtime are pinned to releases and checked by SHA-256.
#
# Usage:
#   cargo build --release
#   packaging/linux/build-appimage.sh
#
# ARCH defaults to uname -m. Supported: x86_64, aarch64.
# VERSION defaults to the version in Cargo.toml.

set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$ROOT"

ARCH="${ARCH:-$(uname -m)}"
VERSION="${VERSION:-$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)}"
if [[ -z "$VERSION" || "$VERSION" =~ [[:space:]] ]]; then
    echo "missing or invalid VERSION: '$VERSION'" >&2
    exit 1
fi

case "$ARCH" in
    x86_64)
        APPIMAGETOOL_SHA256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
        RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
        ;;
    aarch64)
        APPIMAGETOOL_SHA256=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
        RUNTIME_SHA256=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
        ;;
    *)
        echo "unsupported AppImage architecture: $ARCH" >&2
        exit 1
        ;;
esac

BINARY="$ROOT/target/release/rustman"
if [[ ! -x "$BINARY" ]]; then
    echo "missing $BINARY; run cargo build --release first" >&2
    exit 1
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

TOOL="$WORK/appimagetool-$ARCH.AppImage"
RUNTIME="$WORK/runtime-$ARCH"
curl -q --proto '=https' --proto-redir '=https' -fsSL --retry 2 \
    -o "$TOOL" \
    "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-$ARCH.AppImage"
printf '%s  %s\n' "$APPIMAGETOOL_SHA256" "$TOOL" | sha256sum -c -
chmod +x "$TOOL"

curl -q --proto '=https' --proto-redir '=https' -fsSL --retry 2 \
    -o "$RUNTIME" \
    "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$ARCH"
printf '%s  %s\n' "$RUNTIME_SHA256" "$RUNTIME" | sha256sum -c -

APP_ID=io.github.animeshchaudhri.rustman
HOMEPAGE=https://github.com/rust-man-org/rustman
UPDATE_INFO="gh-releases-zsync|rust-man-org|rustman|latest|Rustman-linux-$ARCH.AppImage.zsync"
APPDIR="$WORK/Rustman.AppDir"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/lib" \
    "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/icons/hicolor/256x256/apps"
cp "$BINARY" "$APPDIR/usr/bin/rustman"
cp "$ROOT/public/icon.png" "$APPDIR/$APP_ID.png"
cp "$ROOT/public/icon.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/$APP_ID.png"
ln -sf "$APP_ID.png" "$APPDIR/.DirIcon"

# TryExec would make desktops hide the entry when rustman is not on PATH;
# AppImage launchers start the AppImage file itself. The X-AppImage-* fields
# let AppManager-style managers identify the app and find its releases.
{
    grep -v '^TryExec=' "$ROOT/packaging/linux/$APP_ID.desktop"
    printf 'X-AppImage-Name=Rustman\n'
    printf 'X-AppImage-Version=%s\n' "$VERSION"
    printf 'X-AppImage-Arch=%s\n' "$ARCH"
    printf 'X-AppImage-Homepage=%s\n' "$HOMEPAGE"
    printf 'X-AppImage-UpdateURL=%s\n' "$HOMEPAGE"
} > "$APPDIR/$APP_ID.desktop"
cp "$APPDIR/$APP_ID.desktop" "$APPDIR/usr/share/applications/$APP_ID.desktop"

# Bundle linked libraries other than the base system set (currently libz).
ldd "$BINARY" | awk '
  $2 == "=>" {
    name = $1
    sub(/^.*\//, "", name)
    print name "\t" $3
    next
  }
  $1 ~ /^\// {
    name = $1
    sub(/^.*\//, "", name)
    print name "\t" $1
  }
' | while IFS=$'\t' read -r name path; do
    case "$name" in
        libc.so.*|libm.so.*|libdl.so.*|libpthread.so.*|librt.so.*|libgcc_s.so.*|ld-linux-*.so.*|linux-vdso.so.*)
            ;;
        *)
            cp -L "$path" "$APPDIR/usr/lib/$name"
            ;;
    esac
done

cat > "$APPDIR/AppRun" <<'APPRUN'
#!/bin/sh
set -e
HERE="${APPDIR:-$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)}"
export LD_LIBRARY_PATH="$HERE/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$HERE/usr/bin/rustman" "$@"
APPRUN
chmod +x "$APPDIR/AppRun" "$APPDIR/usr/bin/rustman"

rm -f "$ROOT/Rustman-linux-$ARCH.AppImage" "$ROOT/Rustman-linux-$ARCH.AppImage.zsync"

# appimagetool is itself an AppImage and the runners have no libfuse2.
# --runtime-file keeps it from downloading an unpinned runtime at build time.
# -u embeds the update information and writes the .zsync next to the output
# (relative to the working directory, which is the repo root).
APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$ARCH" "$TOOL" \
    -u "$UPDATE_INFO" \
    --no-appstream \
    --runtime-file "$RUNTIME" \
    "$APPDIR" "$ROOT/Rustman-linux-$ARCH.AppImage"

if [[ ! -f "$ROOT/Rustman-linux-$ARCH.AppImage.zsync" ]]; then
    echo "missing Rustman-linux-$ARCH.AppImage.zsync" >&2
    exit 1
fi

echo "Built $ROOT/Rustman-linux-$ARCH.AppImage and .zsync"
