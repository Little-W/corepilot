# SPDX-License-Identifier: GPL-3.0-only

host_library() {
    case $1 in
        ld-linux*.so*|libc.so*|libm.so*|libmvec.so*|libdl.so*|librt.so*|libpthread.so*|\
        libutil.so*|libresolv.so*|libanl.so*|libnss_*.so*|libthread_db.so*|\
        libBrokenLocale.so*|libc_malloc_debug.so*|libmemusage.so*|libpcprofile.so*|\
        libEGL*.so*|libGL*.so*|libOpenGL.so*|libvulkan_*.so*|libgbm.so*|libdrm*.so*|\
        libnvidia*.so*|libcuda.so*|libvdpau*.so*|libva*.so*|*_dri.so*|libudev.so*|libsystemd.so*)
            return 0 ;;
    esac
    return 1
}

declare -A library_sources=()
declare -A compatibility_sources=()

copy_dependencies() {
    local binary=$1 listing name path source
    readelf -h -- "$binary" | grep -q 'Machine:.*Advanced Micro Devices X86-64' ||
        die "Expected an x86_64 ELF file: $binary"
    if ! readelf -d -- "$binary" | grep -F '(NEEDED)' >/dev/null; then
        return
    fi
    if ! listing=$(env -u LD_PRELOAD -u LD_AUDIT "$loader" --glibc-hwcaps-mask '' "${gtk_search[@]}" --list "$binary" 2>&1); then
        die "Cannot resolve dependencies of $binary"$'\n'"$listing"
    fi
    while IFS=$'\t' read -r name path; do
        source=$(realpath -e -- "$path")
        case $name in
            libudev.so.1|libsystemd.so.0) compatibility_sources[$name]=$source ;;
        esac
        if host_library "$name"; then continue; fi
        if [[ -n ${library_sources[$name]:-} ]]; then
            [[ ${library_sources[$name]} == "$source" ]] ||
                die "Conflicting copies of $name: ${library_sources[$name]} and $source"
            continue
        fi
        library_sources[$name]=$source
        install -m 755 -- "$source" "$libdir/$name"
    done < <(awk '/=> \// { print $1 "\t" $3 }' <<< "$listing")
}

relative_runpath() {
    local binary=$1 parent
    if ! readelf -d -- "$binary" | grep -F '(NEEDED)' >/dev/null; then return; fi
    parent=$(realpath --relative-to="$(dirname -- "$binary")" -- "$libdir")
    if [[ $parent == . ]]; then
        patchelf --set-rpath '$ORIGIN' "$binary"
    else
        patchelf --set-rpath "\$ORIGIN/$parent" "$binary"
    fi
}

