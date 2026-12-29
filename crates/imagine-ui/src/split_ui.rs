//! Cadres, commandes et aperçus de la vue partagée.

use imagine_core::{
    compute_split_geometry, equalize_ratios, split_display_url, EngineKind, InternalPage,
    SplitDivider, SplitDividerKind, SplitEdge, SplitGroup, SplitLayout, SplitRect, TabMeta,
};
use imagine_engine::Rect;
use imagine_gpu::{Color, FontWeight, Quad, QuadIcon, TextAlign, TextSpan};

use crate::draw::{approx_text_width, r, safe_text_width, truncate, Painter, DISABLED_ALPHA};
use crate::layout::{
    clamp_safe, compact_glass_border, compact_glass_fill, draw_padlock, glass_quad, tab_icon,
    tab_icon_alpha, tab_title, FrameOutput, RenderInput, SPLIT_PANE_HEADER_H, SPLIT_PANE_PAD,
    TAB_BAR_H,
};
use crate::pages;
use crate::state::{PlatformChrome, SplitDividerDragVisual, UiAction};
use crate::tokens::TypeScale;

pub(crate) const SPLIT_BUTTON_W: f32 = 28.0;
pub(crate) const SPLIT_POPOVER_RADIUS: f32 = 14.0;
pub(crate) const PANE_MENU_RADIUS: f32 = 12.0;
const SPLIT_PICKER_ADDRESS: &str = "Choisir un onglet ou saisir une adresse";
const PANE_RADIUS: f32 = 10.0;

pub(crate) fn draw_split_icon(p: &mut Painter, area: Rect, width: f32, color: Color) {
    let width = width.min(area.width).min(area.height * 1.25);
    let height = width * 0.8;
    let x = area.x + (area.width - width) / 2.0;
    let y = area.y + (area.height - height) / 2.0;
    p.push_quad(
        Quad::rounded(x, y, width, height, Color::TRANSPARENT, 2.5).with_border(color, 1.4),
    );
    p.quad(
        r(x + (width - 1.25) / 2.0, y + 1.0, 1.25, height - 2.0),
        color,
        0.5,
    );
}

pub(crate) fn draw_split_button(
    p: &mut Painter,
    input: &RenderInput<'_>,
    button: Rect,
    alpha: f32,
    out: &mut FrameOutput,
) {
    let pal = p.pal;
    let action = UiAction::ToggleSplitPopover;
    let active = out.split_active || input.ui.split_popover_open;
    if active || p.is_hovered(&action) {
        let fill = if active {
            pal.accent_soft
        } else {
            pal.surface_hover
        };
        p.quad(button, fill.with_alpha(alpha), 8.0);
    }
    let color = if active {
        pal.accent
    } else {
        pal.text_secondary
    };
    draw_split_icon(p, button, 15.0, color.with_alpha(alpha));
    p.hit(button, action);
    out.split_button_rect = Some(button);
}

