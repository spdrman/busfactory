#!/bin/sh
# Installs a built desktop package in a throwaway distro container, starts it under a virtual X
# server and removes it again (#317). Root inside the container; never run it on a real machine.
#
#   docker run --rm -v <volume>:/work -w /work ubuntu:22.04 sh tools/desktop/install-test.sh deb <out dir>
#   ... sh tools/desktop/install-test.sh appimage <out dir>
#
# "Started" means the page loaded under the CSP and called the host: on start the page asks for the
# fixture replay, and the host writes it into its cache directory.
set -eu
[ -f /.dockerenv ] || { echo "install-test.sh: only in a container" >&2; exit 2; }
kind=${1:?deb or appimage}
out=$(cd "${2:?directory with the packages}" && pwd)
( cd "$out" && sha256sum -c SHA256SUMS )

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends xvfb xauth x11-utils dbus dbus-x11 >/dev/null

case $kind in
  deb)
    # apt resolves the dependencies the package declares, which is the point of the test.
    apt-get install -y -qq --no-install-recommends "$out"/*.deb >/dev/null
    bin=/usr/bin/busfactory-desktop
    test -s /usr/share/doc/busfactory-desktop/THIRD-PARTY-NOTICES.txt
    test -s /usr/share/doc/busfactory-desktop/copyright
    ls /usr/share/applications/*.desktop >/dev/null
    ;;
  appimage)
    # The libraries an AppImage expects from the desktop it runs on, which a bare container lacks.
    apt-get install -y -qq --no-install-recommends libgl1 libegl1 libgles2 libfontconfig1 libfribidi0 libharfbuzz0b libx11-xcb1 libgpg-error0 >/dev/null
    # ALSA's package was renamed in Ubuntu 24.04.
    apt-get install -y -qq --no-install-recommends libasound2t64 >/dev/null 2>&1 ||
      apt-get install -y -qq --no-install-recommends libasound2 >/dev/null
    bin=/tmp/busfactory-desktop.AppImage
    cp "$out"/*.AppImage "$bin"
    chmod +x "$bin"
    export APPIMAGE_EXTRACT_AND_RUN=1  # no FUSE in a container
    ;;
  *) echo "usage: install-test.sh deb|appimage <out dir>" >&2; exit 2 ;;
esac

# No user namespaces and no GPU in a plain container.
export WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1 WEBKIT_DISABLE_COMPOSITING_MODE=1 \
  LIBGL_ALWAYS_SOFTWARE=1 GDK_BACKEND=x11 NO_AT_BRIDGE=1 DISPLAY=:99
Xvfb :99 -screen 0 1280x800x24 >/dev/null 2>&1 &
sleep 2
export XDG_CACHE_HOME=/tmp/cache
dbus-run-session -- "$bin" >/tmp/app.log 2>&1 &
app=$!
ok=no
for _ in $(seq 1 120); do
  if [ -n "$(find /tmp/cache -path '*/desktop-fixture/fixture-*/events.jsonl' -size +0 2>/dev/null)" ]; then ok=yes; break; fi
  kill -0 $app 2>/dev/null || break
  sleep 1
done
xwininfo -root -tree | grep -q 'busfactory Desktop' && window=yes || window=no
kill $app 2>/dev/null || true
sed 's/^/  app: /' /tmp/app.log | head -40
. /etc/os-release
echo "install-test: $PRETTY_NAME, $kind, window=$window, replay=$ok"
[ "$ok" = yes ] && [ "$window" = yes ] || exit 1

if [ "$kind" = deb ]; then
  package=$(dpkg-deb -f "$out"/*.deb Package)
  apt-get remove -y -qq "$package" >/dev/null
  [ ! -e "$bin" ] || { echo "install-test: $bin is still there after removing $package" >&2; exit 1; }
  echo "install-test: removed $package"
fi
