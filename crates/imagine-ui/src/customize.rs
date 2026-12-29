//! Panneau de personnalisation docké à droite de la zone de contenu.

use imagine_core::{
    AccentColor, BookmarksBarMode, LayoutMode, ThemeMode, MAX_CHROME_OPACITY, MIN_CHROME_OPACITY,
};
use imagine_engine::Rect;
use imagine_gpu::{FontWeight, Quad, TextAlign};

use crate::components::{self, ControlState};
use crate::draw::{r, truncate, Painter};
use crate::layout::{focus_order, FrameOutput, RenderInput};
use crate::menu::{bookmarks_bar_shortcut, compact_tabs_shortcut};
use crate::pages::{append_page_view, page_painter};
use crate::state::{UiAction, UiState};
use crate::theme::ThemePalette;
use crate::tokens::{ControlH, Radius, TypeScale};

pub const CUSTOMIZE_PANEL_W: f32 = 320.0;
const HEADER_H: f32 = 52.0;
const BODY_H: f32 = 968.0;

/// Calcule `chrome_opacity` (`100` à gauche = 0 % transparence → `20` à droite = 80 % transparence)
/// à partir de la coordonnée horizontale `x` sur la piste `track`.
pub fn opacity_from_slider_x(track: Rect, x: f32) -> u8 {
    let t = ((x - track.x) / track.width.max(1.0)).clamp(0.0, 1.0);
    let span = f32::from(MAX_CHROME_OPACITY - MIN_CHROME_OPACITY);
    let raw = f32::from(MAX_CHROME_OPACITY) - t * span;
    (raw.round() as u8).clamp(MIN_CHROME_OPACITY, MAX_CHROME_OPACITY)
}

/// Position normalisée (`0.0` = Opaque / 100 → `1.0` = Très transparent / 20) du curseur.
pub fn slider_fraction_from_opacity(opacity: u8) -> f32 {
    let clamped = opacity.clamp(MIN_CHROME_OPACITY, MAX_CHROME_OPACITY);
    f32::from(MAX_CHROME_OPACITY - clamped) / f32::from(MAX_CHROME_OPACITY - MIN_CHROME_OPACITY)
}

pub fn customize_scroll_limit(panel: Rect) -> f32 {
    (BODY_H - (panel.height - HEADER_H).max(0.0)).max(0.0)
}

pub(crate) fn draw_customize(
    p: &mut Painter,
    input: &RenderInput<'_>,
    panel: Rect,
    out: &mut FrameOutput,
) {
    let pal = p.pal;
    p.quad(panel, pal.content_bg, 0.0);
    p.quad(r(panel.x, panel.y, 1.0, panel.height), pal.border, 0.0);
    p.hit(panel, UiAction::NoOp);

    let header = r(panel.x, panel.y, panel.width, HEADER_H.min(panel.height));
    let padding = 18.0_f32.min(panel.width * 0.08);
    let button_w = 30.0_f32.min((panel.width - 2.0 * padding).max(0.0));
    if header.height >= 18.0 && button_w >= 16.0 {
        let close = r(
            header.x + header.width - padding - button_w,
            header.y,
            button_w,
            header.height,
        );
        let label_w = close.x - header.x - padding;
        if label_w >= 16.0 {
            let title = if label_w >= 185.0 {
                "Personnaliser Imagine".to_string()
            } else {
                crate::pages::fit_label("Personnaliser Imagine", label_w, 15.0)
            };
            p.text_ex(
                r(header.x + padding, header.y, label_w, header.height),
                &title,
                15.0,
                pal.text_primary,
                FontWeight::Bold,
                TextAlign::Left,
            );
        }
        p.icon_button(close, "×", pal.text_secondary, UiAction::CloseCustomize);
    }

    let view = r(
        panel.x + 1.0,
        header.y + header.height,
        panel.width - 1.0,
        panel.height - header.height,
    );
    if view.height <= 0.0 || view.width < 18.0 {
        return;
    }
    p.separator_h(panel.x, view.y - 1.0, panel.width);
    let limit = customize_scroll_limit(panel);
    let scroll = input.ui.customize_scroll_y.clamp(0.0, limit);
    let body = r(
        panel.x + padding,
        view.y - scroll,
        panel.width - 2.0 * padding,
        BODY_H,
    );

    let mut content = page_painter(p, input);
    let slider_track = draw_body(&mut content, input, body);
    out.customize_max_scroll_y = limit;
    out.customize_scroll_viewport = Some(view);
    out.customize_focus_targets = focus_order(content.hits.iter().cloned());
    if out.page_scroll_viewport.is_none() {
        out.page_max_scroll_y = limit;
        out.page_scroll_viewport = Some(view);
        out.page_focus_targets = out.customize_focus_targets.clone();
    }
    append_page_view(p, content, view);
    if let Some(track) = slider_track {
        let band = r(track.x, track.y - 11.0, track.width, track.height + 22.0);
        if intersection(band, view).height > 0.0 {
            out.opacity_slider_rects.push(track);
        }
    }

    if limit > 0.0 && view.height > 8.0 && panel.width >= 64.0 {
        let length = (view.height * view.height / BODY_H)
            .max(12.0)
            .min(view.height - 4.0);
        let y = view.y + 2.0 + (view.height - length - 4.0) * scroll / limit;
        p.quad(
            r(panel.x + panel.width - 8.0, y, 5.0, length),
            pal.text_muted.with_alpha(0.65),
            2.5,
        );
    }
}

