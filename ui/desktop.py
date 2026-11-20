"""Desktop-shell integration: application name, icon and Dock tile.

The packaged ``Cascade.app`` carries its own ``.icns`` and bundle name, so this
module only fills the gaps macOS leaves when the app runs from source: the
generic Python Dock tile and the window title.
"""

from __future__ import annotations

import sys
from pathlib import Path

APP_NAME = "Cascade"
ASSETS = Path(__file__).resolve().parent.parent / "assets"
DOCK_ICON = ASSETS / "icon-256.png"


def apply_dock_icon(icon: Path | None = None) -> None:
    """Set the Dock icon of the current process (no-op outside macOS).

    Must run in the process that owns the Cocoa app, i.e. the pywebview window
    process — see :func:`window_start_args`.
    """
    if sys.platform != "darwin":
        return
    icon = icon or DOCK_ICON
    if not icon.exists():
        return
    try:
        from AppKit import NSApplication, NSImage  # pyright: ignore[reportAttributeAccessIssue]
    except ImportError:  # pyobjc missing: keep the default icon
        return
    image = NSImage.alloc().initWithContentsOfFile_(str(icon))
    if image is None:
        return
    NSApplication.sharedApplication().setApplicationIconImage_(image)


def window_start_args() -> dict[str, object]:
    """Extra ``webview.start`` arguments for NiceGUI's native window process."""
    if sys.platform != "darwin":
        return {}
    return {"func": apply_dock_icon}
