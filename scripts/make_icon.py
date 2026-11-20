"""Generate the Cascade app icon (SVG sources, PNG set and macOS .icns).

The mark is a full-bleed squircle with the brand gradient and two white
"cascade" waves; the same geometry feeds the SVG sources, the raster icons and
the favicon used by the web UI, so nothing can drift apart.

Usage::

    uv run --with pillow python scripts/make_icon.py
"""

from __future__ import annotations

import shutil
import subprocess
import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageOps

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"

# Brand tokens (kept in sync with ui/theme.py).
ACCENT = "#6366F1"
VIOLET = "#8B5CF6"
BG = "#0B0D11"

SIZE = 1024
SUPERSAMPLE = 4  # Pillow has no antialiasing: draw big, downscale once.
CORNER = 0.2237  # macOS squircle-ish corner radius relative to the icon box.

# Waves, in unit coordinates of the icon box: start x, end x, y, amplitude.
WAVES = ((0.17, 0.83, 0.375, 0.09), (0.17, 0.83, 0.625, 0.09))
STROKE = 0.078
WAVE_OPACITY = (255, 150)


def _bezier(points: tuple[tuple[float, float], ...], steps: int = 160):
    """Sample one cubic Bézier segment."""
    (x0, y0), (x1, y1), (x2, y2), (x3, y3) = points
    for i in range(steps + 1):
        t = i / steps
        u = 1 - t
        yield (
            u**3 * x0 + 3 * u**2 * t * x1 + 3 * u * t**2 * x2 + t**3 * x3,
            u**3 * y0 + 3 * u**2 * t * y1 + 3 * u * t**2 * y2 + t**3 * y3,
        )


def _wave_points(xa: float, xb: float, y: float, amp: float) -> list[tuple[float, float]]:
    """S-curve made of two mirrored cubic segments, in pixels."""
    mid = (xa + xb) / 2
    first = (xa, y), (xa + (mid - xa) / 3, y - amp), (xa + 2 * (mid - xa) / 3, y - amp), (mid, y)
    second = (mid, y), (mid + (xb - mid) / 3, y + amp), (mid + 2 * (xb - mid) / 3, y + amp), (xb, y)
    return [p for seg in (first, second) for p in _bezier(seg)]


def _diagonal_gradient(size: int) -> Image.Image:
    """ACCENT -> VIOLET along the top-left/bottom-right diagonal."""
    ramp = Image.linear_gradient("L").resize((size, size))
    diag = ImageChops.add(ramp, ramp.rotate(90), scale=2.0)
    return ImageOps.colorize(diag.convert("L"), black=ACCENT, white=VIOLET)


def render_icon(size: int = SIZE, background: str | None = None) -> Image.Image:
    """Render the icon at ``size`` px, optionally on a rounded dark plate."""
    big = size * SUPERSAMPLE
    plate = _diagonal_gradient(big)

    mask = Image.new("L", (big, big), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, big - 1, big - 1), radius=int(big * CORNER), fill=255)

    icon = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    if background:
        # Favicon variant: the mark sits on a dark rounded plate.
        plate = Image.new("RGB", (big, big), background)
        icon.paste(plate, (0, 0), mask)
    else:
        icon.paste(plate, (0, 0), mask)

    # Waves: the first one is solid, the second one faded, like the favicon.
    for (xa, xb, y, amp), opacity in zip(WAVES, WAVE_OPACITY, strict=True):
        layer = Image.new("RGBA", (big, big), (255, 255, 255, 0))
        draw = ImageDraw.Draw(layer)
        radius = big * STROKE / 2
        # Stamping round caps along the curve beats ImageDraw.line here: its
        # joints produce hairline spikes on a densely sampled Bézier.
        for x, py in _wave_points(xa * big, xb * big, y * big, amp * big):
            draw.ellipse((x - radius, py - radius, x + radius, py + radius), fill=(255, 255, 255, opacity))
        icon = Image.alpha_composite(icon, Image.composite(layer, Image.new("RGBA", (big, big), (0, 0, 0, 0)), mask))

    return icon.resize((size, size), Image.Resampling.LANCZOS)


