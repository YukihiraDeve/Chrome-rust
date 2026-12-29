//! Assistant de première utilisation, dessiné intégralement dans la surface GPU.

use imagine_core::{
    AccentColor, BrowserSource, LayoutMode, ResolvedTheme, SearchEngineId, StartupBehavior,
    ThemeMode,
};
use imagine_engine::Rect;
use imagine_gpu::{Color, FontWeight, ImageId, ImageQuad, Quad, TextAlign, TextSpan};

use crate::draw::{r, Painter};
use crate::layout::{draw_window_controls, RenderInput, MAC_TRAFFIC_LIGHTS_W};
use crate::{PlatformChrome, ThemePalette, UiAction};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OnboardingStep {
    #[default]
    Welcome,
    Import,
    Personalization,
    SearchEngine,
    FinalSettings,
    Ready,
}

impl OnboardingStep {
    pub fn next(self) -> Self {
        match self {
            Self::Welcome => Self::Import,
            Self::Import => Self::Personalization,
            Self::Personalization => Self::SearchEngine,
            Self::SearchEngine => Self::FinalSettings,
            Self::FinalSettings | Self::Ready => Self::Ready,
        }
    }

    pub fn back(self) -> Self {
        match self {
            Self::Welcome | Self::Import => Self::Welcome,
            Self::Personalization => Self::Import,
            Self::SearchEngine => Self::Personalization,
            Self::FinalSettings => Self::SearchEngine,
            Self::Ready => Self::Ready,
        }
    }

    pub fn primary_action(self) -> UiAction {
        match self {
            Self::Import => UiAction::OnboardingRunImport,
            Self::Ready => UiAction::OnboardingFinish,
            _ => UiAction::OnboardingNext,
        }
    }

