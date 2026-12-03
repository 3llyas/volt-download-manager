#!/usr/bin/env bash
# Build dist/Strata-<version>-x64.msi on Linux without Wine (needs: apt install wixl).
set -euo pipefail
cd "$(dirname "$0")/../.."
VERSION=$(node -p "require('./package.json').version")
npx electron-builder --win dir --x64            # -> dist/win-unpacked (no Wine needed)
ICON=dist/.icon-ico/icon.ico
[ -f "$ICON" ] || ICON=build/msi/icon.ico
find dist/win-unpacked -type f | sort | \
  wixl-heat -p dist/win-unpacked/ --directory-ref INSTALLDIR --component-group AppFiles --var var.SourceDir --win64 \
  > dist/strata-files.wxs
wixl -a x64 -D Version="$VERSION" -D SourceDir=dist/win-unpacked -D Win64=yes -D IconFile="$ICON" \
  -o "dist/Strata-$VERSION-x64.msi" build/msi/strata.wxs dist/strata-files.wxs
echo "Built dist/Strata-$VERSION-x64.msi"
