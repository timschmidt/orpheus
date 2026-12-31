//! Status bar and bottom strip (05 §4).

use crate::event::{BtState, Source};
use crate::font::{FontId, TextSize};
use crate::geom::Rect;
use crate::gfx::{Align, Gfx, STRIP};
use crate::icons::{self, Icon};
use crate::text::StrBuf;
use crate::theme::Role;

/// Everything the status bar shows. Compared with the last drawn value to
/// decide whether to redraw.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Status {
    /// Hours and minutes; `None` shows the screen title instead.
    pub clock: Option<(u8, u8)>,
    pub battery: u8,
    pub charging: bool,
    pub bt: BtState,
    pub source: Source,
    pub locked: bool,
    pub sleep_timer: bool,
    pub alarm: bool,
    pub activity: bool,
}

/// Draw the status bar into the current area (128 × 14).
/// Icons are placed right to left in priority order (battery, charging,
/// Bluetooth, source, lock, sleep timer, alarm, activity); those that would
/// collide with the clock are left out. A title (clock off) gets at least
/// half the bar.
pub fn draw_status_bar(g: &mut Gfx<'_>, s: &Status, title: Option<&str>) {
    if g.classic {
        draw_status_bar_classic(g, s, title);
        return;
    }
    let (w, h) = g.size();
    g.fill_role(Rect::new(0, 0, w, h), Role::Surface);
    let text = g.c(Role::Text);
    let mut clock = StrBuf::<8>::new();
    let label = match s.clock {
        Some((hh, mm)) => {
            clock.push_u32_padded(u32::from(hh), 2);
            clock.push(':');
            clock.push_u32_padded(u32::from(mm), 2);
            Some(clock.as_str())
        }
        None => title,
    };
    let label_w = match (label, s.clock) {
        (Some(l), Some(_)) => g.measure(l, FontId::UiBold),
        (Some(l), None) => g.measure(l, FontId::UiBold).min(w / 2),
        (None, _) => 0,
    };
    let reserved = 5 + label_w + 4;
    let mut x = w - 4;
    // Battery: 18 x 9 outline with a nub, five 2 px segments.
    x -= 20;
    draw_battery(g, x, 3, s.battery, s.charging);
    let dim = g.c(Role::TextDim);
    let warn = g.c(Role::Warning);
    let good = g.c(Role::Good);
    let acc = g.c(Role::Accent);
    let mut wanted: [Option<(&Icon, u16)>; 7] = [None; 7];
    if s.charging {
        wanted[0] = Some((&icons::BOLT, good));
    }
    wanted[1] = match s.bt {
        BtState::Off => None,
        BtState::On => Some((&icons::BT_ON, dim)),
        BtState::Connected => Some((&icons::BT_CONNECTED, text)),
        BtState::Streaming => Some((&icons::BT_STREAMING, text)),
    };
    wanted[2] = match s.source {
        Source::Idle => None,
        Source::Playing => Some((&icons::PLAY, text)),
        Source::Paused => Some((&icons::PAUSE, text)),
        Source::Recording => Some((&icons::RECORD, warn)),
        Source::Radio => Some((&icons::FM, text)),
    };
    if s.locked {
        wanted[3] = Some((&icons::LOCK, text));
    }
    if s.sleep_timer {
        wanted[4] = Some((&icons::MOON, text));
    }
    if s.alarm {
        wanted[5] = Some((&icons::BELL, text));
    }
    if s.activity {
        wanted[6] = Some((&icons::DOT, acc));
    }
    for (ic, c) in wanted.into_iter().flatten() {
        let nx = x - i16::from(ic.w) - 3;
        if nx < reserved {
            break;
        }
        x = nx;
        g.icon(x, (h - i16::from(ic.h)) / 2, ic, c);
    }
    if let Some(l) = label {
        g.text_in(5, 11, x - 4 - 5, l, FontId::UiBold, text, Align::Left);
    }
}

/// Left edge of the Classic status bar title box (leaves clear separation from
/// the 10 px left transport icon drawn at x = 5..15).
const CLASSIC_TITLE_X: i16 = 18;
/// Right margin reserved for the 20 px battery icon at `w - 24..w - 4` plus a
/// 2 px gap (`128 - 102 = 26`).
const CLASSIC_TITLE_RIGHT: i16 = 26;