pub(crate) fn draw_selected_tab(p: &mut Painter, rect: Rect, radius: f32, alpha: f32) {
    p.push_quad(
        Quad::rounded(
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            p.pal.accent_soft.with_alpha(alpha),
            radius,
        )
        .with_border(p.pal.accent.with_alpha(alpha), 1.5),
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_group_tab(
    p: &mut Painter,
    input: &RenderInput<'_>,
    group: &SplitGroup,
    tabs: &[TabMeta],
    rect: Rect,
    hit_rc: Rect,
    alpha: f32,
    out: &mut FrameOutput,
) {
    let pal = p.pal;
    let active = input
        .browser
        .active_tab
        .is_some_and(|id| group.panes.contains(&id));
    let hovered = tabs
        .iter()
        .any(|tab| p.is_hovered(&UiAction::ActivateSplitPane(tab.id)));
    if active {
        p.push_quad(
            Quad::rounded(
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                pal.surface.with_alpha(alpha),
                10.0,
            )
            .with_border(pal.border.with_alpha(alpha), 1.0)
            .with_shadow(pal.shadow.with_alpha(pal.shadow.a * 0.45 * alpha), 8.0, 2.0),
        );
    } else if hovered {
        p.quad(rect, pal.surface_hover.with_alpha(0.65 * alpha), 10.0);
    }

    let icon_space = (rect.width * 0.25).min(28.0);
    let close_space = if active {
        (rect.width * 0.25).min(24.0)
    } else {
        4.0
    };
    let segment_width = (rect.width - icon_space - close_space).max(0.0) / tabs.len() as f32;
    let icon = if active {
        pal.accent_text
    } else {
        pal.text_muted
    };
    draw_split_icon(
        p,
        r(rect.x, rect.y, icon_space, rect.height),
        13.0,
        icon.with_alpha(alpha),
    );

    let primary_tab = group
        .panes
        .get(group.active_pane)
        .copied()
        .filter(|id| tabs.iter().any(|tab| tab.id == *id))
        .or_else(|| tabs.first().map(|tab| tab.id));
    if let Some(tab) = primary_tab {
        p.hit(hit_rc, UiAction::ActivateSplitPane(tab));
    }
    for (index, tab) in tabs.iter().enumerate() {
        let segment = r(
            rect.x + icon_space + index as f32 * segment_width,
            rect.y,
            segment_width,
            rect.height,
        );
        let action = UiAction::ActivateSplitPane(tab.id);
        let focused = active && group.panes.get(group.active_pane) == Some(&tab.id);
        if input.ui.split_selected_tabs.contains(&tab.id) {
            draw_selected_tab(p, inset(segment, 2.0), 6.0, alpha);
        } else if input.ui.dragging_tab == Some(tab.id) || (active && p.is_hovered(&action)) {
            p.quad(
                inset(segment, 2.0),
                pal.surface_hover.with_alpha(alpha),
                6.0,
            );
        }
        if index > 0 {
            p.quad(
                r(segment.x, segment.y + 5.0, 1.0, segment.height - 10.0),
                pal.border.with_alpha(alpha),
                0.0,
            );
        }
        if segment.width >= 18.0 {
            let icon_x = if segment.width < 42.0 {
                segment.x + (segment.width - 14.0) / 2.0
            } else {
                segment.x + 5.0
            };
            tab_icon_alpha(
                p,
                tab,
                r(
                    icon_x,
                    segment.y + (segment.height - 14.0) / 2.0,
                    14.0,
                    14.0,
                ),
                alpha,
            );
        }
        if segment.width >= 42.0 {
            let title = r(
                segment.x + 23.0,
                segment.y,
                segment.width - 28.0,
                segment.height,
            );
            let color = if focused {
                pal.text_primary
            } else {
                pal.text_secondary
            };
            let weight = if focused {
                FontWeight::SemiBold
            } else {
                FontWeight::Regular
            };
            p.text_ex(
                title,
                &pages::fit_label(&tab_title(tab), title.width, 12.0),
                12.0,
                color.with_alpha(alpha),
                weight,
                TextAlign::Left,
            );
        }
        if focused {
            p.quad(
                r(
                    segment.x + 4.0,
                    segment.y + segment.height - 2.0,
                    segment.width - 8.0,
                    2.0,
                ),
                pal.accent.with_alpha(alpha),
                1.0,
            );
        }
        p.hit(r(segment.x, hit_rc.y, segment.width, hit_rc.height), action);
        out.tab_rects.push((tab.id, segment));
    }
    if active {
        let close = r(
            rect.x + rect.width - close_space,
            rect.y + 4.0,
            close_space - 3.0,
            rect.height - 8.0,
        );
        p.icon_button_alpha(
            close,
            "×",
            pal.text_muted,
            alpha,
            UiAction::CloseSplitGroup(group.id),
        );
    }
}

fn inset(rect: Rect, pad: f32) -> Rect {
    let dx = pad.min(rect.width / 2.0);
    let dy = pad.min(rect.height / 2.0);
    r(
        rect.x + dx,
        rect.y + dy,
        rect.width - 2.0 * dx,
        rect.height - 2.0 * dy,
    )
}

fn split_rect(rect: Rect) -> SplitRect {
    SplitRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

fn rect(split: SplitRect) -> Rect {
    r(split.x, split.y, split.width, split.height)
}

fn pane_body_rect(pane: Rect, top: f32) -> Rect {
    r(
        pane.x + 1.0,
        pane.y + top,
        pane.width - 2.0,
        pane.height - top - 1.0,
    )
}

fn touches_split_top(pane: Rect, content: Rect) -> bool {
    pane.y <= content.y + SPLIT_PANE_PAD + 2.0
}

fn compact_header_offset(
    input: &RenderInput<'_>,
    pane: Rect,
    content: Rect,
    tabs_anim: f32,
) -> f32 {
    if !input.browser.settings.compact_tabs_pinned && touches_split_top(pane, content) {
        (TAB_BAR_H - 2.0) * tabs_anim
    } else {
        0.0
    }
}

pub(crate) fn pane_page_rect(
    input: &RenderInput<'_>,
    pane: Rect,
    tabs_anim: f32,
    out: &FrameOutput,
) -> Rect {
    let offset = if out.compact_active {
        compact_header_offset(input, pane, out.content_rect, tabs_anim)
    } else {
        0.0
    };
    pane_body_rect(pane, SPLIT_PANE_HEADER_H + offset)
}

pub(crate) fn draw_split_view(
    p: &mut Painter,
    input: &RenderInput<'_>,
    content: Rect,
    group: &SplitGroup,
    tabs_anim: f32,
    out: &mut FrameOutput,
) {
    let pal = p.pal;
    p.quad(content, pal.chrome_bg.with_alpha(1.0), 0.0);
    let geometry = compute_split_geometry(
        split_rect(inset(content, SPLIT_PANE_PAD)),
        group.layout,
        group.primary_ratio,
        group.secondary_ratio,
    );
    for (index, (&id, bounds)) in group.panes.iter().zip(geometry.panes).enumerate() {
        let Some(tab) = input.browser.tab(id) else {
            continue;
        };
        let pane = input
            .ui
            .split_animated_panes
            .get(&id)
            .copied()
            .unwrap_or_else(|| rect(bounds));
        let active = index == group.active_pane;
        out.pane_rects.push((id, pane));
        p.bordered(
            pane,
            pal.content_bg,
            PANE_RADIUS,
            if active {
                pal.border_strong
            } else {
                pal.border
            },
        );
        if !out.compact_active {
            let header = pane_header_rect(pane, 0.0);
            p.hit(header, UiAction::ActivateSplitPane(id));
            draw_pane_controls(p, input, tab, header, active, false, out);
        }

        if tab.engine == EngineKind::WebView {
            let top = if out.compact_active {
                1.0
            } else {
                SPLIT_PANE_HEADER_H
            };
            out.pane_webview_rects.push((id, pane_body_rect(pane, top)));
        } else {
            if out.compact_active {
                p.hit(pane, UiAction::ActivateSplitPane(id));
            }
            let body = pane_page_rect(input, pane, tabs_anim, out);
            if body.width > 0.0 && body.height > 0.0 {
                let mut page = pages::page_painter(p, input);
                page.hit(body, UiAction::ActivateSplitPane(id));
                // Le défilement au clavier ne suit que le volet actif.
                let kept = (!active).then(|| {
                    (
                        out.page_max_scroll_y,
                        out.page_scroll_viewport,
                        std::mem::take(&mut out.page_focus_targets),
                    )
                });
                pages::draw_page(&mut page, input, tab, body, out);
                if let Some((max_scroll_y, viewport, targets)) = kept {
                    out.page_max_scroll_y = max_scroll_y;
                    out.page_scroll_viewport = viewport;
                    out.page_focus_targets = targets;
                }
                pages::append_page_view(p, page, body);
            }
        }
    }

    let cross = geometry
        .dividers
        .iter()
        .find(|div| div.kind == SplitDividerKind::Cross)
        .map(|div| center(rect(div.rect)));
    for divider in geometry.dividers {
        draw_divider(p, input, divider, cross, out);
    }
}

fn pane_header_rect(pane: Rect, offset: f32) -> Rect {
    r(
        pane.x,
        pane.y + offset,
        pane.width,
        (pane.height - offset).min(SPLIT_PANE_HEADER_H),
    )
}

pub(crate) fn draw_compact_pane_controls(
    p: &mut Painter,
    input: &RenderInput<'_>,
    tabs_anim: f32,
    out: &mut FrameOutput,
) {
    for index in 0..out.pane_rects.len() {
        let (id, pane) = out.pane_rects[index];
        let Some(tab) = input.browser.tab(id) else {
            continue;
        };
        let offset = compact_header_offset(input, pane, out.content_rect, tabs_anim);
        let header = pane_header_rect(pane, offset);
        draw_pane_controls(
            p,
            input,
            tab,
            header,
            Some(id) == input.browser.active_tab,
            touches_split_top(pane, out.content_rect),
            out,
        );
    }
}

fn draw_pane_controls(
    p: &mut Painter,
    input: &RenderInput<'_>,
    tab: &TabMeta,
    header: Rect,
    active: bool,
    keep_tabs: bool,
    out: &mut FrameOutput,
) {
    let pal = p.pal;
    if header.width < 24.0 || header.height < 16.0 {
        return;
    }
    let gap = (header.width * 0.035).min(6.0);
    let bubble = 28.0_f32.min(header.width / 6.0).min(header.height);
    let bar_w = (header.width - 4.0 * (bubble + gap) - 2.0 * gap).min(340.0);
    let (cx, cy) = center(header);
    let bar_h = 30.0_f32.min(header.height);
    let bar = r(cx - bar_w / 2.0, cy - bar_h / 2.0, bar_w, bar_h);
    let back = r(
        bar.x - 2.0 * (gap + bubble),
        cy - bubble / 2.0,
        bubble,
        bubble,
    );
    let reload = r(bar.x - gap - bubble, back.y, bubble, bubble);
    let dots = r(bar.x + bar.width + gap, back.y, bubble, bubble);
    let action = tab.can_go_back.then_some(UiAction::PaneGoBack(tab.id));
    let color = if tab.can_go_back {
        pal.text_secondary
    } else {
        pal.text_muted.with_alpha(DISABLED_ALPHA)
    };
    pane_bubble(p, input, back, Some(QuadIcon::Back), color, action, out);
    let (icon, action) = if tab.is_loading {
        (QuadIcon::Stop, UiAction::PaneStopLoading(tab.id))
    } else {
        (QuadIcon::Reload, UiAction::PaneReload(tab.id))
    };
    pane_bubble(
        p,
        input,
        reload,
        Some(icon),
        pal.text_secondary,
        Some(action),
        out,
    );
    pane_bubble(
        p,
        input,
        dots,
        None,
        pal.text_secondary,
        Some(UiAction::TogglePaneMenu(tab.id)),
        out,
    );
    out.pane_dots_rects.push((tab.id, dots));
    out.pane_url_rects.push((tab.id, bar));

    let action = UiAction::PaneOpenOmnibox(tab.id);
    draw_pane_control_bg(p, input, bar, p.is_hovered(&action), (0.4, 9.0, 2.0), out);
    p.hit(bar, action);
    if keep_tabs {
        let left = (back.x - 6.0).max(0.0);
        let right = dots.x + dots.width + 6.0;
        out.compact_hover_keep_rects
            .push(r(left, 0.0, right - left, bar.y + bar.height + 6.0));
    }

    let url = split_display_url(&tab.url);
    let label = if InternalPage::from_url(&tab.url) == Some(InternalPage::SplitPicker)
        || url.domain.is_empty()
    {
        SPLIT_PICKER_ADDRESS
    } else {
        &url.domain
    };
    let font = 12.0;
    let lock_space = if url.is_https && bar.width >= 42.0 {
        14.0
    } else {
        0.0
    };
    let label = pages::fit_label(label, bar.width - lock_space - 14.0, font);
    let text_room = (bar.width - lock_space - 12.0).max(0.0);
    let label_w = if lock_space > 0.0 {
        (approx_text_width(&label, font) + 4.0).min(text_room)
    } else {
        text_room
    };
    let start = cx - (lock_space + label_w) / 2.0;
    if lock_space > 0.0 {
        draw_padlock(p, start, cy - 5.5, pal.text_muted);
    }
    p.text_ex(
        r(start + lock_space, bar.y, label_w, bar.height),
        &label,
        font,
        pal.text_primary,
        FontWeight::Medium,
        TextAlign::Center,
    );
    if active && input.ui.load_progress > 0.0 && input.ui.load_progress_alpha > 0.0 {
        let progress = input.ui.load_progress.clamp(0.05, 1.0);
        let color = pal
            .accent
            .with_alpha(pal.accent.a * input.ui.load_progress_alpha);
        p.quad(
            r(
                bar.x + 9.0,
                bar.y + bar.height - 2.5,
                (bar.width - 18.0).max(0.0) * progress,
                2.0,
            ),
            color,
            1.0,
        );
    } else if !active && tab.is_loading {
        p.quad(
            r(
                bar.x + 9.0,
                bar.y + bar.height - 2.5,
                (bar.width - 18.0).max(0.0) * 0.2,
                2.0,
            ),
            pal.accent,
            1.0,
        );
    }
}

fn pane_bubble(
    p: &mut Painter,
    input: &RenderInput<'_>,
    area: Rect,
    icon: Option<QuadIcon>,
    color: Color,
    action: Option<UiAction>,
    out: &mut FrameOutput,
) {
    let hovered = action.as_ref().is_some_and(|action| p.is_hovered(action));
    draw_pane_control_bg(p, input, area, hovered, (0.3, 7.0, 1.5), out);
    if let Some(icon) = icon {
        p.vector_icon(area, icon, 14.0_f32.min(area.width), 1.5, color);
    } else {
        let (x, y) = center(area);
        for dx in [-4.0, 0.0, 4.0] {
            p.quad(r(x + dx - 0.8, y - 0.8, 1.6, 1.6), color, 0.8);
        }
    }
    if let Some(action) = action.or(out.compact_active.then_some(UiAction::NoOp)) {
        p.hit(area, action);
    }
}

fn draw_pane_control_bg(
    p: &mut Painter,
    input: &RenderInput<'_>,
    area: Rect,
    hovered: bool,
    shadow: (f32, f32, f32),
    out: &mut FrameOutput,
) {
    let pal = p.pal;
    let radius = area.height / 2.0;
    let quad = if out.compact_active {
        out.floating_hit_regions.push((area, radius));
        out.floating_backdrop_regions.push((area, radius));
        glass_quad(
            input.ui.reduce_transparency,
            area,
            compact_glass_fill(input, hovered, 1.0),
            radius,
            compact_glass_border(input, pal, 1.0),
            (pal.shadow.with_alpha(pal.shadow.a * 0.75), 14.0, 4.0),
        )
    } else {
        let fill = if hovered {
            pal.surface_hover
        } else {
            pal.surface_alt
        };
        Quad::rounded(area.x, area.y, area.width, area.height, fill, radius)
            .with_border(pal.border, 1.0)
            .with_shadow(
                pal.shadow.with_alpha(pal.shadow.a * shadow.0),
                shadow.1,
                shadow.2,
            )
    };
    p.push_quad(quad);
}

fn center(rect: Rect) -> (f32, f32) {
    (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
}

fn centered_rect(center: (f32, f32), width: f32, height: f32) -> Rect {
    r(
        center.0 - width / 2.0,
        center.1 - height / 2.0,
        width,
        height,
    )
}

fn draw_divider(
    p: &mut Painter,
    input: &RenderInput<'_>,
    divider: SplitDivider,
    cross: Option<(f32, f32)>,
    out: &mut FrameOutput,
) {
    let gutter = rect(divider.rect);
    let (x, y) = center(gutter);
    let action = UiAction::StartSplitDividerDrag(divider.index);
    let dragged = input
        .ui
        .split_dragging_divider
        .is_some_and(|drag| drag.divider_index == divider.index && drag.kind == divider.kind);
    let color = if dragged || p.is_hovered(&action) {
        p.pal.accent
    } else {
        p.pal.text_muted.with_alpha(0.58)
    };
    let hit = match divider.kind {
        SplitDividerKind::Vertical => {
            let y = cross
                .filter(|&(_, cy)| (y - cy).abs() < 26.0)
                .map_or(y, |(_, cy)| (cy + gutter.y) / 2.0);
            let handle = centered_rect((x, y), 3.5, 36.0_f32.min(gutter.height));
            p.quad(handle, color, 1.75);
            centered_rect(center(gutter), gutter.width.max(10.0), gutter.height)
        }
        SplitDividerKind::Horizontal => {
            let x = cross
                .filter(|&(cx, _)| (x - cx).abs() < 26.0)
                .map_or(x, |(cx, _)| (cx + gutter.x) / 2.0);
            let handle = centered_rect((x, y), 36.0_f32.min(gutter.width), 3.5);
            p.quad(handle, color, 1.75);
            centered_rect(center(gutter), gutter.width, gutter.height.max(10.0))
        }
        SplitDividerKind::Cross => {
            p.quad(centered_rect((x, y), 14.0, 2.5), color, 1.25);
            p.quad(centered_rect((x, y), 2.5, 14.0), color, 1.25);
            gutter
        }
    };
    p.hit(hit, action);
    out.splitter_rects.push((divider.index, divider.kind, hit));
}

fn anchored_panel(anchor: Rect, viewport: Rect, width: f32, height: f32) -> Rect {
    let margin = 6.0_f32.min(viewport.width.min(viewport.height) / 4.0);
    let width = width.min(viewport.width - 2.0 * margin);
    let height = height.min(viewport.height - 2.0 * margin);
    let x = clamp_safe(
        anchor.x + anchor.width - width,
        margin,
        viewport.width - width - margin,
    );
    let below = anchor.y + anchor.height + 5.0;
    let above = anchor.y - height - 5.0;
    let y = if below + height > viewport.height - margin && above >= margin {
        above
    } else {
        below
    };
    r(
        x,
        clamp_safe(y, margin, viewport.height - height - margin),
        width,
        height,
    )
}

fn overlay_panel(p: &mut Painter, panel: Rect, radius: f32) {
    let pal = p.pal;
    p.push_quad(
        Quad::rounded(
            panel.x,
            panel.y,
            panel.width,
            panel.height,
            pal.overlay_bg,
            radius,
        )
        .with_border(pal.border, 1.0)
        .with_shadow(pal.shadow, 24.0, 7.0),
    );
    p.hit(panel, UiAction::NoOp);
}

pub(crate) fn draw_popover(
    p: &mut Painter,
    input: &RenderInput<'_>,
    anchor: Rect,
    viewport: Rect,
    split_active: bool,
) -> Rect {
    let pal = p.pal;
    let natural_height = if split_active { 286.0 } else { 246.0 };
    let panel = anchored_panel(anchor, viewport, 308.0, natural_height);
    overlay_panel(p, panel, SPLIT_POPOVER_RADIUS);
    let scale = panel.height / natural_height;
    let x = panel.x + 14.0;
    let y = panel.y;
    let width = (panel.width - 28.0).max(0.0);
    let shortcut = match input.platform {
        PlatformChrome::MacOs => "⌥⌘D",
        PlatformChrome::Windows => "Ctrl+Alt+D",
    };
    let shortcut_w = safe_text_width(shortcut, TypeScale::CAPTION.size) + 4.0;
    p.text_ex(
        r(x, y + 7.0 * scale, width - shortcut_w - 8.0, 30.0 * scale),
        "Diviser l’écran",
        13.0,
        pal.text_primary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    p.text_ex(
        r(
            x + width - shortcut_w,
            y + 7.0 * scale,
            shortcut_w,
            30.0 * scale,
        ),
        shortcut,
        TypeScale::CAPTION.size,
        pal.text_muted,
        FontWeight::Regular,
        TextAlign::Right,
    );

    let active = input
        .browser
        .active_split_group()
        .map_or(SplitLayout::Single, |group| group.layout);
    let gap = 7.0;
    let tile_w = (width - 2.0 * gap).max(0.0) / 3.0;
    for (index, layout) in SplitLayout::ALL.into_iter().enumerate() {
        let tile = r(
            x + (index % 3) as f32 * (tile_w + gap),
            y + (40.0 + (index / 3) as f32 * 80.0) * scale,
            tile_w,
            73.0 * scale,
        );
        let action = UiAction::SetSplitLayout(layout);
        let is_active = layout == active;
        let fill = if is_active {
            pal.accent_soft
        } else if p.is_hovered(&action) {
            pal.overlay_selected
        } else {
            pal.surface_alt
        };
        let border = if is_active {
            pal.accent
        } else {
            Color::TRANSPARENT
        };
        p.push_quad(
            Quad::rounded(tile.x, tile.y, tile.width, tile.height, fill, 8.0)
                .with_border(border, 1.5),
        );
        let preview = r(
            tile.x + 12.0,
            tile.y + 8.0 * scale,
            tile.width - 24.0,
            40.0 * scale,
        );
        draw_layout_preview(
            p,
            preview,
            layout,
            if is_active {
                pal.accent
            } else {
                pal.text_muted.with_alpha(0.44)
            },
        );
        let tile_label_size = TypeScale::CAPTION.size;
        p.centered(
            r(tile.x, tile.y + 49.0 * scale, tile.width, 22.0 * scale),
            &pages::fit_label(layout.label(), (tile.width - 4.0).max(0.0), tile_label_size),
            tile_label_size,
            pal.text_primary,
            FontWeight::Medium,
        );
        p.hit(tile, action);
    }

    let hint = r(x, y + 207.0 * scale, width, 34.0 * scale);
    p.list.push_text(
        TextSpan::new(
            hint.x,
            hint.y,
            hint.width,
            hint.height,
            "Astuce : faites glisser un onglet sur un bord de la fenêtre pour l’ouvrir à côté.",
            TypeScale::CAPTION.size,
            pal.text_secondary,
        )
        .with_line_height(15.0)
        .multiline(),
    );
    if split_active {
        let button = r(x, y + 241.0 * scale, width, 31.0 * scale);
        let action = UiAction::ExitSplitView;
        let state = crate::components::ControlState::from_ui(input.ui, &action, false, false);
        if button.height >= crate::tokens::ControlH::COMPACT - 2.0 {
            let aligned = r(
                button.x,
                button.y + (button.height - crate::tokens::ControlH::COMPACT) * 0.5,
                button.width,
                crate::tokens::ControlH::COMPACT,
            );
            crate::components::button(
                p,
                aligned,
                "Quitter la vue partagée",
                crate::components::ButtonVariant::Secondary,
                crate::components::ButtonSize::Compact,
                state,
                Some(action),
            );
        } else {
            let fill = if state.pressed {
                pal.state_pressed
            } else if state.hovered {
                pal.state_hover
            } else {
                pal.surface_alt
            };
            p.bordered(button, fill, crate::tokens::Radius::SM, pal.border_control);
            p.centered(
                button,
                "Quitter la vue partagée",
                12.0,
                pal.text_primary,
                FontWeight::SemiBold,
            );
            p.hit(button, action);
        }
    }
    panel
}

fn draw_layout_preview(p: &mut Painter, preview: Rect, layout: SplitLayout, color: Color) {
    // Carte unitaire : projette les proportions sans reprendre les minimums en pixels
    // de la disposition grandeur nature.
    let (primary, secondary) = equalize_ratios(layout);
    let geometry = compute_split_geometry(
        SplitRect {
            x: 0.0,
            y: 0.0,
            width: 900.0,
            height: 600.0,
        },
        layout,
        primary,
        secondary,
    );
    for pane in geometry.panes {
        let pane = r(
            preview.x + pane.x * preview.width / 900.0,
            preview.y + pane.y * preview.height / 600.0,
            pane.width * preview.width / 900.0,
            pane.height * preview.height / 600.0,
        );
        p.quad(
            inset(pane, if layout.is_split() { 1.3 } else { 0.0 }),
            color,
            3.0,
        );
    }
}

pub(crate) fn draw_pane_menu(
    p: &mut Painter,
    input: &RenderInput<'_>,
    tab: imagine_core::TabId,
    anchor: Rect,
    viewport: Rect,
) -> Rect {
    let pal = p.pal;
    let panel = anchored_panel(anchor, viewport, 246.0, 148.0);
    overlay_panel(p, panel, PANE_MENU_RADIUS);
    let (swap_shortcut, close_shortcut) = match input.platform {
        PlatformChrome::MacOs => ("⌥⌘→", "⌘W"),
        PlatformChrome::Windows => ("Ctrl+Alt+→", "Ctrl+W"),
    };
    let items = [
        (
            "Inverser avec le panneau suivant",
            swap_shortcut,
            38.0,
            pal.text_primary,
            UiAction::SwapSplitPaneNext(tab),
        ),
        (
            "Changer de disposition…",
            "",
            30.0,
            pal.text_primary,
            UiAction::OpenSplitPopoverFromPane,
        ),
        (
            "Ouvrir dans un onglet séparé",
            "",
            30.0,
            pal.text_primary,
            UiAction::DetachSplitPane(tab),
        ),
        (
            "Fermer ce panneau",
            close_shortcut,
            30.0,
            pal.danger,
            UiAction::CloseSplitPane(tab),
        ),
    ];
    let scale = panel.height / 148.0;
    let mut y = panel.y + 6.0 * scale;
    for (index, (label, shortcut, height, color, action)) in items.into_iter().enumerate() {
        if index == 2 {
            p.separator_h(panel.x + 11.0, y + 3.0 * scale, panel.width - 22.0);
            y += 8.0 * scale;
        }
        let row = r(panel.x + 5.0, y, panel.width - 10.0, height * scale);
        if p.is_hovered(&action) {
            p.quad(row, pal.overlay_selected, 6.0);
        }
        let sc_w = if shortcut.is_empty() {
            0.0
        } else {
            safe_text_width(shortcut, TypeScale::CAPTION.size) + 6.0
        };
        let label_rect = r(row.x + 10.0, y, row.width - 20.0 - sc_w, row.height);
        if index == 0 {
            p.list.push_text(
                TextSpan::new(
                    label_rect.x,
                    label_rect.y + (label_rect.height - 30.0).max(0.0) / 2.0,
                    label_rect.width,
                    label_rect.height,
                    label,
                    12.5,
                    color,
                )
                .with_line_height(15.0)
                .multiline(),
            );
        } else {
            p.label(label_rect, label, 12.5, color);
        }
        p.text_ex(
            r(row.x + row.width - sc_w - 7.0, y, sc_w, row.height),
            shortcut,
            TypeScale::CAPTION.size,
            pal.text_muted,
            FontWeight::Regular,
            TextAlign::Right,
        );
        p.hit(row, action);
        y += row.height;
    }
    panel
}

pub(crate) fn drop_halves(content: Rect, edge: SplitEdge) -> (Rect, Rect) {
    let (width, height) = (content.width / 2.0, content.height / 2.0);
    let left = r(content.x, content.y, width, content.height);
    let right = r(content.x + width, content.y, width, content.height);
    match edge {
        SplitEdge::Left => (right, left),
        SplitEdge::Right => (left, right),
        SplitEdge::Bottom => (
            r(content.x, content.y, content.width, height),
            r(content.x, content.y + height, content.width, height),
        ),
    }
}

pub(crate) fn draw_drop_preview(p: &mut Painter, target: Rect, edge: SplitEdge) -> Rect {
    let pal = p.pal;
    let zone = inset(target, SPLIT_PANE_PAD);
    p.push_quad(
        Quad::rounded(
            zone.x,
            zone.y,
            zone.width,
            zone.height,
            pal.accent_soft.with_alpha(0.35),
            12.0,
        )
        .with_dashed_border(pal.accent, 2.0),
    );
    let (_, cy) = center(zone);
    let title = match edge {
        SplitEdge::Left => "Ouvrir à gauche",
        SplitEdge::Right => "Ouvrir à droite",
        SplitEdge::Bottom => "Ouvrir en dessous",
    };
    if zone.height >= 74.0 {
        draw_split_icon(
            p,
            r(zone.x, cy - 40.0, zone.width, 32.0),
            26.0,
            pal.accent_text,
        );
        p.centered(
            r(zone.x, cy - 4.0, zone.width, 24.0),
            title,
            15.0,
            pal.accent_text,
            FontWeight::SemiBold,
        );
        p.centered(
            r(zone.x + 8.0, cy + 22.0, zone.width - 16.0, 16.0),
            "Relâchez pour diviser l’écran · Échap pour annuler",
            TypeScale::CAPTION.size,
            pal.text_secondary,
            FontWeight::Regular,
        );
    } else if zone.height >= 22.0 {
        p.centered(zone, title, 13.0, pal.accent_text, FontWeight::SemiBold);
    }
    zone
}

pub(crate) fn draw_edge_icon(p: &mut Painter, icon: Rect, edge: SplitEdge, enabled: bool) {
    let (page, target) = drop_halves(icon, edge);
    let muted = p.pal.text_muted.with_alpha(0.45);
    let accent = if enabled { p.pal.accent } else { muted };
    p.quad(inset(page, 0.7), muted, 1.8);
    p.quad(inset(target, 0.7), accent, 1.8);
}

pub(crate) fn draw_drop_chip(
    p: &mut Painter,
    input: &RenderInput<'_>,
    viewport: Rect,
) -> Option<Rect> {
    let (x, y) = input.ui.split_drop_cursor?;
    if viewport.width < 48.0 || viewport.height < 30.0 {
        return None;
    }
    let tab = input.ui.dragging_tab.and_then(|id| input.browser.tab(id));
    let label = input
        .ui
        .split_drop_label
        .clone()
        .or_else(|| tab.map(tab_title))?;
    let pal = p.pal;
    let width = (approx_text_width(&label, 12.0) + 48.0)
        .clamp(96.0, 220.0)
        .min(viewport.width);
    let height = 30.0_f32.min(viewport.height);
    let below = y + 12.0 + height <= viewport.y + viewport.height;
    let chip_y = if below { y + 12.0 } else { y - height - 8.0 };
    let chip = r(
        clamp_safe(
            x - width / 2.0,
            viewport.x,
            viewport.x + viewport.width - width,
        ),
        clamp_safe(chip_y, viewport.y, viewport.y + viewport.height - height),
        width,
        height,
    );
    p.push_quad(
        Quad::rounded(chip.x, chip.y, chip.width, chip.height, pal.overlay_bg, 9.0)
            .with_border(pal.accent, 1.2)
            .with_shadow(pal.shadow, 20.0, 6.0),
    );
    let icon = r(chip.x + 9.0, chip.y + 6.0, 18.0, 18.0);
    if let Some(tab) = tab {
        tab_icon(p, tab, icon);
    } else {
        draw_split_icon(p, icon, 13.0, pal.accent_text);
    }
    p.text_ex(
        r(chip.x + 34.0, chip.y, chip.width - 42.0, chip.height),
        &truncate(&label, ((chip.width - 42.0) / 7.0) as usize),
        12.0,
        pal.text_primary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    Some(chip)
}

pub(crate) fn draw_ratio(p: &mut Painter, viewport: Rect, drag: SplitDividerDragVisual) -> Rect {
    let width = 112.0_f32.min(viewport.width);
    let height = 28.0_f32.min(viewport.height);
    let mut badge = centered_rect(drag.anchor, width, height);
    badge.x = clamp_safe(badge.x, viewport.x, viewport.x + viewport.width - width);
    badge.y = clamp_safe(badge.y, viewport.y, viewport.y + viewport.height - height);
    let pal = p.pal;
    let quad = Quad::rounded(badge.x, badge.y, width, height, pal.overlay_bg, 10.0)
        .with_border(
            if drag.snapped {
                pal.accent
            } else {
                pal.border_strong
            },
            1.0,
        )
        .with_shadow(pal.shadow, 12.0, 4.0);
    p.push_quad(quad);
    let (cx, cy) = center(badge);
    p.quad(centered_rect((cx, cy), 1.0, 12.0), pal.accent, 0.5);
    let (first, second) = drag.ratio_pair;
    for (x, value) in [(badge.x, first), (cx, second)] {
        p.centered(
            r(x, badge.y, width / 2.0, height),
            &format!("{value} %"),
            13.0,
            pal.text_primary,
            FontWeight::SemiBold,
        );
    }
    badge
}