fn draw_body(p: &mut Painter, input: &RenderInput<'_>, body: Rect) -> Option<Rect> {
    let settings = &input.browser.settings;
    let compact = settings.layout == LayoutMode::Compact;
    let classic = settings.layout == LayoutMode::Horizontal;
    let vertical = settings.layout == LayoutMode::Vertical;
    let pal = p.pal;
    let at = |y, h| r(body.x, body.y + y, body.width, h);

    heading(p, at(14.0, 24.0), "Thème");
    draw_themes(p, at(42.0, 38.0), settings.theme);

    heading(p, at(98.0, 22.0), "Couleur d’accent");
    draw_accents(p, input, at(123.0, 38.0));
    p.label(
        at(164.0, 20.0),
        &format!("Couleur actuelle : {}", settings.accent.label()),
        12.0,
        pal.text_secondary,
    );

    heading(p, at(198.0, 24.0), "Disposition des onglets");
    draw_layouts(p, at(228.0, 82.0), settings.layout);

    let pin_detail = if compact {
        format!("Raccourci : {}", compact_tabs_shortcut(input.platform))
    } else {
        "Disponible en disposition Compacte".to_string()
    };
    // Même emplacement, réglage propre à la disposition : masquage automatique en Classique,
    // épinglage en Compacte (désactivé en Verticale).
    let tabs_switch = if classic {
        Switch {
            title: "Masquer automatiquement les onglets",
            detail: "Approchez le bord haut de la fenêtre pour les afficher",
            value: settings.classic_tabs_autohide,
            action: UiAction::ToggleClassicTabsAutohide,
            enabled: true,
            height: 48.0,
        }
    } else {
        Switch {
            title: "Toujours afficher les onglets",
            detail: &pin_detail,
            value: settings.compact_tabs_pinned,
            action: UiAction::ToggleCompactTabsPinned,
            enabled: compact,
            height: 48.0,
        }
    };
    switch_card(p, input.ui, at(320.0, 48.0), &[tabs_switch]);

    heading(p, at(384.0, 24.0), "Barre d’outils");
    let toolbar = at(414.0, 96.0);
    let disabled = "Disponible en disposition Classique";
    switch_card(
        p,
        input.ui,
        toolbar,
        &[
            Switch {
                title: "Bouton Accueil",
                detail: if !classic {
                    disabled
                } else {
                    "Revient à la page Nouvel onglet"
                },
                value: settings.show_home_button,
                action: UiAction::ToggleHomeButton,
                enabled: classic,
                height: 48.0,
            },
            Switch {
                title: "Bouton Téléchargements",
                detail: if !classic {
                    disabled
                } else {
                    "Accès direct aux fichiers récents"
                },
                value: settings.show_downloads_button,
                action: UiAction::ToggleDownloadsButton,
                enabled: classic,
                height: 48.0,
            },
        ],
    );
    p.label(
        at(518.0, 20.0),
        "Barre de favoris",
        12.5,
        if !classic {
            pal.text_muted
        } else {
            pal.text_primary
        },
    );
    let mode_detail = if !classic {
        disabled
    } else {
        bookmarks_bar_shortcut(input.platform)
    };
    p.label(
        at(538.0, 16.0),
        mode_detail,
        TypeScale::CAPTION.size,
        pal.text_muted,
    );
    segments(
        p,
        at(558.0, 32.0),
        classic,
        BookmarksBarMode::ALL.map(|mode| {
            (
                mode.label(),
                UiAction::SetBookmarksBarMode(mode),
                settings.bookmarks_bar_mode == mode,
            )
        }),
    );

    switch_card(
        p,
        input.ui,
        at(598.0, 62.0),
        &[Switch {
            title: "Transparence de la barre",
            detail: "Effet verre léger sur la barre\nde navigation",
            value: settings.chrome_translucent,
            action: UiAction::ToggleChromeTranslucency,
            enabled: true,
            height: 62.0,
        }],
    );
    let (slider_track, newtab_y) = if settings.chrome_translucent {
        let track = draw_opacity_slider(p, at(668.0, 82.0), settings.chrome_opacity, true);
        (Some(track), 764.0)
    } else {
        (None, 674.0)
    };
    heading(p, at(newtab_y, 24.0), "Page Nouvel onglet");
    let shortcut_h = if vertical { 62.0 } else { 48.0 };
    switch_card(
        p,
        input.ui,
        at(newtab_y + 30.0, shortcut_h + 48.0),
        &[
            Switch {
                title: "Raccourcis",
                detail: if vertical {
                    "Remplacés par les favoris de la barre\nlatérale"
                } else {
                    "Sites affichés sous la recherche"
                },
                value: settings.show_newtab_shortcuts,
                action: UiAction::ToggleNewTabShortcuts,
                enabled: !vertical,
                height: shortcut_h,
            },
            Switch {
                title: "Fond teinté",
                detail: "Reprend la couleur d’accent",
                value: settings.newtab_tinted_bg,
                action: UiAction::ToggleNewTabTintedBg,
                enabled: true,
                height: 48.0,
            },
        ],
    );

    let reset = at(newtab_y + 138.0 + (shortcut_h - 48.0), 34.0);
    crate::pages::small_button(
        p,
        reset,
        "Rétablir les réglages par défaut",
        UiAction::ResetAppearanceDefaults,
    );
    slider_track
}

