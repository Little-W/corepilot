# SPDX-License-Identifier: GPL-3.0-only

host_library() {
    case $1 in
        ld-linux*.so*|libc.so*|libm.so*|libmvec.so*|libdl.so*|librt.so*|libpthread.so*|\
        libutil.so*|libresolv.so*|libanl.so*|libnss_*.so*|libthread_db.so*|\
        libBrokenLocale.so*|libc_malloc_debug.so*|libmemusage.so*|libpcprofile.so*|\
        libEGL*.so*|libGL*.so*|libOpenGL.so*|libvulkan*.so*|libgbm.so*|libdrm*.so*|\
        libnvidia*.so*|libcuda.so*|libvdpau*.so*|libva*.so*|*_dri.so*|libudev.so*|libsystemd.so*)
            return 0 ;;
    esac
    return 1
}

declare -A library_sources=()

copy_dependencies() {
    local binary=$1 listing name path source
    readelf -h -- "$binary" | grep -q 'Machine:.*Advanced Micro Devices X86-64' ||
        die "Expected an x86_64 ELF file: $binary"
    if ! readelf -d -- "$binary" | grep -F '(NEEDED)' >/dev/null; then
        return
    fi
    if ! listing=$(env -u LD_PRELOAD -u LD_AUDIT "$loader" --glibc-hwcaps-mask '' --list "$binary" 2>&1); then
        die "Cannot resolve dependencies of $binary"$'\n'"$listing"
    fi
    while IFS=$'\t' read -r name path; do
        if host_library "$name"; then continue; fi
        source=$(realpath -e -- "$path")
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

bundle_gtk_runtime() {
    local binary file theme loader_dir query optional pixbuf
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