/// Available title width in the Classic status bar for a bar of width `w`.
#[must_use]
pub const fn classic_title_width(w: i16) -> i16 {
    let avail = w - CLASSIC_TITLE_X - CLASSIC_TITLE_RIGHT;
    if avail > 0 { avail } else { 0 }
}

fn draw_status_bar_classic(g: &mut Gfx<'_>, s: &Status, title: Option<&str>) {
    let (w, h) = g.size();
    g.fill_role(Rect::new(0, 0, w, h), Role::Surface);
    g.fill(Rect::new(0, 0, w, h / 2), g.pal.mix(Role::Surface, Role::Bg, 90));
    g.hline(0, h - 1, w, g.pal.mix(Role::Surface, Role::TextDim, 140));
    let text = g.c(Role::Text);
    let dim = g.c(Role::TextDim);
    let warn = g.c(Role::Warning);
    let good = g.c(Role::Good);
    let left_ic = match s.source {
        Source::Playing => Some((&icons::PLAY, text)),
        Source::Paused => Some((&icons::PAUSE, text)),
        Source::Recording => Some((&icons::RECORD, warn)),
        _ => None,
    };
    if let Some((ic, c)) = left_ic {
        g.icon(5, (h - i16::from(ic.h)) / 2, ic, c);
    }
    let title_box_w = classic_title_width(w);
    let title_w = title.map_or(0, |l| g.measure(l, FontId::UiBold).min(title_box_w));
    let reserved = (CLASSIC_TITLE_X + (title_box_w + title_w) / 2 + 2).max(CLASSIC_TITLE_X);
    let mut x = w - 4;
    x -= 20;
    draw_battery(g, x, 3, s.battery, s.charging);
    let mut wanted: [Option<(&Icon, u16)>; 2] = [None; 2];
    if s.charging {
        wanted[0] = Some((&icons::BOLT, good));
    }
    wanted[1] = match s.bt {
        BtState::Off => None,
        BtState::On => Some((&icons::BT_ON, dim)),
        BtState::Connected => Some((&icons::BT_CONNECTED, text)),
        BtState::Streaming => Some((&icons::BT_STREAMING, text)),
    };
    for (ic, c) in wanted.into_iter().flatten() {
        let nx = x - i16::from(ic.w) - 3;
        if nx < reserved {
            break;
        }
        x = nx;
        g.icon(x, (h - i16::from(ic.h)) / 2, ic, c);
    }
    if let Some(l) = title {
        g.text_in(CLASSIC_TITLE_X, 11, title_box_w, l, FontId::UiBold, text, Align::Center);
    }
}

fn draw_battery(g: &mut Gfx<'_>, x: i16, y: i16, pct: u8, charging: bool) {
    let low = pct < 10 && !charging;
    let outline = if low { g.c(Role::Warning) } else { g.c(Role::Text) };
    let body = Rect::new(x, y, 18, 9);
    g.stroke_round(body, 2, outline);
    g.fill(Rect::new(x + 18, y + 3, 2, 3), outline);
    let lit = if pct == 0 { 0 } else { (i16::from(pct.min(100)) + 19) / 20 };
    let seg = if charging {
        g.c(Role::Good)
    } else if low {
        g.c(Role::Warning)
    } else {
        g.c(Role::Text)
    };
    for i in 0..5 {
        let r = Rect::new(x + 2 + i * 3, y + 2, 2, 5);
        if i < lit {
            g.fill(r, seg);
        }
    }
}

/// The mini-player strip contents (05 §4 "Strip").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MiniPlayer<'a> {
    pub title: &'a str,
    pub playing: bool,
    /// 0..=1000.
    pub progress: u16,
}

/// The strip's face and baseline at the text size (A11Y-2): the 16 px
/// face for both large sizes (the 18 px strip holds no more).
fn strip_font(g: &Gfx<'_>) -> (FontId, i16) {
    match g.text {
        TextSize::Normal => (FontId::Ui, 13),
        _ => (FontId::Large, 14),
    }
}

/// Draw a hint line into the current area (128 × 18).
pub fn draw_hint(g: &mut Gfx<'_>, hint: &str) {
    let (w, h) = g.size();
    g.fill_role(Rect::new(0, 0, w, h), Role::Bg);
    let rule = g.pal.mix(Role::Bg, Role::TextDim, 60);
    g.hline(0, 0, w, rule);
    let c = g.c(Role::TextDim);
    let (f, base) = strip_font(g);
    g.text_in(4, base, w - 8, hint, f, c, Align::Center);
}