pub(crate) fn draw_opacity_slider(p: &mut Painter, card: Rect, opacity: u8, enabled: bool) -> Rect {
    let pal = p.pal;
    p.bordered(card, pal.surface_alt, 10.0, pal.border);

    let pad_x = 12.0_f32.min(card.width * 0.1);
    let inner_x = card.x + pad_x;
    let inner_w = (card.width - 2.0 * pad_x).max(0.0);
    let clamped = opacity.clamp(MIN_CHROME_OPACITY, MAX_CHROME_OPACITY);
    let transparency_pct = MAX_CHROME_OPACITY.saturating_sub(clamped);
    let value_text = format!("{transparency_pct} %");

    let value_w = 42.0_f32.min(inner_w * 0.35);
    let title_w = (inner_w - value_w - 6.0).max(0.0);
    if title_w >= 16.0 {
        p.text_ex(
            r(inner_x, card.y + 8.0, title_w, 18.0),
            &truncate(
                "Intensité de transparence",
                (title_w / 6.3).max(1.0) as usize,
            ),
            12.0,
            if enabled {
                pal.text_primary
            } else {
                pal.text_muted
            },
            FontWeight::SemiBold,
            TextAlign::Left,
        );
    }
    if value_w >= 16.0 {
        p.text_ex(
            r(inner_x + inner_w - value_w, card.y + 8.0, value_w, 18.0),
            &value_text,
            12.0,
            if enabled {
                pal.accent_text
            } else {
                pal.text_muted
            },
            FontWeight::SemiBold,
            TextAlign::Right,
        );
    }

    let thumb_r = 8.0;
    let track_inset = if inner_w > 32.0 { thumb_r } else { 0.0 };
    let track = r(
        inner_x + track_inset,
        card.y + 37.0,
        (inner_w - 2.0 * track_inset).max(1.0),
        6.0,
    );
    p.quad(track, pal.border_strong, 3.0);

    let frac = slider_fraction_from_opacity(clamped);
    let thumb_cx = track.x + frac * track.width;
    let thumb_cy = track.y + track.height * 0.5;
    let active_w = (thumb_cx - track.x).clamp(0.0, track.width);
    if active_w > 0.5 {
        p.quad(
            r(track.x, track.y, active_w, track.height),
            if enabled { pal.accent } else { pal.text_muted },
            3.0,
        );
    }

    let action = UiAction::DragChromeOpacitySlider;
    if enabled && p.is_hovered(&action) {
        p.quad(
            r(thumb_cx - 12.0, thumb_cy - 12.0, 24.0, 24.0),
            pal.accent.with_alpha(0.18),
            12.0,
        );
    }
    p.push_quad(
        Quad::rounded(
            thumb_cx - thumb_r,
            thumb_cy - thumb_r,
            thumb_r * 2.0,
            thumb_r * 2.0,
            pal.surface,
            thumb_r,
        )
        .with_border(
            if enabled {
                pal.accent
            } else {
                pal.border_strong
            },
            2.0,
        )
        .with_shadow(pal.shadow.with_alpha(pal.shadow.a * 0.65), 6.0, 1.5),
    );

    let half_w = (inner_w * 0.5 - 4.0).max(0.0);
    if half_w >= 28.0 {
        let label_size = if half_w >= 68.0 {
            TypeScale::CAPTION.size
        } else {
            11.0
        };
        p.text_ex(
            r(inner_x, card.y + 56.0, half_w, 16.0),
            "Opaque",
            label_size,
            pal.text_muted,
            FontWeight::Regular,
            TextAlign::Left,
        );
        p.text_ex(
            r(inner_x + inner_w - half_w, card.y + 56.0, half_w, 16.0),
            "Transparent",
            label_size,
            pal.text_muted,
            FontWeight::Regular,
            TextAlign::Right,
        );
    }

    if enabled {
        p.hit(r(inner_x, thumb_cy - 14.0, inner_w, 28.0), action);
    }
    track
}

