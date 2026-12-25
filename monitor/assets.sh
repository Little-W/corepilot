#!/bin/sh
set -eu
cd "$1"
out="$2"
mkdir -p "$out/src" "$out/ui" "$out/locale"
sed -e 's/@VERSION@/"1.2.0"/; s/@APP_ID@/"io.corepilot.CorePilot"/; s/@GETTEXT_PACKAGE@/"missioncenter"/; s|@LOCALEDIR@|""|; s|@PKGDATADIR@|""|' src/config.rs.in > "$out/src/config.rs"
(
    cd resources
    blueprint-compiler batch-compile "$out" . $(find ui -name '*.blp')
    glib-compile-resources --target="$out/missioncenter.gresource" --sourcedir="$out" --sourcedir=. missioncenter.gresource.xml
)
glib-compile-schemas --strict --targetdir="$out" data
for src in po/*.po; do
    lang=$(basename "$src" .po)
    mkdir -p "$out/locale/$lang/LC_MESSAGES"
    msgfmt "$src" -o "$out/locale/$lang/LC_MESSAGES/missioncenter.mo"
done
hw=subprojects/magpie/platform-linux/hwdb
/usr/bin/python3 "$hw/generate_hwdb.py" --output "$out" "$hw"/*.hwdb
install -m644 COPYING "$out/COPYING.MissionCenter"
install -m644 "$hw"/LICENSE.* "$out/"