def _svg_path(xa: float, xb: float, y: float, amp: float, box: int) -> str:
    """Same S-curve as ``_wave_points`` but as an SVG path string."""
    x0, x1, yy, a = xa * box, xb * box, y * box, amp * box
    mid = (x0 + x1) / 2
    dx1, dx2 = (mid - x0) / 3, 2 * (mid - x0) / 3
    ex1, ex2 = (x1 - mid) / 3, 2 * (x1 - mid) / 3
    return (
        f"M{x0:.1f} {yy:.1f}"
        f"C{x0 + dx1:.1f} {yy - a:.1f} {x0 + dx2:.1f} {yy - a:.1f} {mid:.1f} {yy:.1f}"
        f"C{mid + ex1:.1f} {yy + a:.1f} {mid + ex2:.1f} {yy + a:.1f} {x1:.1f} {yy:.1f}"
    )


def write_svgs() -> None:
    """Write the app logo and the web favicon from the same geometry."""
    box = SIZE
    paths = "\n  ".join(
        f'<path d="{_svg_path(xa, xb, y, amp, box)}" stroke="#fff" '
        f'stroke-opacity="{opacity / 255:.2f}" stroke-width="{box * STROKE:.1f}" '
        'fill="none" stroke-linecap="round"/>'
        for (xa, xb, y, amp), opacity in zip(WAVES, WAVE_OPACITY, strict=True)
    )
    logo = f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {box} {box}" width="{box}" height="{box}">
  <defs>
    <linearGradient id="cascade" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0" stop-color="{ACCENT}"/>
      <stop offset="1" stop-color="{VIOLET}"/>
    </linearGradient>
  </defs>
  <rect width="{box}" height="{box}" rx="{box * CORNER:.0f}" fill="url(#cascade)"/>
  {paths}
</svg>
"""
    (ASSETS / "cascade.svg").write_text(logo)

    favicon_box = 64
    favicon_paths = "\n  ".join(
        f'<path d="{_svg_path(xa, xb, y, amp, favicon_box)}" stroke="#fff" '
        f'stroke-opacity="{opacity / 255:.2f}" stroke-width="{favicon_box * STROKE:.1f}" '
        'fill="none" stroke-linecap="round"/>'
        for (xa, xb, y, amp), opacity in zip(WAVES, WAVE_OPACITY, strict=True)
    )
    favicon = f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {favicon_box} {favicon_box}">
  <defs>
    <linearGradient id="g" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0" stop-color="{ACCENT}"/>
      <stop offset="1" stop-color="{VIOLET}"/>
    </linearGradient>
  </defs>
  <rect width="{favicon_box}" height="{favicon_box}" rx="16" fill="{BG}"/>
  <rect x="8" y="8" width="48" height="48" rx="12" fill="url(#g)"/>
  {favicon_paths}
</svg>
"""
    (ASSETS / "favicon.svg").write_text(favicon)


def write_icns() -> None:
    """Build assets/Cascade.icns with Apple's iconutil (macOS only)."""
    if sys.platform != "darwin" or shutil.which("iconutil") is None:
        print("iconutil not available: skipping .icns generation")
        return

    iconset = ASSETS / "Cascade.iconset"
    if iconset.exists():
        shutil.rmtree(iconset)
    iconset.mkdir()
    for base in (16, 32, 128, 256, 512):
        render_icon(base).save(iconset / f"icon_{base}x{base}.png")
        render_icon(base * 2).save(iconset / f"icon_{base}x{base}@2x.png")
    subprocess.run(
        ["iconutil", "-c", "icns", str(iconset), "-o", str(ASSETS / "Cascade.icns")],
        check=True,
    )
    shutil.rmtree(iconset)


def main() -> None:
    ASSETS.mkdir(exist_ok=True)
    # 256 px is what the Dock icon helper loads; the .icns covers the bundle.
    render_icon(256).save(ASSETS / "icon-256.png")
    write_svgs()
    write_icns()
    for name in ("icon-256.png", "favicon.svg", "cascade.svg", "Cascade.icns"):
        path = ASSETS / name
        print(f"{path.relative_to(ROOT)}  {path.stat().st_size} bytes" if path.exists() else f"{name} MISSING")


if __name__ == "__main__":
    main()
