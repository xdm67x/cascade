# -*- mode: python ; coding: utf-8 -*-
"""PyInstaller spec: Cascade as a single-file macOS application bundle.

Build with ``scripts/build_macos.sh`` (or ``uv run pyinstaller Cascade.spec``).
The result is ``dist/Cascade.app``: a windowed bundle whose only executable is
one self-contained arm64 binary.
"""

from pathlib import Path

from PyInstaller.utils.hooks import collect_data_files, collect_submodules

ROOT = Path(SPECPATH).resolve()
APP_NAME = "Cascade"
ICON = str(ROOT / "assets" / "Cascade.icns")

# Runtime assets (favicon, icons) plus package data that is loaded from disk.
datas = [(str(ROOT / "assets"), "assets")]
datas += collect_data_files("nicegui")
datas += collect_data_files("litellm", includes=["**/*.json", "**/*.yaml"])

hiddenimports = [
    # pywebview's macOS backend and the providers litellm resolves dynamically.
    "webview.platforms.cocoa",
    "litellm",
    # SQLAlchemy imports the driver and greenlet lazily.
    "aiosqlite",
    "greenlet",
    "sqlalchemy.dialects.sqlite.aiosqlite",
    # uvicorn resolves these by string, so PyInstaller cannot see them.
    "uvicorn.logging",
    "uvicorn.loops.auto",
    "uvicorn.loops.asyncio",
    "uvicorn.protocols.http.auto",
    "uvicorn.protocols.http.h11_impl",
    "uvicorn.protocols.websockets.auto",
    "uvicorn.lifespan.on",
]
# litellm ships hundreds of provider/integration modules; Cascade only calls
# litellm.acompletion. The proxy/gateway and MCP client are skipped outright,
# and on_error="ignore" silences the rest: they are optional integrations whose
# extras (backoff, mcp, opentelemetry-sdk) are not installed on purpose.
OPTIONAL_LITELLM = ("litellm.proxy", "litellm.mcp_client")
hiddenimports += collect_submodules(
    "litellm",
    filter=lambda name: not name.startswith(OPTIONAL_LITELLM),
    on_error="ignore",
)

excludes = [
    "tkinter",
    "PyQt5",
    "PyQt6",
    "PySide2",
    "PySide6",
    "matplotlib",
    "scipy",
    "pandas",
    "IPython",
    "pytest",
    "ruff",
    "litellm.proxy",
    "litellm.mcp_client",
]

a = Analysis(
    [str(ROOT / "main.py")],
    pathex=[str(ROOT)],
    binaries=[],
    datas=datas,
    hiddenimports=hiddenimports,
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    excludes=excludes,
    noarchive=False,
    optimize=0,
)

pyz = PYZ(a.pure)

# A single self-contained binary; scripts/build_macos.sh wraps it in
# Cascade.app with its own Info.plist (PyInstaller's BUNDLE + onefile combo is
# deprecated and would stop being a single file anyway).
exe = EXE(
    pyz,
    a.scripts,
    a.binaries,
    a.datas,
    [],
    name=APP_NAME,
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=False,
    console=False,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch="arm64",
    codesign_identity=None,
    entitlements_file=None,
    icon=ICON,
)
