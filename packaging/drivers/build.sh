#!/usr/bin/env bash
# Builds the three driver packages: controla-x-xone-dkms, controla-x-xpadneo-dkms
# and controla-x-xpadneo-rules. Installs nothing and needs no root.
#
# makepkg wants the patches beside the PKGBUILD, but they live in driver/ and
# driver/bluetooth/ (one copy only). So each package gets a folder under
# target/drivers-build/ with its PKGBUILD and patches, and makepkg runs there.
# Packages end up in target/drivers/.
#
# makepkg writes its working folder into .BUILDINFO ("startdir", "builddir").
# To keep the home path out of the packages, the build folder is mounted at
# /tmp/controla-x inside a bwrap sandbox (same files, other name) and makepkg
# runs from there. The list of installed packages is hidden too: makepkg would
# write all of them into .BUILDINFO.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
root=$(cd "$here/../.." && pwd -P)
work="$root/target/drivers-build"
out="$root/target/drivers"
inside=/tmp/controla-x

for tool in bwrap makepkg git; do
	command -v "$tool" >/dev/null || {
		echo "build.sh: $tool is missing" >&2
		exit 1
	}
done

# Only our own folders under target/, never target/ itself.
rm -rf -- "$work"
mkdir -p "$work/src" "$work/pkg" "$work/build" "$out"

copy() { # package, files from the project...
	local pkg=$1
	shift
	mkdir -p "$work/$pkg"
	cp -- "$here/$pkg/PKGBUILD" "$work/$pkg/"
	for f in "$@"; do
		cp -- "$root/$f" "$work/$pkg/"
	done
}

copy controla-x-xone-dkms \
	driver/xone-elite2-profile.patch driver/xone-charging.patch driver/xone-profiles.patch \
	driver/xone-write.patch driver/xone-pc-settings.patch driver/xone-sticks.patch
copy controla-x-xpadneo-dkms \
	driver/bluetooth/xpadneo-log.patch driver/bluetooth/xpadneo-sticks.patch driver/bluetooth/xpadneo-settings.patch
copy controla-x-xpadneo-rules

for pkg in controla-x-xone-dkms controla-x-xpadneo-dkms controla-x-xpadneo-rules; do
	echo "== $pkg"
	bwrap --dev-bind / / --tmpfs /tmp --tmpfs /var/lib/pacman/local --bind "$work" "$inside" --chdir "$inside/$pkg" \
		--setenv PACKAGER "Unknown Packager" \
		--setenv BUILDDIR "$inside/build" \
		--setenv SRCDEST "$inside/src" \
		--setenv PKGDEST "$inside/pkg" \
		--setenv SRCPKGDEST "$inside/pkg" \
		--setenv LOGDEST "$inside/build" \
		makepkg --nodeps --force --cleanbuild --noconfirm
done

rm -f -- "$out"/controla-x-*.pkg.tar.zst
cp -- "$work"/pkg/*.pkg.tar.zst "$out/"
echo "Packages in $out:"
ls -1 "$out"
