#!/usr/bin/env bash
set -euo pipefail

src=$(realpath -e "${1:?linux source tree}")
out=${2:?output .ko path}
headers=$(realpath -e "${3:-/lib/modules/$(uname -r)/build}")
here=$(realpath -e "$(dirname "$0")")
patches=("$here/nouveau.patch")
case ${5:-} in
    ad103-hdmi)
        printf '%s\n' 'Experimental HDMI support. Hardware testing was limited to one RTX 4070 Ti SUPER and Philips UHDTV.' \
            'Use a separate module and boot entry. Keep the standard Nouveau build available.' >&2
        patches+=("$here/ad103-hdmi.patch")
        ;;
    gb206-r580) patches+=("$here/gb206-r580.patch") ;;
    "") ;;
    *) printf 'unknown Nouveau profile: %s\n' "$5" >&2; exit 2 ;;
esac
module=drivers/gpu/drm/nouveau
uapi=include/uapi/drm
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

tar -C "$src" --exclude='*.o' --exclude='*.ko' --exclude='*.cmd' --exclude='*.mod*' \
    -cf - "$module" "$uapi/nouveau_drm.h" | tar -C "$work" -xf -
git -C "$work" apply "${patches[@]}"
ln -s "$headers/$uapi/drm.h" "$work/$uapi/drm.h"
ln -s "$work/include/uapi" "$work/$module/uapi"
make -C "$headers" M="$work/$module" -j"${4:-4}" modules
install -m 644 "$work/$module/nouveau.ko" "$out"
