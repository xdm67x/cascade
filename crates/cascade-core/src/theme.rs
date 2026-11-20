//! Cascade visual identity: the dark Linear/Zed-inspired design tokens.
//!
//! Values are the exact colours of the NiceGUI theme (`ui/theme.py`) so the
//! Rust application is visually indistinguishable from its predecessor.

/// Window background.
pub const BG: u32 = 0x0B0D11;
/// Column / panel surface.
pub const SURFACE: u32 = 0x13161C;
pub const SURFACE_2: u32 = 0x171B23;
pub const SURFACE_3: u32 = 0x1D2230;
pub const BORDER: u32 = 0x222631;
pub const BORDER_STRONG: u32 = 0x2C3240;
pub const TEXT: u32 = 0xE6E8EE;
pub const TEXT_STRONG: u32 = 0xD7DBE5;
pub const TEXT_SOFT: u32 = 0xC4CBD8;
pub const MUTED: u32 = 0x8B93A7;
pub const FAINT: u32 = 0x5A6172;
pub const ACCENT: u32 = 0x6366F1;
pub const ACCENT_SOFT: u32 = 0x818CF8;
pub const VIOLET: u32 = 0x8B5CF6;
pub const DANGER: u32 = 0xEF4444;
pub const DANGER_TEXT: u32 = 0xF87171;
pub const SUCCESS: u32 = 0x10B981;
pub const SUCCESS_TEXT: u32 = 0x34D399;
pub const WARNING: u32 = 0xF59E0B;
pub const WARNING_TEXT: u32 = 0xFCD34D;
pub const CONSOLE_BG: u32 = 0x08090D;

/// Semi-transparent overlay used for card hover / drop targets (`rgba`).
pub const OVERLAY_ACCENT: u32 = 0x101128; // accent @ ~7 % on BG
pub const OVERLAY_DANGER: u32 = 0x1F1418;

pub const FONT_UI: &str = "SF Pro Text";
pub const FONT_DISPLAY: &str = "SF Pro Display";
pub const FONT_MONO: &str = "SF Mono";

/// Base corner radius of cards and inputs.
pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS_MD: f32 = 8.0;
pub const RADIUS_LG: f32 = 12.0;
pub const RADIUS_XL: f32 = 14.0;

pub const HEADER_HEIGHT: f32 = 64.0;
pub const DRAWER_WIDTH: f32 = 640.0;