fn heading(p: &mut Painter, rc: Rect, label: &str) {
    p.text_ex(
        rc,
        label,
        13.0,
        p.pal.text_primary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
}

fn draw_themes(p: &mut Painter, bar: Rect, current: ThemeMode) {
    let pal = p.pal;
    p.quad(bar, pal.surface_alt, 10.0);
    let width = ((bar.width - 8.0) / 3.0).max(0.0);
    for (i, (name, mode)) in [
        ("Système", ThemeMode::System),
        ("Clair", ThemeMode::Light),
        ("Sombre", ThemeMode::Dark),
    ]
    .into_iter()
    .enumerate()
    {
        let rc = r(
            bar.x + 4.0 + i as f32 * width,
            bar.y + 4.0,
            width,
            bar.height - 8.0,
        );
        let action = UiAction::SetTheme(mode);
        if current == mode {
            p.bordered(rc, pal.content_bg, 7.0, pal.border);
        } else if p.is_hovered(&action) {
            p.quad(rc, pal.surface_hover, 7.0);
        }
        let theme_label = if rc.width >= 64.0 {
            name.to_string()
        } else {
            crate::pages::fit_label(name, (rc.width - 6.0).max(0.0), 12.0)
        };
        p.centered(
            rc,
            &theme_label,
            12.0,
            if current == mode {
                pal.text_primary
            } else {
                pal.text_secondary
            },
            FontWeight::SemiBold,
        );
        p.hit(rc, action);
    }
}

fn draw_accents(p: &mut Painter, input: &RenderInput<'_>, row: Rect) {
    let step = (row.width / 6.0).min(44.0);
    let diameter = (step - 5.0).clamp(0.0, 34.0);
    let pad = 4.0_f32.min(diameter * 0.2);
    for (i, accent) in AccentColor::ALL.into_iter().enumerate() {
        let outer = r(
            row.x + i as f32 * step,
            row.y + (row.height - diameter) / 2.0,
            diameter,
            diameter,
        );
        let inner = r(
            outer.x + pad,
            outer.y + pad,
            outer.width - 2.0 * pad,
            outer.height - 2.0 * pad,
        );
        let action = UiAction::SetAccent(accent);
        let active = accent == input.browser.settings.accent;
        if active || p.is_hovered(&action) {
            p.push_quad(
                imagine_gpu::Quad::rounded(
                    outer.x,
                    outer.y,
                    diameter,
                    diameter,
                    p.pal.content_bg,
                    diameter / 2.0,
                )
                .with_border(p.pal.text_primary, 2.0),
            );
        }
        p.quad(
            inner,
            ThemePalette::accent_swatch(input.theme, accent),
            inner.width / 2.0,
        );
        if active && inner.width >= 12.0 {
            let check = if input.theme == imagine_core::ResolvedTheme::Dark {
                p.pal.content_bg
            } else {
                p.pal.on_accent
            };
            p.centered(inner, "✓", 13.0, check, FontWeight::Bold);
        }
        p.hit(r(row.x + i as f32 * step, row.y, step, row.height), action);
    }
}

fn draw_layouts(p: &mut Painter, row: Rect, current: LayoutMode) {
    let pal = p.pal;
    let gap = 8.0_f32.min(row.width / 16.0);
    let width = ((row.width - 2.0 * gap) / 3.0).max(0.0);
    for (i, mode) in LayoutMode::ALL.into_iter().enumerate() {
        let card = r(row.x + i as f32 * (width + gap), row.y, width, row.height);
        let action = UiAction::SetLayout(mode);
        let selected = mode == current;
        let fill = if p.is_hovered(&action) {
            pal.surface_hover
        } else {
            pal.surface
        };
        let border = if selected {
            pal.accent_bright
        } else {
            pal.border
        };
        p.push_quad(
            imagine_gpu::Quad::rounded(card.x, card.y, card.width, card.height, fill, 9.0)
                .with_border(border, 2.0),
        );
        if card.width >= 28.0 {
            let pad = 7.0_f32.min(card.width * 0.12);
            let preview = r(card.x + pad, card.y + 8.0, card.width - 2.0 * pad, 42.0);
            p.quad(preview, pal.surface_alt, 5.0);
            match mode {
                LayoutMode::Compact => {
                    let content = r(
                        preview.x + 2.0,
                        preview.y + 2.0,
                        (preview.width - 4.0).max(0.0),
                        preview.height - 4.0,
                    );
                    p.quad(content, pal.content_bg, 3.0);
                    let max_pill_w = (preview.width - 8.0).max(0.0);
                    let pill_w = (preview.width * 0.56)
                        .max(12.0_f32.min(max_pill_w))
                        .min(max_pill_w);
                    if pill_w >= 4.0 {
                        let px = preview.x + (preview.width - pill_w) * 0.5;
                        p.bordered(
                            r(px, preview.y + 5.0, pill_w, 6.0),
                            pal.surface,
                            3.0,
                            pal.border_strong,
                        );
                    }
                }
                LayoutMode::Horizontal => {
                    p.quad(
                        r(preview.x, preview.y, preview.width, 10.0),
                        pal.border_strong,
                        3.0,
                    );
                    p.quad(
                        r(
                            preview.x + 4.0,
                            preview.y + 14.0,
                            (preview.width - 8.0).max(0.0),
                            23.0,
                        ),
                        pal.content_bg,
                        3.0,
                    );
                }
                LayoutMode::Vertical => {
                    let sidebar = 16.0_f32.min(preview.width / 3.5);
                    p.quad(
                        r(preview.x, preview.y, sidebar, preview.height),
                        pal.border_strong,
                        3.0,
                    );
                    p.quad(
                        r(
                            preview.x + sidebar + 3.0,
                            preview.y + 4.0,
                            (preview.width - sidebar - 7.0).max(0.0),
                            34.0,
                        ),
                        pal.content_bg,
                        3.0,
                    );
                }
            }
        }
        let label_w = (card.width - 10.0).max(0.0);
        if label_w >= 12.0 {
            let sz = TypeScale::CAPTION.size;
            p.centered(
                r(card.x + 5.0, card.y + 54.0, label_w, 24.0),
                &crate::pages::fit_label(mode.label(), label_w, sz),
                sz,
                pal.text_primary,
                if selected {
                    FontWeight::SemiBold
                } else {
                    FontWeight::Regular
                },
            );
        }
        p.hit(card, action);
    }
}

fn segments(p: &mut Painter, bar: Rect, enabled: bool, choices: [(&str, UiAction, bool); 3]) {
    let pal = p.pal;
    p.bordered(bar, pal.content_bg, Radius::MD, pal.border);
    let width = bar.width / 3.0;
    for (i, (label, action, selected)) in choices.into_iter().enumerate() {
        let cell = r(
            bar.x + i as f32 * width + 2.0,
            bar.y + 2.0,
            width - 4.0,
            bar.height - 4.0,
        );
        if selected || (enabled && p.is_hovered(&action)) {
            p.quad(
                cell,
                if selected && enabled {
                    pal.accent_soft
                } else {
                    pal.state_hover
                },
                Radius::SM,
            );
        }
        if cell.width >= 24.0 {
            let sz = TypeScale::CAPTION.size;
            p.centered(
                cell,
                &crate::pages::fit_label(label, (cell.width - 4.0).max(0.0), sz),
                sz,
                if enabled {
                    pal.text_primary
                } else {
                    pal.text_muted
                },
                FontWeight::Medium,
            );
        }
        if enabled {
            p.hit(cell, action);
        }
    }
}

struct Switch<'a> {
    title: &'a str,
    detail: &'a str,
    value: bool,
    action: UiAction,
    enabled: bool,
    height: f32,
}

