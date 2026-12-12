#!/usr/bin/env bash
# Build or compare local preview packages; never run or install the input binary.
# Run on the Debian system that linked the executable, with dpkg-dev, binutils
# and Python 3. The source tree supplies Cargo.toml, LICENSE and the two READMEs.
# From port/:
#   packaging/debian.sh cli
#   packaging/debian.sh gui ./target/debian ./target/release
#   packaging/debian.sh --check './target/debian/smd-cli_0.2.0~alpha.1_amd64.deb'
set -euo pipefail
export LC_ALL=C
umask 022

fail() {
    printf 'smd packaging: %s\n' "$*" >&2
    exit 1
}

usage() {
    printf '%s\n' 'Usage: debian.sh cli|gui [output-directory [release-directory]]' \
        '       debian.sh --check package.deb [release-directory]' >&2
    exit 2
}

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
port=$(dirname -- "$here")
repo=$(dirname -- "$port")
[[ $# -ge 1 && $# -le 3 ]] || usage
for tool in dpkg dpkg-deb dpkg-shlibdeps readelf python3; do
    command -v "$tool" >/dev/null || fail "missing $tool"
done
arch=$(dpkg --print-architecture)
[[ $arch == amd64 ]] || fail "expected a native Debian amd64 build"
source_version=$(awk -F'"' '/^\[workspace.package\]/{p=1;next} /^\[/{p=0}
    p && /^version[[:space:]]*=/{print $2;exit}' "$port/Cargo.toml")
[[ $source_version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[a-zA-Z0-9.]+)?$ ]] || fail "invalid workspace version"
# Debian orders ~alpha before the final version.
version=${source_version/-/\~}
release=$(realpath -e -- "${3:-$port/target/release}")
case "$1" in
    --check)
        [[ $# -ge 2 ]] || usage
        archive=$(realpath -e -- "$2")
        package=$(dpkg-deb --field "$archive" Package)
        work_base=${TMPDIR:-/tmp}
        ;;
    cli|gui)
        package="smd-$1"
        output=${2:-$port/target/debian}
        mkdir -p -- "$output"
        work_base=$(realpath -e -- "$output")
        archive="$work_base/${package}_${version}_${arch}.deb"
        [[ ! -e "$archive" && ! -L "$archive" ]] || fail "refusing to overwrite $archive"
        ;;
    *) usage ;;
esac

case "$package" in
    smd-cli)
        program=smd
        description="SuckMyDisk command-line disk usage and cleanup preview"
        ;;
    smd-gui)
        program=smd-gui
        description="SuckMyDisk desktop disk usage and cleanup preview"
        ;;
    *) fail "unexpected package name" ;;
esac
input="$release/$program"
[[ -f $input && ! -L $input ]] || fail "missing regular file $input"
export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$(stat -c '%Y' -- "$input")}
export DPKG_DEB_THREADS_MAX=1

