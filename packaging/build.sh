#!/usr/bin/env bash
# Builds the programs and the app package. Installs nothing and needs no root.
# First packaging/drivers/build.sh: the app package carries the drivers.
#
# Compilers write the paths of the source files into a program, and makepkg
# writes its folder and all installed packages into .BUILDINFO. To keep the
# home path out, project and cargo folder are mounted under /tmp inside a
# bwrap sandbox (same files, other name) and everything runs from there.
# At the end the package is searched for the home path all the same.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
root=$(cd "$here/.." && pwd -P)
cargo_home=${CARGO_HOME:-$HOME/.cargo}
inside=/tmp/controla-x

for tool in bwrap makepkg cargo bsdtar python3; do
	command -v "$tool" >/dev/null || {
		echo "build.sh: $tool is missing" >&2
		exit 1
	}
done

# Missing on a computer that never built anything with cargo.
mkdir -p "$cargo_home"

sandbox() { # folder, command...
	local dir=$1
	shift
	bwrap --dev-bind / / --tmpfs /tmp --tmpfs /var/lib/pacman/local \
		--bind "$root" "$inside" --bind "$cargo_home" /tmp/cargo --chdir "$inside/$dir" \
		--unsetenv RUSTFLAGS \
		--setenv CARGO_HOME /tmp/cargo \
		--setenv CARGO_TARGET_DIR "$inside/target/package" \
		--setenv PACKAGER "Unknown Packager" \
		--setenv BUILDDIR /tmp/build \
		--setenv PKGDEST "$inside/packaging" \
		"$@"
}

# --locked: exactly the library versions of Cargo.lock.
sandbox . cargo build --release --locked -p controla-app -p controla-helper
sandbox . python3 packaging/licenses.py > "$root/target/package/THIRD-PARTY.txt"
sandbox packaging makepkg --nodeps --force --cleanbuild --noconfirm

version=$(sed -n 's/^pkgver=//p' "$here/PKGBUILD")-$(sed -n 's/^pkgrel=//p' "$here/PKGBUILD")
package="$here/controla-x-$version-x86_64.pkg.tar.zst"
check=$(mktemp -d)
trap 'rm -rf -- "$check"' EXIT
bsdtar -xf "$package" -C "$check"
if grep -raFl -e "$HOME" -- "$check"; then
	echo "build.sh: the files above contain the home path, do not share $package" >&2
	exit 1
fi
echo "No home path in $package"
