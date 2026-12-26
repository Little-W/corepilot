"""CorePilot display languages. Protocol values and saved names stay unchanged."""

import json
import locale
import os
from pathlib import Path

LANGUAGES = {"zh": "简体中文", "en": "English"}
_language = "en" if os.environ.get("COREPILOT_LANGUAGE") == "en" else "zh"
_NON_UI_LOCALE_CATEGORIES = (
    "LC_NUMERIC",
    "LC_TIME",
    "LC_COLLATE",
    "LC_MONETARY",
    "LC_PAPER",
    "LC_NAME",
    "LC_ADDRESS",
    "LC_TELEPHONE",
    "LC_MEASUREMENT",
    "LC_IDENTIFICATION",
)


def language():
    return _language


def is_english():
    return _language == "en"


def tr(zh, en):
    return en if is_english() else zh


def _set_locale(category, env_key, candidates):
    for loc in candidates:
        try:
            locale.setlocale(category, loc)
        except locale.Error:
            continue
        os.environ[env_key] = loc
        return loc
    return None


def apply_locale():
    """Align environment and C locale categories with the chosen UI language.

    GTK/Pango derives its default font language from LC_CTYPE, and glibc ignores
    LANGUAGE when LC_ALL is set to C/POSIX. Unpacking LC_ALL and pinning LC_CTYPE
    to a Simplified Chinese UTF-8 locale in Chinese mode prevents Han glyphs from
    falling back to Japanese or mixed fonts.
    """
    os.environ["LANGUAGE"] = tr("zh_CN:zh", "en_US:en")
    lc_all = os.environ.pop("LC_ALL", None)
    if lc_all:
        for cat in _NON_UI_LOCALE_CATEGORIES:
            os.environ.setdefault(cat, lc_all)
        os.environ.setdefault("LANG", lc_all)
    if is_english():
        _set_locale(locale.LC_MESSAGES, "LC_MESSAGES", ("en_US.UTF-8", "en_US.utf8", "C.UTF-8"))
        return
    chosen = _set_locale(locale.LC_CTYPE, "LC_CTYPE", ("zh_CN.UTF-8", "zh_CN.utf8"))
    if chosen:
        _set_locale(locale.LC_MESSAGES, "LC_MESSAGES", (chosen, "zh_CN.UTF-8", "zh_CN.utf8"))
        lang = os.environ.get("LANG", "")
        if not lang or lang.startswith(("C", "POSIX")):
            os.environ["LANG"] = chosen
    else:
        _set_locale(locale.LC_MESSAGES, "LC_MESSAGES", ("zh_CN.UTF-8", "zh_CN.utf8", "C.UTF-8"))


def configure():
    """Choose the desktop language before importing GTK or creating translated labels."""
    global _language
    choice = os.environ.get("COREPILOT_LANGUAGE")
    if choice not in LANGUAGES:
        base = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
        try:
            settings = json.loads((base / "corepilot/settings.json").read_text(encoding="utf-8"))
            choice = settings.get("language") if isinstance(settings, dict) else None
        except (OSError, ValueError, RecursionError):
            choice = None
    _language = "en" if choice == "en" else "zh"
    apply_locale()


def profile_name(name, saved=()):
    """Translate built-in display names while keeping profile keys stable."""
    if not is_english():
        return name
    label = {
        "性能优先": "Performance",
        "日常均衡": "Balanced",
        "安静节能": "Quiet",
        "电池续航": "Battery saver",
    }.get(name, name)
    if label != name and label in saved:
        return label + " (built-in)"
    return label