# The temporary tree is private. Only the finished, verified archive survives.
work=$(mktemp -d -- "$work_base/.smd-deb.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
export TMPDIR="$work"
stage="$work/payload"
doc="$stage/usr/share/doc/$package"
install -d -m 0755 "$stage/DEBIAN" "$stage/usr/bin" "$doc"
install -m 0755 "$input" "$stage/usr/bin/$program"
# Remove checkout CRs only from copies of text files, never from binaries.
sed 's/\r$//' "$repo/LICENSE" > "$doc/copyright"
for readme in README.md README.zh-CN.md; do
    sed 's/\r$//' "$port/$readme" > "$doc/$readme"
done

if [[ $package == smd-gui ]]; then
    id=io.github.starkirby125918.smd
    install -Dm 0644 "$repo/docs/images/icon.png" "$stage/usr/share/icons/hicolor/256x256/apps/$id.png"
    install -d -m 0755 "$stage/usr/share/applications"
    cat > "$stage/usr/share/applications/$id.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=SuckMyDisk
Comment=Inspect local disk usage and review cleanup actions
Comment[zh_CN]=查看本地磁盘占用并预演清理操作
Exec=/usr/bin/smd-gui
TryExec=/usr/bin/smd-gui
Icon=$id
Terminal=false
Categories=System;Filesystem;
DESKTOP
fi

# dpkg-shlibdeps reads the native system's symbols/shlibs data. Never guess
# from the package name, rely on ldd, or ignore missing library metadata.
install -d "$work/debian"
maintainer="SuckMyDisk local preview <smd@localhost.invalid>"
cat > "$work/debian/control" <<SOURCE
Source: smd-port
Section: utils
Priority: optional
Maintainer: $maintainer

Package: $package
Architecture: $arch
Description: $description
SOURCE
binary="$stage/usr/bin/$program"
header=$(readelf -hW "$binary")
grep -Eq 'Class: +ELF64' <<< "$header" || fail "expected an ELF64 binary"
grep -Eq 'Machine: +Advanced Micro Devices X86-64' <<< "$header" || fail "expected an x86-64 binary"
dynamic=$(readelf -dW "$binary")
if grep -Eq '\((RUNPATH|RPATH)\)' <<< "$dynamic"; then
    fail "unexpected private library search path"
fi
substvars=$(cd "$work" && dpkg-shlibdeps -O -e"payload/usr/bin/$program")
depends=$(sed -n 's/^shlibs:Depends=//p' <<< "$substvars")
[[ -n "$depends" && "$depends" != *$'\n'* ]] || fail "missing or invalid ELF dependencies"
if [[ $package == smd-cli ]]; then
    if grep -Eiq 'gtk|webkit|javascriptcore|libgdk|libx11|wayland|dbus|appindicator|smd-gui' <<< "$dynamic $depends"; then
        fail "desktop dependency leaked into the CLI"
    fi
else
    [[ $depends == *libwebkit2gtk* && $depends == *libgtk-3* ]] || fail "expected Tauri desktop libraries"
fi

{
    cat <<CONTROL
Package: $package
Version: $version
Architecture: $arch
Section: utils
Priority: optional
Maintainer: $maintainer
Installed-Size: $(du -sk --apparent-size "$stage/usr" | cut -f1)
Depends: $depends
CONTROL
    # Tauri loads the optional Linux tray implementation at runtime.
    if [[ $package == smd-gui ]]; then
        echo 'Recommends: libayatana-appindicator3-1'
    fi
    printf 'Description: %s\n' "$description"
    printf ' Local preview build. Review selected actions before confirming cleanup.\n'
} > "$stage/DEBIAN/control"
(cd "$stage" && find usr -type f -print0 | sort -z | xargs -0 md5sum) > "$stage/DEBIAN/md5sums"

candidate=$archive
if [[ $1 != --check ]]; then
    candidate="$work/package.deb"
    dpkg-deb --root-owner-group -Zxz -z4 --build "$stage" "$candidate"
fi

# Compare every archived path, mode, owner and byte with the intended layout,
# including control + md5sums. Extra scripts and links are never accepted.
python3 - "$candidate" "$stage" <<'PY'
import hashlib
from pathlib import Path, PurePosixPath
import stat
import subprocess
import sys
import tarfile

archive, stage = map(Path, sys.argv[1:])

def digest(stream):
    h = hashlib.sha256()
    for chunk in iter(lambda: stream.read(1 << 20), b''):
        h.update(chunk)
    return h.digest()

def verify(flag, base, exclude):
    expected = {p.relative_to(base) for p in base.rglob('*')
                if p.relative_to(base).parts[0] != exclude}
    expected.add(Path('.'))
    with subprocess.Popen(['dpkg-deb', flag, archive], stdout=subprocess.PIPE) as p:
        with tarfile.open(fileobj=p.stdout, mode='r|') as data:
            for entry in data:
                name = PurePosixPath(entry.name)
                if name not in expected or entry.uid or entry.gid:
                    raise SystemExit(f'Unexpected path, duplicate or owner: {name}')
                expected.remove(name)
                src = base / name
                if entry.mode != stat.S_IMODE(src.stat().st_mode):
                    raise SystemExit(f'Unexpected permissions: {name}')
                if entry.isdir() and src.is_dir():
                    continue
                if not entry.isfile() or not src.is_file():
                    raise SystemExit(f'Unexpected type: {name}')
                with src.open('rb') as original, data.extractfile(entry) as packaged:
                    if digest(original) != digest(packaged):
                        raise SystemExit(f'Content mismatch: {name}')
        if p.wait() or expected:
            raise SystemExit(f'Invalid or missing package contents: {expected}')

verify('--ctrl-tarfile', stage / 'DEBIAN', None)
verify('--fsys-tarfile', stage, 'DEBIAN')
PY

if [[ $1 != --check ]]; then
    ln -T -- "$candidate" "$archive"
fi
dpkg-deb --field "$archive" Package Version Architecture Depends Recommends
sha256sum "$archive"
