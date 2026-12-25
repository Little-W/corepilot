"""CorePilot display languages. Protocol values and saved names stay unchanged."""

import json
import os
from pathlib import Path

LANGUAGES = {"zh": "简体中文", "en": "English"}
_language = "en" if os.environ.get("COREPILOT_LANGUAGE") == "en" else "zh"


def language():
    return _language


def is_english():
    return _language == "en"


def tr(zh, en):
    return en if is_english() else zh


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
    os.environ["LANGUAGE"] = tr("zh_CN:zh", "en_US:en")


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
