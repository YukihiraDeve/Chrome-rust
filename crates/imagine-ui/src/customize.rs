//! Panneau de personnalisation docké à droite de la zone de contenu.

use imagine_core::{AccentColor, BookmarksBarMode, LayoutMode, ThemeMode};
use imagine_engine::Rect;
use imagine_gpu::{Color, FontWeight, TextAlign};

use crate::draw::{r, truncate, Painter};
use crate::layout::RenderInput;
use crate::menu::{bookmarks_bar_shortcut, compact_tabs_shortcut};
use crate::state::UiAction;
use crate::theme::ThemePalette;

pub const CUSTOMIZE_PANEL_W: f32 = 320.0;
const HEADER_H: f32 = 52.0;
const BODY_H: f32 = 912.0;

pub fn customize_scroll_limit(panel: Rect) -> f32 {
    (BODY_H - (panel.height - HEADER_H).max(0.0)).max(0.0)
}

pub(crate) fn draw_customize(p: &mut Painter, input: &RenderInput<'_>, panel: Rect) {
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
            p.text_ex(
                r(header.x + padding, header.y, label_w, header.height),
                "Personnaliser Imagine",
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

    let mut content = Painter::new(Color::TRANSPARENT, pal, input.ui.hovered_action.clone());
    draw_body(&mut content, input, body);
    append_visible(p, content, view);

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

fn draw_body(p: &mut Painter, input: &RenderInput<'_>, body: Rect) {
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
    switch_card(
        p,
        at(320.0, 48.0),
        &[Switch {
            title: "Toujours afficher les onglets",
            detail: &pin_detail,
            value: settings.compact_tabs_pinned,
            action: UiAction::ToggleCompactTabsPinned,
            enabled: compact,
            height: 48.0,
        }],
    );

    heading(p, at(384.0, 24.0), "Barre d’outils");
    let toolbar = at(414.0, 96.0);
    let disabled = "Disponible en disposition Classique";
    switch_card(
        p,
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
    p.label(at(538.0, 16.0), mode_detail, 11.5, pal.text_muted);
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
    let newtab_y = if settings.chrome_translucent {
        segments(
            p,
            at(666.0, 32.0),
            true,
            [("Légère", 92), ("Moyenne", 84), ("Marquée", 74)].map(|(label, value)| {
                (
                    label,
                    UiAction::SetChromeOpacity(value),
                    settings.chrome_opacity == value,
                )
            }),
        );
        710.0
    } else {
        672.0
    };
    heading(p, at(newtab_y, 24.0), "Page Nouvel onglet");
    let shortcut_h = if vertical { 62.0 } else { 48.0 };
    switch_card(
        p,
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
    let action = UiAction::ResetAppearanceDefaults;
    let fill = if p.is_hovered(&action) {
        pal.surface_hover
    } else {
        pal.surface
    };
    p.bordered(reset, fill, 8.0, pal.border_strong);
    p.centered(
        reset,
        "Rétablir les réglages par défaut",
        12.0,
        pal.text_primary,
        FontWeight::SemiBold,
    );
    p.hit(reset, action);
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
        p.centered(
            rc,
            name,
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
                Color::from_hex(0x18181B)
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
                    let content = r(preview.x + 2.0, preview.y + 2.0, (preview.width - 4.0).max(0.0), preview.height - 4.0);
                    p.quad(content, pal.content_bg, 3.0);
                    let max_pill_w = (preview.width - 8.0).max(0.0);
                    let pill_w = (preview.width * 0.56).max(12.0_f32.min(max_pill_w)).min(max_pill_w);
                    if pill_w >= 4.0 {
                        let px = preview.x + (preview.width - pill_w) * 0.5;
                        p.bordered(r(px, preview.y + 5.0, pill_w, 6.0), pal.surface, 3.0, pal.border_strong);
                    }
                }
                LayoutMode::Horizontal => {
                    p.quad(r(preview.x, preview.y, preview.width, 10.0), pal.border_strong, 3.0);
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
                    p.quad(r(preview.x, preview.y, sidebar, preview.height), pal.border_strong, 3.0);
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
            p.centered(
                r(card.x + 5.0, card.y + 54.0, label_w, 24.0),
                &truncate(mode.label(), (label_w / 6.2).max(1.0) as usize),
                11.5,
                pal.text_primary,
                if selected { FontWeight::SemiBold } else { FontWeight::Regular },
            );
        }
        p.hit(card, action);
    }
}

fn segments(p: &mut Painter, bar: Rect, enabled: bool, choices: [(&str, UiAction, bool); 3]) {
    let pal = p.pal;
    p.bordered(bar, pal.content_bg, 8.0, pal.border);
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
                    pal.surface_hover
                },
                6.0,
            );
        }
        if cell.width >= 24.0 {
            p.centered(
                cell,
                &truncate(label, ((cell.width - 4.0) / 5.6) as usize),
                11.5,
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

fn switch_card(p: &mut Painter, card: Rect, switches: &[Switch<'_>]) {
    let pal = p.pal;
    p.bordered(card, pal.content_bg, 10.0, pal.border);
    let mut y = card.y;
    for (i, switch) in switches.iter().enumerate() {
        let row = r(card.x + 1.0, y, card.width - 2.0, switch.height);
        y += row.height;
        if i > 0 {
            p.separator_h(row.x, row.y, row.width);
        }
        if switch.enabled && p.is_hovered(&switch.action) {
            p.quad(
                r(row.x + 1.0, row.y + 1.0, row.width - 2.0, row.height - 2.0),
                pal.surface_hover,
                8.0,
            );
        }
        let text_w = row.width - 65.0;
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
            let font = if line == 0 { 12.5 } else { 11.5 };
            if text_w > font {
                let max_chars = (text_w / (font * 0.49)) as usize;
                let text = truncate(text, max_chars);
                p.label(
                    r(row.x + 12.0, row.y + 7.0 + line as f32 * 15.0, text_w, 17.0),
                    &text,
                    font,
                    if line == 0 { primary } else { secondary },
                );
            }
        }
        if row.width >= 58.0 {
            let track = r(
                row.x + row.width - 49.0,
                row.y + (row.height - 22.0) / 2.0,
                38.0,
                22.0,
            );
            draw_switch(p, track, switch.value, switch.enabled);
        }
        if switch.enabled {
            p.hit(row, switch.action.clone());
        }
    }
}

pub(crate) fn draw_switch(p: &mut Painter, track: Rect, value: bool, enabled: bool) {
    let pal = p.pal;
    let on = enabled && value;
    let fill = if on {
        pal.accent_bright
    } else if enabled {
        pal.text_muted
    } else {
        pal.border_strong
    };
    let pad = 2.0_f32.min(track.height * 0.2);
    let knob = (track.height - 2.0 * pad).max(4.0);
    let knob_x = if on {
        track.x + track.width - pad - knob
    } else {
        track.x + pad
    };
    p.quad(track, fill, track.height * 0.5);
    p.quad(
        r(knob_x, track.y + pad, knob, knob),
        Color::from_hex(0xFFFFFF),
        knob * 0.5,
    );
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

fn append_visible(p: &mut Painter, content: Painter, view: Rect) {
    for mut quad in content.list.quads {
        let visible = intersection(r(quad.x, quad.y, quad.width, quad.height), view);
        if visible.width > 0.0 && visible.height > 0.0 {
            quad.x = visible.x;
            quad.y = visible.y;
            quad.width = visible.width;
            quad.height = visible.height;
            p.push_quad(quad);
        }
    }
    for text in content.list.texts {
        if text.y >= view.y
            && text.y + text.max_height <= view.y + view.height
            && text.max_width > 0.0
        {
            p.list.push_text(text);
        }
    }
    for hit in content.hits {
        let visible = intersection(hit.rect, view);
        if visible.width > 0.0 && visible.height > 0.0 {
            p.hit(visible, hit.action);
        }
    }
}