bundle_private_glibc() {
    local private="$libdir/glibc" glibc_source file name package version
    local licenses="$share/licenses/glibc"
    glibc_source=$(dirname -- "$(realpath -e -- "$loader")")
    [[ -f $glibc_source/libc.so.6 ]] || die "No matching libc.so.6 beside $loader"
    mkdir -p -- "$private" "$licenses"
    install -m 755 -- "$loader" "$gtk_client/ld-linux-x86-64.so.2"
    ln -s -- ../../../../opt/corepilot-gtk/ld-linux-x86-64.so.2 "$private/ld-linux-x86-64.so.2"
    for name in libc.so.6 libm.so.6 libmvec.so.1 libdl.so.2 librt.so.1 libpthread.so.0 \
        libutil.so.1 libresolv.so.2 libanl.so.1 libBrokenLocale.so.1 \
        libnss_files.so.2 libnss_dns.so.2 libnss_compat.so.2 libnss_db.so.2 libnss_hesiod.so.2; do
        if [[ -f $glibc_source/$name ]]; then install -m 755 -- "$glibc_source/$name" "$private/$name"; fi
    done
    # These client libraries accompany the private loader only.
    for name in "${!compatibility_sources[@]}"; do
        install -m 755 -- "${compatibility_sources[$name]}" "$private/$name"
    done
    for file in /usr/share/doc/libc6/copyright /usr/share/licenses/glibc/LICENSES \
        /usr/share/licenses/glibc/COPYING.LIB /usr/share/common-licenses/LGPL-2.1; do
        if [[ -r $file ]]; then install -m 644 -- "$file" "$licenses/${file##*/}"; fi
    done
    [[ -f $licenses/copyright || -f $licenses/LICENSES || -f $licenses/COPYING.LIB ]] ||
        die 'Missing license notices for the builder glibc.'

    for package in libudev1 libsystemd0 libvulkan1; do
        for file in "/usr/share/doc/$package/copyright" "/usr/share/licenses/$package/"LICENSE*; do
            if [[ -r $file ]]; then
                install -Dm644 -- "$file" "$share/licenses/$package/${file##*/}"
            fi
        done
    done

    # Only version requirements matter, including the DT_RELR ABI flag added in 2.36.
    version=$(
        readelf -WV -- "$payload/corepilot" "$payload/cpuid_tool" \
            "$payload/monitor/libcorepilot_monitor.so" "$payload/monitor/missioncenter-magpie" \
            "$libdir"/*.so* "$libdir"/pixbuf-loaders/*.so |
            awk '
                /Version needs section/ { needs = 1; next }
                /^File:|Version definition section|Version symbols section/ { needs = 0 }
                needs && /Name: GLIBC_ABI_DT_RELR/ { print "2.36" }
                needs && match($0, /Name: GLIBC_[0-9]+([.][0-9]+)+/) {
                    print substr($0, RSTART + 12, RLENGTH - 12)
                }
            ' | sort -V | tail -n 1
    )
    printf '%s\n' "${version:-2.0}" > "$libdir/min-glibc"
    getconf GNU_LIBC_VERSION > "$licenses/builder-version"
    if command -v dpkg-query >/dev/null && [[ -f /usr/share/doc/libc6/copyright ]]; then
        dpkg-query -W -f '${source:Package} ${source:Version}\n' libc6 > "$licenses/builder-source"
    elif command -v rpm >/dev/null; then
        rpm -qf --queryformat '%{SOURCERPM}\n' "$glibc_source/libc.so.6" > "$licenses/builder-source"
    fi

    # Exercise the matched loader and check relocations with the staged runpaths.
    for file in "$gtk_client/corepilot" "$payload/cpuid_tool" "$payload/monitor/missioncenter-magpie"; do
        if readelf -d -- "$file" | grep -F '(NEEDED)' >/dev/null; then
            env -u LD_LIBRARY_PATH -u LD_PRELOAD -u LD_AUDIT "$gtk_client/ld-linux-x86-64.so.2" \
                --library-path "$private:$libdir" --list "$file" >/dev/null ||
                die "Cannot resolve $file using the private glibc."
        fi
    done
}

bundle_gtk_runtime() {
    local binary file theme loader_dir query optional pixbuf
    local -a gtk_search=()
    local tables="$client/monitor/tables"
    if [[ -d $tables ]]; then
        sha256sum -c "$tables/system.sha256"
        gtk_search=(--library-path "$tables")
        install -Dm644 "$tables/COPYING.GTK" "$share/licenses/gtk/COPYING"
    fi
    local -a binaries=(
        "$payload/corepilot" "$payload/cpuid_tool"
        "$payload/monitor/libcorepilot_monitor.so" "$payload/monitor/missioncenter-magpie"
    )
    local -a pixbuf_sources=()
    shopt -s nullglob

    # The client opens this library dynamically for Wayland layer-shell support.
    for file in /usr/lib/x86_64-linux-gnu/libgtk4-layer-shell.so.0 \
        /usr/local/lib/x86_64-linux-gnu/libgtk4-layer-shell.so.0 \
        /usr/lib64/libgtk4-layer-shell.so.0 /usr/local/lib/libgtk4-layer-shell.so.0 \
        /usr/lib/libgtk4-layer-shell.so.0; do
        if [[ -f $file ]]; then
            optional="$libdir/libgtk4-layer-shell.so.0"
            install -m 755 -- "$file" "$optional"
            copy_dependencies "$file"
            binaries+=("$optional")
            break
        fi
    done

    for binary in "${binaries[@]}"; do
        # Use the staged paths for the main inputs so their original RUNPATHs are honored.
        if [[ $binary == "$payload"/* ]]; then
            copy_dependencies "$client/${binary#"$payload"/}"
        fi
    done

    if command -v pkg-config >/dev/null; then
        loader_dir=$(pkg-config --variable=gdk_pixbuf_moduledir gdk-pixbuf-2.0 || true)
        query=$(pkg-config --variable=gdk_pixbuf_query_loaders gdk-pixbuf-2.0 || true)
        if [[ -d $loader_dir && -x $query ]]; then
            for pixbuf in svg png jpeg gif webp ico bmp tiff xpm; do
                file="$loader_dir/libpixbufloader-$pixbuf.so"
                if [[ -f $file ]]; then
                    copy_dependencies "$file"
                    mkdir -p -- "$libdir/pixbuf-loaders"
                    install -m 755 -- "$file" "$libdir/pixbuf-loaders/${file##*/}"
                    pixbuf_sources+=("$file")
                    binaries+=("$libdir/pixbuf-loaders/${file##*/}")
                fi
            done
            if (( ${#pixbuf_sources[@]} )); then
                "$query" "${pixbuf_sources[@]}" |
                    sed -E '/^#/d; s#^"[^"]*/(libpixbufloader-[^"]+)"$#"@APPDIR@/usr/lib/corepilot/pixbuf-loaders/\1"#' \
                    > "$libdir/pixbuf-loaders.cache.in"
            fi
        fi
    fi

    if [[ -d $tables ]]; then
        cmp "$tables/libgtk-4.so.1" "$libdir/libgtk-4.so.1"
    fi
    for binary in "$libdir"/*.so* "${binaries[@]}"; do
        relative_runpath "$binary"
    done

    local schema_dir="$share/glib-2.0/schemas"
    mkdir -p -- "$schema_dir"
    for file in /usr/share/glib-2.0/schemas/org.gnome.desktop.*.xml \
        /usr/share/glib-2.0/schemas/org.gnome.system.*.xml \
        /usr/share/glib-2.0/schemas/org.gtk.*.xml; do
        install -m 644 -- "$file" "$schema_dir/"
    done
    glib-compile-schemas --strict "$schema_dir"

    for theme in Adwaita AdwaitaLegacy; do
        if [[ -d /usr/share/icons/$theme ]]; then
            cp -aL -- "/usr/share/icons/$theme" "$share/icons/"
        fi
    done
    if [[ -f /usr/share/icons/hicolor/index.theme ]]; then
        install -m 644 /usr/share/icons/hicolor/index.theme "$share/icons/hicolor/"
    fi
    if [[ -f /usr/share/mime/packages/freedesktop.org.xml ]] &&
        command -v update-mime-database >/dev/null; then
        mkdir -p -- "$share/mime/packages"
        install -m 644 -- /usr/share/mime/packages/freedesktop.org.xml "$share/mime/packages/"
        XDG_DATA_HOME="$share" update-mime-database "$share/mime"
    fi
}