/// Blank strip.
pub fn draw_blank_strip(g: &mut Gfx<'_>) {
    g.clear(Role::Bg);
}

const MINI_X: i16 = 18;

/// Pixels by which a mini-player title overflows its space.
pub fn mini_player_overflow(g: &mut Gfx<'_>, title: &str) -> i16 {
    let avail = STRIP.w - MINI_X - 4;
    let (f, _) = strip_font(g);
    (g.measure(title, f) - avail).max(0)
}

/// Draw the mini-player into the current area (128 × 18), the title
/// scrolled left by `scroll` pixels (see `marquee_offset`).
pub fn draw_mini_player(g: &mut Gfx<'_>, m: &MiniPlayer<'_>, scroll: i16) {
    let (w, h) = g.size();
    g.fill_role(Rect::new(0, 0, w, h), Role::Surface);
    let track = g.pal.mix(Role::Surface, Role::TextDim, 70);
    g.fill(Rect::new(0, 0, w, 2), track);
    let pw = i16::try_from(i32::from(w) * i32::from(m.progress.min(1000)) / 1000).unwrap_or(0);
    let acc = g.c(Role::Accent);
    g.fill(Rect::new(0, 0, pw, 2), acc);
    let text = g.c(Role::Text);
    g.icon(4, 6, if m.playing { &icons::PLAY } else { &icons::PAUSE }, text);
    let avail = w - MINI_X - 4;
    // Baseline 14 in both sizes: the 16 px face's descenders end on the
    // strip's last row.
    let (f, _) = strip_font(g);
    let base = 14;
    if scroll > 0 {
        g.with_clip(Rect::new(MINI_X, 2, avail, h - 2), |g| g.text(MINI_X - scroll, base, m.title, f, text));
    } else {
        g.text_in(MINI_X, base, avail, m.title, f, text, Align::Left);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::gfx::{DirtySet, FB_PIXELS, STATUS_BAR};
    use crate::theme::{Accent, Theme};

    #[test]
    fn classic_status_bar_gloss_hairline_and_play_icon() {
        let mut fb = std::vec![0u16; FB_PIXELS];
        let mut dirty = DirtySet::new();
        let pal = Theme::Classic.palette(Accent::Blue);
        let status =
            Status { clock: Some((12, 34)), battery: 80, source: Source::Playing, ..Status::default() };
        {
            let mut g = Gfx::new(&mut fb, &mut dirty, pal, None);
            g.classic = true;
            g.with_area(STATUS_BAR, |g| draw_status_bar(g, &status, Some("Music")));
        }
        // Top-half glossy highlight at (0, 0) differs from lower-half Surface at (0, 8).
        assert_eq!(fb[0], pal.mix(Role::Surface, Role::Bg, 90));
        assert_eq!(fb[8 * 128], pal.get(Role::Surface));
        // Bottom 1 px hairline divider at y = 13.
        assert_eq!(fb[13 * 128], pal.mix(Role::Surface, Role::TextDim, 140));
        // Left play icon rendered in Text colour around x=6..10, y=5..7.
        assert_eq!(fb[6 * 128 + 6], pal.get(Role::Text));
    }

    /// Regression (2026-12-26): Classic status bar truncated `"Now Playing"`
    /// to `"Now Play..."` with Pixel Operator Bold (`ui16_po_b.yfnt`) when
    /// `title_box_w` was `w - 52` (76 px).
    #[test]
    fn regress_classic_now_playing_title_fits_without_truncation() {
        let mut fb = std::vec![0u16; FB_PIXELS];
        let mut dirty = DirtySet::new();
        let pal = Theme::Classic.palette(Accent::Blue);
        let mut g = Gfx::new(&mut fb, &mut dirty, pal, None);
        let avail = classic_title_width(STATUS_BAR.w);
        let w = g.measure("Now Playing", FontId::UiBold);
        assert!(
            w <= avail,
            "\"Now Playing\" ({w} px in UI_BOLD) must fit in Classic status bar title width ({avail} px)"
        );
        // Clear separation from left play icon (5..15) and right battery (104..124).
        assert!(CLASSIC_TITLE_X >= 5 + i16::from(icons::PLAY.w) + 2);
        assert!(CLASSIC_TITLE_X + avail <= STATUS_BAR.w - 24 - 2);
    }
}