    fn number(self) -> Option<usize> {
        match self {
            Self::Welcome | Self::Ready => None,
            Self::Import => Some(1),
            Self::Personalization => Some(2),
            Self::SearchEngine => Some(3),
            Self::FinalSettings => Some(4),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OnboardingImportSource {
    #[default]
    Chrome,
    SafariOrEdge,
    Firefox,
    BookmarksHtml,
}

impl OnboardingImportSource {
    pub fn browser_source(self, platform: PlatformChrome) -> Option<BrowserSource> {
        match self {
            Self::Chrome => Some(BrowserSource::Chrome),
            Self::SafariOrEdge if platform == PlatformChrome::MacOs => Some(BrowserSource::Safari),
            Self::SafariOrEdge => Some(BrowserSource::Edge),
            Self::Firefox => Some(BrowserSource::Firefox),
            Self::BookmarksHtml => None,
        }
    }

    pub const ALL: [Self; 4] = [
        Self::Chrome,
        Self::SafariOrEdge,
        Self::Firefox,
        Self::BookmarksHtml,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingState {
    pub step: OnboardingStep,
    pub selected_source: OnboardingImportSource,
    pub import_bookmarks: bool,
    pub import_history: bool,
    pub import_passwords_csv: bool,
    pub import_status: Option<String>,
    pub import_summary: Option<String>,
    pub default_browser_status: Option<String>,
}

impl Default for OnboardingState {
    fn default() -> Self {
        Self {
            step: OnboardingStep::Welcome,
            selected_source: OnboardingImportSource::Chrome,
            import_bookmarks: true,
            import_history: true,
            import_passwords_csv: false,
            import_status: None,
            import_summary: None,
            default_browser_status: None,
        }
    }
}

const HEADER_H: f32 = 50.0;
const FOOTER_H: f32 = 72.0;

pub(crate) fn draw(input: &RenderInput<'_>, state: &OnboardingState) -> Painter {
    let (w, h) = (input.width.max(1.0), input.height.max(1.0));
    let mut pal = ThemePalette::for_theme_and_accent(input.theme, input.browser.settings.accent);
    if input.theme == ResolvedTheme::Dark {
        pal.content_bg = Color::from_hex(0x141417);
        pal.surface = Color::from_hex(0x1C1C20);
    }
    let mut p = Painter::new(pal.content_bg, pal, input.ui.hovered_action.clone());
    let step = state.step;
    let header = HEADER_H.min(h / 4.0);
    let footer = FOOTER_H.min(h / 4.0);
    let mac = input.platform == PlatformChrome::MacOs;
    let left = if mac { MAC_TRAFFIC_LIGHTS_W } else { 0.0 };
    let control_w = 46.0_f32.min(w / 3.0);
    let right = if mac { w } else { w - 3.0 * control_w };
    p.hit(
        r(left, 0.0, right - left, header),
        UiAction::StartWindowDrag,
    );
    if !mac {
        draw_window_controls(&mut p, w, 0.0, control_w, 38.0_f32.min(header));
    }
    if let Some(number) = step.number() {
        let scale = (w / 680.0).min(1.0);
        let logo = 22.0 * scale;
        mascot(&mut p, left + 10.0 * scale, (header - logo) / 2.0, logo);
        strong(
            &mut p,
            r(left + 40.0 * scale, 0.0, 62.0 * scale, header),
            "Imagine",
            13.0 * scale,
        );
        let free_left = left + 106.0 * scale + 8.0;
        let free_right = right - 8.0;
        if free_right - free_left >= 164.0 {
            let center_x = if w * 0.5 - 86.0 >= free_left && w * 0.5 + 86.0 <= free_right {
                w * 0.5
            } else {
                (free_left + free_right) * 0.5
            };
            let bar_w = 34.0;
            let x = center_x - 2.0 * (bar_w + 6.0) + 3.0;
            for i in 0..4 {
                let fill = if i < number { pal.accent } else { pal.border };
                p.quad(r(x + i as f32 * (bar_w + 6.0), 13.0, bar_w, 4.0), fill, 2.0);
            }
            p.centered(
                r(center_x - 82.0, 21.0, 164.0, 19.0),
                &format!("Étape {number} sur 4"),
                11.0,
                pal.text_secondary,
                FontWeight::Medium,
            );
        }
        draw_footer(&mut p, w, h, footer, step);
    } else if step == OnboardingStep::Welcome {
        let y = h - footer / 2.0 - 1.0;
        if footer >= 48.0 || w >= 460.0 {
            p.badge(
                r(
                    24.0,
                    (y - 12.0).max(0.0),
                    66.0_f32.min((w - 48.0).max(0.0)),
                    24.0,
                ),
                "Français",
                11.5,
            );
        }
        let (x, ty) = if w >= 460.0 {
            (102.0, (y - 12.0).max(0.0))
        } else {
            (24.0, (y + 13.0).min((h - 22.0).max(0.0)))
        };
        let avail_w = (w - x - 24.0).max(0.0);
        if avail_w >= 24.0 {
            let privacy = "100 % local · Vos données restent sur votre appareil.";
            let fitted = if avail_w >= 330.0 {
                privacy.to_string()
            } else {
                crate::pages::fit_label(privacy, avail_w, 11.5)
            };
            p.text_ex(
                r(x, ty, avail_w, 22.0_f32.min(h - ty)),
                &fitted,
                11.5,
                pal.text_secondary,
                FontWeight::Regular,
                TextAlign::Right,
            );
        }
    }

    let show_preview = w >= 720.0;
    let (body_w, body_h): (f32, f32) = match step {
        OnboardingStep::Welcome => (600.0, 316.0),
        OnboardingStep::Import => (640.0, 520.0),
        OnboardingStep::Personalization => (if show_preview { 980.0 } else { 440.0 }, 500.0),
        OnboardingStep::SearchEngine => (564.0, 448.0),
        OnboardingStep::FinalSettings => (600.0, 451.0),
        OnboardingStep::Ready => (556.0, 550.0),
    };
    let available_h = (h - header - footer).max(0.0);
    let scale = 1.0_f32
        .min((w - 36.0).max(1.0) / body_w)
        .min((available_h - 24.0).max(1.0) / body_h);
    let slack = (available_h - scale * body_h).max(0.0);
    let y = header
        + match step {
            OnboardingStep::Welcome => slack * 0.30,
            OnboardingStep::Ready => slack * 0.50,
            _ => (slack * 0.50).clamp(12.0, 40.0).min(slack),
        };
    let mut body = Painter::new(pal.content_bg, pal, input.ui.hovered_action.clone());
    match step {
        OnboardingStep::Welcome => draw_welcome(&mut body, body_w),
        OnboardingStep::Import => draw_import(&mut body, body_w, input, state),
        OnboardingStep::Personalization => {
            draw_personalization(&mut body, body_w, input, show_preview)
        }
        OnboardingStep::SearchEngine => {
            draw_search(&mut body, body_w, input.browser.settings.search_engine)
        }
        OnboardingStep::FinalSettings => draw_final_settings(&mut body, body_w, input, state),
        OnboardingStep::Ready => draw_ready(&mut body, body_w, input, state),
    }
    place_body(&mut body, (w - body_w * scale) / 2.0, y, scale);
    p.append(body);
    p
}

fn place_body(body: &mut Painter, x: f32, y: f32, scale: f32) {
    for q in &mut body.list.quads {
        (q.x, q.y) = (q.x * scale, q.y * scale);
        q.width *= scale;
        q.height *= scale;
        q.corner_radius *= scale;
        q.border_width *= scale;
        q.shadow_blur *= scale;
        q.shadow_offset_y *= scale;
    }
    for t in &mut body.list.texts {
        (t.x, t.y) = (t.x * scale, t.y * scale);
        t.max_width *= scale;
        t.max_height *= scale;
        t.size *= scale;
        t.line_height *= scale;
    }
    for image in &mut body.list.images {
        (image.x, image.y) = (image.x * scale, image.y * scale);
        image.w *= scale;
        image.h *= scale;
    }
    for hit in &mut body.hits {
        let rc = &mut hit.rect;
        (rc.x, rc.y) = (rc.x * scale, rc.y * scale);
        rc.width *= scale;
        rc.height *= scale;
    }
    body.translate(x, y);
}

fn mascot(p: &mut Painter, x: f32, y: f32, size: f32) {
    p.list.images.push(ImageQuad {
        id: ImageId::Mascot,
        x,
        y,
        w: size,
        h: size,
        opacity: 1.0,
    });
}

fn strong(p: &mut Painter, rc: Rect, label: &str, size: f32) {
    p.text_ex(
        rc,
        label,
        size,
        p.pal.text_primary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
}

fn paragraph(p: &mut Painter, rc: Rect, text: &str, size: f32, align: TextAlign) {
    p.list.push_text(
        TextSpan::new(
            rc.x,
            rc.y,
            rc.width,
            rc.height,
            text,
            size,
            p.pal.text_secondary,
        )
        .with_align(align)
        .multiline(),
    );
}

fn heading(p: &mut Painter, w: f32, title: &str, subtitle: &str) {
    p.text_ex(
        r(0.0, 0.0, w, 39.0),
        title,
        30.0,
        p.pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    paragraph(p, r(0.0, 48.0, w, 42.0), subtitle, 14.0, TextAlign::Left);
}

fn button(p: &mut Painter, rc: Rect, label: &str, action: UiAction, primary: bool) {
    let hover = p.is_hovered(&action);
    let pal = p.pal;
    let fg = if primary {
        p.quad(rc, if hover { pal.accent_bright } else { pal.accent }, 8.0);
        pal.on_accent
    } else {
        p.bordered(
            rc,
            if hover {
                pal.surface_hover
            } else {
                pal.surface
            },
            8.0,
            pal.border,
        );
        pal.text_primary
    };
    p.centered(rc, label, 13.0, fg, FontWeight::SemiBold);
    p.hit(rc, action);
}

fn plain_button(p: &mut Painter, rc: Rect, label: &str, action: UiAction) {
    if p.is_hovered(&action) {
        p.quad(rc, p.pal.surface_hover, 8.0);
    }
    p.centered(rc, label, 13.0, p.pal.text_primary, FontWeight::Medium);
    p.hit(rc, action);
}

fn draw_footer(p: &mut Painter, w: f32, h: f32, footer: f32, step: OnboardingStep) {
    p.separator_h(0.0, h - footer, w);
    let margin = if w < 360.0 { 8.0 } else { 24.0 };
    let bh = 40.0_f32.min(footer - 2.0).max(1.0);
    let y = h - (footer + bh) / 2.0;
    plain_button(
        p,
        r(margin, y, 70.0, bh),
        "‹  Retour",
        UiAction::OnboardingBack,
    );
    let label = match step {
        OnboardingStep::Import => "Importer",
        OnboardingStep::FinalSettings => "Terminer",
        _ => "Continuer",
    };
    let primary_w = if w < 360.0 { 88.0 } else { 110.0 };
    let x = w - primary_w - margin;
    if step == OnboardingStep::Import {
        plain_button(
            p,
            r(x - 70.0, y, 66.0, bh),
            "Passer",
            UiAction::OnboardingSkip,
        );
    }
    button(
        p,
        r(x, y, primary_w, bh),
        label,
        step.primary_action(),
        true,
    );
}

fn draw_welcome(p: &mut Painter, w: f32) {
    let center = w / 2.0;
    mascot(p, center - 52.0, 0.0, 104.0);
    p.centered(
        r(0.0, 142.0, w, 50.0),
        "Bienvenue dans Imagine",
        40.0,
        p.pal.text_primary,
        FontWeight::Bold,
    );
    paragraph(
        p,
        r(center - 237.0, 202.0, 474.0, 54.0),
        "Un navigateur rapide, léger et respectueux de votre vie privée, écrit en Rust.",
        16.0,
        TextAlign::Center,
    );
    button(
        p,
        r(center - 80.0, 270.0, 160.0, 46.0),
        "Commencer",
        UiAction::OnboardingNext,
        true,
    );
}

fn card(p: &mut Painter, rc: Rect) {
    p.bordered(rc, p.pal.surface, 12.0, p.pal.border);
}

fn option(p: &mut Painter, rc: Rect, action: &UiAction, selected: bool) {
    let pal = p.pal;
    let fill = if p.is_hovered(action) {
        pal.surface_hover
    } else {
        pal.surface
    };
    p.bordered(
        rc,
        fill,
        10.0,
        if selected { pal.accent } else { pal.border },
    );
}

fn radio(p: &mut Painter, x: f32, y: f32, selected: bool) {
    let color = if selected {
        p.pal.accent
    } else {
        p.pal.text_muted
    };
    p.bordered(r(x, y, 17.0, 17.0), Color::TRANSPARENT, 8.5, color);
    if selected {
        p.quad(r(x + 4.0, y + 4.0, 9.0, 9.0), color, 4.5);
    }
}

fn draw_import(p: &mut Painter, w: f32, input: &RenderInput<'_>, state: &OnboardingState) {
    heading(p, w, "Importer vos données", "Retrouvez vos favoris, votre historique et vos mots de passe. L’import se fait sur votre appareil : rien n’est envoyé en ligne.");
    strong(p, r(0.0, 105.0, w, 22.0), "Depuis", 14.0);
    let cw = (w - 12.0) / 2.0;
    for (i, source) in OnboardingImportSource::ALL.into_iter().enumerate() {
        let browser = source.browser_source(input.platform);
        let (label, mono, status) = browser.as_ref().map_or(
            ("Fichier de favoris", "H", "Format HTML exporté"),
            |browser| {
                let found = input
                    .data
                    .detected_browsers
                    .iter()
                    .any(|b| &b.source == browser);
                (
                    browser.label(),
                    browser.monogram(),
                    if found {
                        "Détecté sur cet ordinateur"
                    } else {
                        "Non détecté"
                    },
                )
            },
        );
        let x = (i % 2) as f32 * (cw + 12.0);
        let y = 132.0 + (i / 2) as f32 * 73.0;
        let rc = r(x, y, cw, 62.0);
        let action = UiAction::OnboardingSelectImportSource(source);
        let selected = state.selected_source == source;
        option(p, rc, &action, selected);
        p.monogram(r(x + 14.0, y + 15.0, 32.0, 32.0), mono, 14.0);
        strong(p, r(x + 56.0, y + 10.0, cw - 103.0, 23.0), label, 14.0);
        p.label(
            r(x + 56.0, y + 32.0, cw - 103.0, 19.0),
            status,
            12.0,
            p.pal.text_secondary,
        );
        radio(p, x + cw - 32.0, y + 22.5, selected);
        p.hit(rc, action);
    }

    strong(p, r(0.0, 286.0, w, 23.0), "Éléments à importer", 14.0);
    let top = 315.0;
    let row_h = 44.0;
    card(p, r(0.0, top, w, row_h * 3.0));
    for (i, (label, detail, checked, action)) in [
        (
            "Favoris",
            "Dossiers compris",
            state.import_bookmarks,
            Some(UiAction::OnboardingToggleImportBookmarks),
        ),
        (
            "Historique de navigation",
            "",
            state.import_history,
            (state.selected_source != OnboardingImportSource::BookmarksHtml)
                .then_some(UiAction::OnboardingToggleImportHistory),
        ),
        (
            "Mots de passe (CSV)",
            "Chiffrés sur l’appareil",
            state.import_passwords_csv,
            Some(UiAction::OnboardingToggleImportPasswords),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let y = top + row_h * i as f32;
        let active = action.is_some();
        let checked = active && checked;
        let pal = p.pal;
        if i > 0 {
            p.separator_h(0.0, y, w);
        }
        if let Some(action) = action {
            if p.is_hovered(&action) {
                p.quad(
                    r(1.0, y + 1.0, w - 2.0, row_h - 2.0),
                    pal.surface_hover,
                    8.0,
                );
            }
            p.hit(r(0.0, y, w, row_h), action);
        }
        let check = r(16.0, y + 13.0, 18.0, 18.0);
        if checked {
            p.quad(check, pal.accent, 4.0);
            p.centered(check, "✓", 13.0, pal.on_accent, FontWeight::Bold);
        } else {
            p.bordered(
                check,
                pal.surface,
                4.0,
                if active { pal.text_muted } else { pal.border },
            );
        }
        p.label(
            r(46.0, y, w - 225.0, row_h),
            label,
            14.0,
            if active {
                pal.text_primary
            } else {
                pal.text_muted
            },
        );
        p.text_ex(
            r(w - 180.0, y, 164.0, row_h),
            detail,
            12.0,
            pal.text_secondary,
            FontWeight::Regular,
            TextAlign::Right,
        );
    }
    if let Some(status) = &state.import_status {
        paragraph(p, r(0.0, 459.0, w, 61.0), status, 13.0, TextAlign::Left);
    }
}

fn draw_personalization(p: &mut Painter, w: f32, input: &RenderInput<'_>, show_preview: bool) {
    let settings = &input.browser.settings;
    let column = 440.0;
    heading(
        p,
        column,
        "Faites-le à votre image",
        "Tout reste modifiable ensuite depuis le menu ⋯ > Personnaliser Imagine.",
    );
    strong(p, r(0.0, 100.0, column, 22.0), "Thème", 14.0);
    let cw = (column - 24.0) / 3.0;
    let light = ThemePalette::for_theme(ResolvedTheme::Light);
    let dark = ThemePalette::for_theme(ResolvedTheme::Dark);
    for (i, (theme, label)) in [
        (ThemeMode::System, "Système"),
        (ThemeMode::Light, "Clair"),
        (ThemeMode::Dark, "Sombre"),
    ]
    .into_iter()
    .enumerate()
    {
        let x = i as f32 * (cw + 12.0);
        let rc = r(x, 132.0, cw, 90.0);
        let action = UiAction::SetTheme(theme);
        option(p, rc, &action, theme == settings.theme);
        let swatch = r(x + 9.0, 141.0, cw - 18.0, 50.0);
        if theme == ThemeMode::System {
            preview_theme(
                p,
                r(swatch.x, swatch.y, swatch.width / 2.0, swatch.height),
                light,
            );
            preview_theme(
                p,
                r(
                    swatch.x + swatch.width / 2.0,
                    swatch.y,
                    swatch.width / 2.0,
                    swatch.height,
                ),
                dark,
            );
        } else {
            preview_theme(
                p,
                swatch,
                if theme == ThemeMode::Light {
                    light
                } else {
                    dark
                },
            );
        }
        strong(p, r(x + 9.0, 192.0, cw - 16.0, 28.0), label, 13.0);
        p.hit(rc, action);
    }

    strong(p, r(0.0, 244.0, column, 22.0), "Couleur d’accent", 14.0);
    for (i, accent) in AccentColor::ALL.into_iter().enumerate() {
        let x = i as f32 * 50.0;
        let rc = r(x, 275.0, 36.0, 36.0);
        let action = UiAction::SetAccent(accent);
        let fill = ThemePalette::accent_swatch(input.theme, accent);
        let selected = settings.accent == accent;
        if selected || p.is_hovered(&action) {
            p.bordered(rc, Color::TRANSPARENT, 18.0, fill);
        }
        let dot = r(x + 4.0, 279.0, 28.0, 28.0);
        p.quad(dot, fill, 14.0);
        if selected {
            let ink = if input.theme == ResolvedTheme::Dark {
                dark.chrome_bg
            } else {
                light.content_bg
            };
            p.centered(dot, "✓", 14.0, ink, FontWeight::Bold);
        }
        p.hit(rc, action);
    }
    p.label(
        r(0.0, 315.0, column, 22.0),
        &format!("Couleur actuelle : {}", settings.accent.label()),
        12.0,
        p.pal.text_secondary,
    );

    strong(
        p,
        r(0.0, 353.0, column, 22.0),
        "Disposition des onglets",
        14.0,
    );
    let lw = (column - 20.0) / 3.0;
    for (i, (layout, title, detail)) in [
        (LayoutMode::Compact, "Compacte", "Barre flottante"),
        (LayoutMode::Horizontal, "Classique", "Onglets en haut"),
        (LayoutMode::Vertical, "Verticale", "Barre latérale"),
    ]
    .into_iter()
    .enumerate()
    {
        let x = i as f32 * (lw + 10.0);
        let rc = r(x, 383.0, lw, 100.0);
        let action = UiAction::SetLayout(layout);
        option(p, rc, &action, settings.layout == layout);
        let mini = r(x + 9.0, 392.0, lw - 18.0, 43.0);
        preview_theme(p, mini, p.pal);
        match layout {
            LayoutMode::Compact => {
                p.bordered(
                    r(
                        mini.x + 1.0,
                        mini.y + 1.0,
                        mini.width - 2.0,
                        mini.height - 2.0,
                    ),
                    p.pal.content_bg,
                    3.0,
                    p.pal.border,
                );
                let pw = (mini.width * 0.56).max(16.0);
                p.bordered(
                    r(mini.x + (mini.width - pw) * 0.5, mini.y + 5.0, pw, 7.0),
                    p.pal.surface,
                    3.5,
                    p.pal.border_strong,
                );
            }
            LayoutMode::Horizontal => {
                p.quad(r(x + 10.0, 393.0, lw - 20.0, 9.0), p.pal.border_strong, 3.0);
            }
            LayoutMode::Vertical => {
                p.quad(r(x + 10.0, 393.0, 26.0, 41.0), p.pal.border_strong, 3.0);
            }
        }
        strong(p, r(x + 9.0, 438.0, lw - 18.0, 20.0), title, 12.5);
        p.label(
            r(x + 9.0, 457.0, lw - 18.0, 18.0),
            detail,
            11.0,
            p.pal.text_secondary,
        );
        p.hit(rc, action);
    }

    if show_preview {
        let x = column + 56.0;
        let remaining = w - x;
        strong(p, r(x, 0.0, remaining, 25.0), "Aperçu", 14.0);
        let palette = ThemePalette::for_theme_and_accent(input.theme, settings.accent);
        draw_preview(p, r(x, 30.0, remaining, 330.0), settings.layout, palette);
        p.label(
            r(x, 368.0, remaining, 22.0),
            "L’aperçu suit vos choix en direct.",
            12.0,
            p.pal.text_secondary,
        );
    }
}

fn preview_theme(p: &mut Painter, rc: Rect, palette: ThemePalette) {
    p.bordered(rc, palette.content_bg, 4.0, palette.border);
    p.quad(
        r(rc.x + 1.0, rc.y + 1.0, rc.width - 2.0, 7.0),
        palette.chrome_bg,
        3.0,
    );
}

fn draw_preview(p: &mut Painter, rc: Rect, layout: LayoutMode, pal: ThemePalette) {
    p.push_quad(
        Quad::rounded(rc.x, rc.y, rc.width, rc.height, pal.content_bg, 12.0)
            .with_border(pal.border, 1.0)
            .with_shadow(pal.shadow, 16.0, 7.0),
    );
    let (x, y) = (rc.x + 2.0, rc.y + 2.0);
    let area = match layout {
        LayoutMode::Compact => {
            let pw = (rc.width - 104.0).clamp(80.0, 190.0);
            let px = rc.x + (rc.width - pw) * 0.5;
            p.bordered(
                r(px, y + 10.0, pw, 18.0),
                pal.surface,
                9.0,
                pal.border_strong,
            );
            p.bordered(
                r(px - 22.0, y + 11.0, 16.0, 16.0),
                pal.surface,
                8.0,
                pal.border,
            );
            p.bordered(
                r(px + pw + 6.0, y + 11.0, 16.0, 16.0),
                pal.surface,
                8.0,
                pal.border,
            );
            r(x, y + 28.0, rc.width - 4.0, rc.height - 32.0)
        }
        LayoutMode::Horizontal => {
            p.quad(r(x, y, rc.width - 4.0, 32.0), pal.chrome_bg, 8.0);
            p.quad(r(x + 70.0, y + 7.0, 88.0, 23.0), pal.surface, 6.0);
            p.quad(r(x, y + 32.0, rc.width - 4.0, 29.0), pal.toolbar_bg, 0.0);
            p.quad(
                r(x + 70.0, y + 39.0, rc.width - 92.0, 15.0),
                pal.surface_alt,
                7.5,
            );
            for i in 0..3 {
                p.quad(
                    r(x + 12.0 + 16.0 * i as f32, y + 43.0, 7.0, 7.0),
                    pal.border_strong,
                    3.0,
                );
            }
            p.separator_h(x, y + 61.0, rc.width - 4.0);
            r(x, y + 62.0, rc.width - 4.0, rc.height - 66.0)
        }
        LayoutMode::Vertical => {
            let sidebar = 118.0;
            p.quad(r(x, y, sidebar, rc.height - 4.0), pal.chrome_bg, 8.0);
            p.quad(
                r(x + 9.0, y + 36.0, sidebar - 18.0, 17.0),
                pal.surface_alt,
                7.0,
            );
            for i in 0..4 {
                let fill = if i == 0 {
                    pal.accent_soft
                } else {
                    pal.surface_alt
                };
                p.quad(
                    r(x + 9.0, y + 64.0 + 23.0 * i as f32, sidebar - 18.0, 16.0),
                    fill,
                    4.0,
                );
            }
            r(x + sidebar, y, rc.width - sidebar - 4.0, rc.height - 4.0)
        }
    };
    for (i, color) in [0xFF5F57, 0xFEBC2E, 0x28C840].into_iter().enumerate() {
        p.quad(
            r(x + 12.0 + i as f32 * 15.0, y + 12.0, 8.0, 8.0),
            Color::from_hex(color),
            4.0,
        );
    }
    let cx = area.x + area.width / 2.0;
    let top = area.y + area.height * 0.28;
    mascot(p, cx - 20.0, top, 40.0);
    p.quad(
        r(cx - 110.0, top + 55.0, 220.0, 26.0),
        pal.surface_alt,
        13.0,
    );
    for i in 0..4 {
        let fill = if i == 3 { pal.accent } else { pal.surface_alt };
        p.quad(
            r(cx - 59.0 + i as f32 * 31.0, top + 96.0, 25.0, 25.0),
            fill,
            6.0,
        );
    }
}

fn draw_search(p: &mut Painter, w: f32, selected: SearchEngineId) {
    heading(p, w, "Choisissez votre moteur de recherche", "Il sera utilisé dans la barre d’adresse et sur la page Nouvel onglet. Google est sélectionné par défaut.");
    let top = 108.0;
    let rh = 62.0;
    card(p, r(0.0, top, w, rh * SearchEngineId::ALL.len() as f32));
    for (i, engine) in SearchEngineId::ALL.into_iter().enumerate() {
        let y = top + rh * i as f32;
        let active = engine == selected;
        let action = UiAction::SetSearchEngine(engine);
        let pal = p.pal;
        if active || p.is_hovered(&action) {
            let fill = if active {
                pal.accent_soft
            } else {
                pal.surface_hover
            };
            p.quad(r(1.0, y + 1.0, w - 2.0, rh - 2.0), fill, 8.0);
        }
        if i > 0 {
            p.separator_h(0.0, y, w);
        }
        radio(p, 18.0, y + (rh - 17.0) / 2.0, active);
        p.monogram(r(48.0, y + 16.0, 30.0, 30.0), engine.monogram(), 13.0);
        strong(p, r(94.0, y + 9.0, w - 202.0, 22.0), engine.label(), 14.0);
        let desc = match engine {
            SearchEngineId::Google => "Moteur par défaut d’Imagine",
            SearchEngineId::Bing => "Le moteur de Microsoft",
            SearchEngineId::DuckDuckGo => "Ne conserve pas d’historique de vos recherches",
            SearchEngineId::Qwant => "Moteur de recherche européen",
            SearchEngineId::Ecosia => "Finance des projets de plantation d’arbres",
        };
        p.label(
            r(94.0, y + 32.0, w - 202.0, 19.0),
            desc,
            12.0,
            pal.text_secondary,
        );
        if engine == SearchEngineId::Google {
            p.pill_badge(r(w - 96.0, y + 19.0, 82.0, 24.0), "Par défaut", 11.0);
        }
        p.hit(r(0.0, y, w, rh), action);
    }
}

fn draw_final_settings(p: &mut Painter, w: f32, input: &RenderInput<'_>, state: &OnboardingState) {
    heading(
        p,
        w,
        "Derniers réglages",
        "Vous pourrez les modifier à tout moment dans les Paramètres.",
    );
    let settings = &input.browser.settings;
    let top = 88.0;
    let rh = 68.0;
    card(p, r(0.0, top, w, rh * 4.0));
    for (i, (title, desc, value, action)) in [
        (
            "Navigateur par défaut",
            "Ouvrir les liens des autres applications avec Imagine",
            None,
            UiAction::RequestDefaultBrowser,
        ),
        (
            "Restaurer les onglets à l’ouverture",
            "Reprenez là où vous vous êtes arrêté",
            Some(settings.startup_behavior == StartupBehavior::RestoreSession),
            UiAction::ToggleRestoreTabs,
        ),
        (
            "Ouvrir au démarrage de l’ordinateur",
            "Imagine se lance avec votre session",
            Some(settings.launch_at_login),
            UiAction::ToggleLaunchAtLogin,
        ),
        (
            "Bloqueur de traqueurs",
            "Bloque les domaines publicitaires et les traqueurs réseau",
            Some(settings.adblock_enabled),
            UiAction::ToggleAdblock,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let y = top + rh * i as f32;
        if i > 0 {
            p.separator_h(0.0, y, w);
        }
        if value.is_some() && p.is_hovered(&action) {
            p.quad(r(1.0, y + 1.0, w - 2.0, rh - 2.0), p.pal.surface_hover, 8.0);
        }
        strong(p, r(18.0, y + 10.0, w - 196.0, 24.0), title, 14.0);
        p.label(
            r(18.0, y + 35.0, w - 196.0, 20.0),
            desc,
            12.0,
            p.pal.text_secondary,
        );
        if let Some(value) = value {
            let track = r(w - 59.0, y + 23.0, 38.0, 22.0);
            crate::customize::draw_switch(p, track, value, true);
            p.hit(r(0.0, y, w, rh), action);
        } else {
            button(
                p,
                r(w - 168.0, y + 17.0, 150.0, 34.0),
                "Définir par défaut",
                action,
                false,
            );
        }
    }
    if let Some(status) = &state.default_browser_status {
        paragraph(p, r(0.0, 371.0, w, 37.0), status, 13.0, TextAlign::Left);
    }
    if let Some(message) = &input.ui.toast {
        paragraph(p, r(0.0, 409.0, w, 42.0), message, 13.0, TextAlign::Left);
    }
}

fn draw_ready(p: &mut Painter, w: f32, input: &RenderInput<'_>, state: &OnboardingState) {
    let center = w / 2.0;
    let settings = &input.browser.settings;
    mascot(p, center - 48.0, 0.0, 96.0);
    p.centered(
        r(0.0, 107.0, w, 46.0),
        "Tout est prêt",
        36.0,
        p.pal.text_primary,
        FontWeight::Bold,
    );
    p.centered(
        r(0.0, 160.0, w, 26.0),
        "Imagine est configuré à votre goût. Bonne navigation !",
        15.0,
        p.pal.text_secondary,
        FontWeight::Regular,
    );

    let top = 213.0;
    let row_h = 40.0;
    let theme = match input.theme {
        ResolvedTheme::Light => "Clair",
        ResolvedTheme::Dark => "Sombre",
    };
    let theme = if settings.theme == ThemeMode::System {
        format!("Système · {theme}")
    } else {
        theme.to_owned()
    };
    let protection = if settings.adblock_enabled {
        "Activé"
    } else {
        "Désactivé"
    };
    let rows = [
        ("Thème", theme.as_str()),
        ("Couleur d’accent", settings.accent.label()),
        ("Onglets", settings.layout.label()),
        ("Moteur de recherche", settings.search_engine.label()),
        ("Bloqueur de traqueurs", protection),
        (
            "Import",
            state
                .import_summary
                .as_deref()
                .unwrap_or("Aucune donnée importée"),
        ),
    ];
    let cw = w - 36.0;
    let x = (w - cw) / 2.0;
    card(p, r(x, top, cw, row_h * rows.len() as f32));
    for (i, (label, detail)) in rows.into_iter().enumerate() {
        let y = top + i as f32 * row_h;
        if i > 0 {
            p.separator_h(x, y, cw);
        }
        p.label(
            r(x + 15.0, y, 143.0, row_h),
            label,
            13.0,
            p.pal.text_secondary,
        );
        if i == 1 {
            let label_w = crate::draw::approx_text_width(detail, 13.0);
            p.quad(
                r(x + cw - 27.0 - label_w, y + 15.5, 9.0, 9.0),
                p.pal.accent,
                4.5,
            );
        }
        p.text_ex(
            r(x + 151.0, y, cw - 166.0, row_h),
            detail,
            13.0,
            p.pal.text_primary,
            FontWeight::SemiBold,
            TextAlign::Right,
        );
    }

    button(
        p,
        r(center - 116.0, 477.0, 232.0, 46.0),
        "Commencer à naviguer",
        UiAction::OnboardingFinish,
        true,
    );
    let tip = match input.platform {
        PlatformChrome::MacOs => "Astuce : ⌘L place le curseur dans la barre d’adresse.",
        PlatformChrome::Windows => "Astuce : Ctrl+L place le curseur dans la barre d’adresse.",
    };
    p.centered(
        r(0.0, 525.0, w, 25.0),
        input.ui.toast.as_deref().unwrap_or(tip),
        12.0,
        p.pal.text_secondary,
        FontWeight::Regular,
    );
}

#[cfg(test)]
mod mission_c_tests {
    use imagine_core::{
        AccentColor, BrowserState, LayoutMode, MemoryPressure, ResolvedTheme, SearchEngineId,
        ThemeMode,
    };
    use imagine_platform::MemorySnapshot;

    use super::{OnboardingImportSource, OnboardingState, OnboardingStep};
    use crate::layout::{build_frame, PageData, RenderInput};
    use crate::state::{PlatformChrome, UiAction, UiState};

    #[test]
    fn onboarding_all_steps_fit_and_remain_clickable_from_480x400_to_1280x800() {
        const SIZES: [(f32, f32); 4] = [
            (480.0, 400.0),
            (640.0, 480.0),
            (800.0, 600.0),
            (1280.0, 800.0),
        ];
        let b = BrowserState::new_with_defaults(0);
        let steps: &[(OnboardingStep, &[UiAction])] = &[
            (OnboardingStep::Welcome, &[UiAction::OnboardingNext]),
            (
                OnboardingStep::Import,
                &[
                    UiAction::OnboardingBack,
                    UiAction::OnboardingSkip,
                    UiAction::OnboardingRunImport,
                    UiAction::OnboardingSelectImportSource(OnboardingImportSource::Chrome),
                    UiAction::OnboardingToggleImportBookmarks,
                ],
            ),
            (
                OnboardingStep::Personalization,
                &[
                    UiAction::OnboardingBack,
                    UiAction::OnboardingNext,
                    UiAction::SetTheme(ThemeMode::Dark),
                    UiAction::SetAccent(AccentColor::Blue),
                    UiAction::SetLayout(LayoutMode::Compact),
                ],
            ),
            (
                OnboardingStep::SearchEngine,
                &[
                    UiAction::OnboardingBack,
                    UiAction::OnboardingNext,
                    UiAction::SetSearchEngine(SearchEngineId::DuckDuckGo),
                ],
            ),
            (
                OnboardingStep::FinalSettings,
                &[
                    UiAction::OnboardingBack,
                    UiAction::OnboardingNext,
                    UiAction::RequestDefaultBrowser,
                    UiAction::ToggleAdblock,
                ],
            ),
            (OnboardingStep::Ready, &[UiAction::OnboardingFinish]),
        ];

        for (step, actions) in steps {
            let ui = UiState {
                onboarding: Some(OnboardingState {
                    step: *step,
                    ..OnboardingState::default()
                }),
                ..UiState::default()
            };
            for (platform, (w, h)) in [PlatformChrome::MacOs, PlatformChrome::Windows]
                .into_iter()
                .flat_map(|pl| SIZES.into_iter().map(move |s| (pl, s)))
            {
                let f = build_frame(&RenderInput {
                    browser: &b,
                    ui: &ui,
                    theme: ResolvedTheme::Light,
                    chrome_translucent_effective: false,
                    platform,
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
                });

                for text in &f.main_list.texts {
                    assert!(
                        text.x >= -0.01 && text.x + text.max_width <= w + 0.01,
                        "{step:?} {platform:?} {w}x{h}: débordement X pour {}",
                        text.text
                    );
                    assert!(
                        text.y >= -0.01 && text.y + text.max_height <= h + 0.01,
                        "{step:?} {platform:?} {w}x{h}: débordement Y pour {}",
                        text.text
                    );
                }
                if let (Some(brand), Some(step_label)) = (
                    f.main_list.texts.iter().find(|t| t.text == "Imagine"),
                    f.main_list
                        .texts
                        .iter()
                        .find(|t| t.text.starts_with("Étape ")),
                ) {
                    assert!(
                        brand.x + brand.max_width <= step_label.x + 0.01,
                        "{step:?} {platform:?}: Imagine chevauche {}",
                        step_label.text
                    );
                }
                for action in *actions {
                    let hit = f
                        .hit_boxes
                        .iter()
                        .find(|hb| &hb.action == action)
                        .unwrap_or_else(|| panic!("{action:?} absent dans {step:?}"));
                    assert!(hit.rect.x >= -0.01 && hit.rect.x + hit.rect.width <= w + 0.01);
                    assert!(hit.rect.y >= -0.01 && hit.rect.y + hit.rect.height <= h + 0.01);
                    let cx = hit.rect.x + hit.rect.width * 0.5;
                    let cy = hit.rect.y + hit.rect.height * 0.5;
                    assert_eq!(
                        f.hit_test_main(cx, cy).as_ref(),
                        Some(action),
                        "{step:?} {platform:?} {w}x{h}"
                    );
                }
            }
        }
    }
}