fn switch_card(p: &mut Painter, ui: &UiState, card: Rect, switches: &[Switch<'_>]) {
    let pal = p.pal;
    p.bordered(card, pal.content_bg, Radius::LG, pal.border);
    let mut y = card.y;
    for (i, switch) in switches.iter().enumerate() {
        let row = r(card.x + 1.0, y, card.width - 2.0, switch.height);
        y += row.height;
        if i > 0 {
            p.separator_h(row.x, row.y, row.width);
        }
        if switch.enabled && (p.is_pressed(&switch.action) || p.is_hovered(&switch.action)) {
            p.quad(
                r(row.x + 1.0, row.y + 1.0, row.width - 2.0, row.height - 2.0),
                if p.is_pressed(&switch.action) {
                    pal.state_pressed
                } else {
                    pal.state_hover
                },
                Radius::MD,
            );
        }
        let text_w = row.width - 68.0;
        let primary = if switch.enabled {
            pal.text_primary
        } else {
            pal.text_muted
        };
        let secondary = if switch.enabled {
            pal.text_secondary
        } else {
            pal.text_muted
        };
        for (line, text) in std::iter::once(switch.title)
            .chain(switch.detail.lines())
            .enumerate()
        {
            let font = if line == 0 {
                12.5
            } else {
                TypeScale::CAPTION.size
            };
            if text_w > font {
                let text = crate::pages::fit_label(text, text_w, font);
                p.label(
                    r(row.x + 12.0, row.y + 7.0 + line as f32 * 16.0, text_w, 17.0),
                    &text,
                    font,
                    if line == 0 { primary } else { secondary },
                );
            }
        }
        if row.width >= ControlH::SWITCH_W + 20.0 {
            let track = r(
                row.x + row.width - 12.0 - ControlH::SWITCH_W,
                row.y + (row.height - ControlH::SWITCH_H) * 0.5,
                ControlH::SWITCH_W,
                ControlH::SWITCH_H,
            );
            let switch_t = ui
                .motion
                .toggle_value(switch.action.anim_tag(), switch.value);
            let state = ControlState::from_ui(ui, &switch.action, false, !switch.enabled);
            components::toggle_switch(p, track, switch_t, state, None);
        }
        if switch.enabled {
            p.hit(row, switch.action.clone());
        }
    }
}

#[cfg(test)]
pub(crate) fn draw_switch(p: &mut Painter, track: Rect, value: bool, enabled: bool) {
    let state = if enabled {
        ControlState::normal()
    } else {
        ControlState::disabled()
    };
    components::toggle_switch(p, track, if value { 1.0 } else { 0.0 }, state, None);
}

fn intersection(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    r(
        x,
        y,
        (a.x + a.width).min(b.x + b.width) - x,
        (a.y + a.height).min(b.y + b.height) - y,
    )
}

#[cfg(test)]
mod mission_c_tests {
    use imagine_core::{
        AccentColor, BrowserState, LayoutMode, MemoryPressure, ResolvedTheme, ThemeMode,
    };
    use imagine_platform::MemorySnapshot;

    use super::customize_scroll_limit;
    use crate::layout::{build_frame, PageData, RenderInput};
    use crate::state::{PlatformChrome, UiAction, UiState};
    use crate::tokens::ControlH;

    #[test]
    fn switch_knob_stays_visible_on_its_track_for_every_theme_and_accent() {
        use crate::draw::{r, Painter};
        use crate::theme::ThemePalette;

        let blend_over = |fg: imagine_gpu::Color, bg: imagine_gpu::Color| imagine_gpu::Color {
            r: fg.r * fg.a + bg.r * (1.0 - fg.a),
            g: fg.g * fg.a + bg.g * (1.0 - fg.a),
            b: fg.b * fg.a + bg.b * (1.0 - fg.a),
            a: 1.0,
        };
        let luminance = |color: imagine_gpu::Color| {
            let [r, g, b, _] = color.to_linear_rgba();
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_theme_and_accent(theme, accent);
                for on in [true, false] {
                    let mut p = Painter::new(imagine_gpu::Color::TRANSPARENT, pal, None);
                    super::draw_switch(
                        &mut p,
                        r(0.0, 0.0, ControlH::SWITCH_W, ControlH::SWITCH_H),
                        on,
                        true,
                    );
                    let [track, knob] = &p.list.quads[..] else {
                        panic!("un interrupteur est une piste et un curseur");
                    };
                    let track_bg = blend_over(track.fill, pal.surface);
                    let knob_fg = blend_over(knob.fill, track_bg);
                    let (a, b) = (luminance(track_bg), luminance(knob_fg));
                    let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    assert!(ratio >= 3.0, "{theme:?}/{accent:?}/{on} : {ratio:.2}:1");
                }
            }
        }
    }

    #[test]
    fn customize_controls_remain_inside_panel_and_reachable_from_480x400_to_1280x800() {
        let cases = LayoutMode::ALL.into_iter().flat_map(|layout| {
            [(480.0_f32, 400.0_f32), (640.0, 480.0), (1280.0, 800.0)]
                .into_iter()
                .map(move |size| (layout, size))
        });
        for (layout, (w, h)) in cases {
            let mut b = BrowserState::new_with_defaults(0);
            b.settings.layout = layout;
            b.settings.classic_tabs_autohide = false;
            b.navigate_active("https://exemple.fr/", 1);

            let mut ui = UiState {
                customize_open: true,
                ..UiState::default()
            };
            let render = |ui: &UiState| {
                build_frame(&RenderInput {
                    browser: &b,
                    ui,
                    theme: ResolvedTheme::Light,
                    chrome_translucent_effective: true,
                    platform: PlatformChrome::MacOs,
                    memory: MemorySnapshot {
                        app_bytes: 0,
                        web_subprocesses_bytes: 0,
                        total_bytes: 0,
                        subprocess_count: 0,
                        pressure: MemoryPressure::Normal,
                        metric_name: "test",
                    },
                    reader_doc: None,
                    pane_reader_docs: &[],
                    pane_reader_scrolls: &[],
                    width: w,
                    height: h,
                    resize_inset: 0.0,
                    inline_overlay: true,
                    overlay_opaque: false,
                    floating_separate_layer: false,
                    native_glass_active: false,
                    data: PageData::default(),
                })
            };

            let top_frame = render(&ui);
            let panel = top_frame.customize_panel_rect.expect("panneau ouvert");
            assert!(panel.x >= 0.0 && panel.x + panel.width <= w + 0.01);
            assert!(panel.y >= 0.0 && panel.y + panel.height <= h + 0.01);
            for action in [
                UiAction::CloseCustomize,
                UiAction::SetTheme(ThemeMode::Dark),
                UiAction::SetAccent(AccentColor::Purple),
            ] {
                let hit = top_frame
                    .hit_boxes
                    .iter()
                    .find(|hb| hb.action == action)
                    .unwrap_or_else(|| panic!("{action:?} absent en haut ({layout:?} {w}x{h})"));
                let cx = hit.rect.x + hit.rect.width * 0.5;
                let cy = hit.rect.y + hit.rect.height * 0.5;
                assert_eq!(top_frame.hit_test_main(cx, cy), Some(action));
            }

            ui.customize_scroll_y = customize_scroll_limit(panel);
            let bottom_frame = render(&ui);
            for text in bottom_frame
                .main_list
                .texts
                .iter()
                .filter(|t| t.x >= panel.x && t.y >= panel.y)
            {
                assert!(
                    text.x + text.max_width <= panel.x + panel.width + 0.01,
                    "texte déborde du panneau ({layout:?} {w}x{h}): {}",
                    text.text
                );
            }
            let reset = bottom_frame
                .hit_boxes
                .iter()
                .find(|hb| hb.action == UiAction::ResetAppearanceDefaults)
                .expect("bouton réinitialiser visible en bas");
            let rx = reset.rect.x + reset.rect.width * 0.5;
            let ry = reset.rect.y + reset.rect.height * 0.5;
            assert_eq!(
                bottom_frame.hit_test_main(rx, ry),
                Some(UiAction::ResetAppearanceDefaults)
            );
        }
    }
}
