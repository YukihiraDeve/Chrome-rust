//! Assistant de première utilisation, dessiné intégralement dans la surface GPU.

use imagine_core::{
    AccentColor, BrowserSource, BrowserState, LayoutMode, ResolvedTheme, SearchEngineId,
    StartupBehavior, ThemeMode,
};
use imagine_engine::Rect;
use imagine_gpu::{Color, FontWeight, ImageId, ImageQuad, Quad, TextAlign, TextSpan};

use crate::components::{self, BadgeTone, ButtonSize, ButtonVariant, ControlState};
use crate::dialog::wrap_text;
use crate::draw::{r, safe_text_width, Painter};
use crate::layout::{
    draw_window_controls, focus_order, reveal_scroll, FrameOutput, RenderInput,
    MAC_TRAFFIC_LIGHTS_W,
};
use crate::state::HitBox;
use crate::tokens::{Breakpoint, ControlH, Radius, TypeScale, TypeStyle};
use crate::{PlatformChrome, ThemePalette, UiAction, UiState};

/// Touche de navigation clavier traitée par l'assistant de bienvenue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingNavKey {
    Tab,
    BackTab,
    Left,
    Right,
    Up,
    Down,
    Enter,
    Space,
    Escape,
}

/// Résultat d'une touche transmise à l'assistant de bienvenue.
#[derive(Debug, Clone, PartialEq)]
pub enum OnboardingKeyOutcome {
    Ignored,
    Updated,
    Trigger(UiAction),
    Dismiss,
}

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

#[derive(Debug, Clone, PartialEq)]
pub struct OnboardingState {
    pub step: OnboardingStep,
    pub selected_source: OnboardingImportSource,
    pub import_bookmarks: bool,
    pub import_history: bool,
    pub import_passwords_csv: bool,
    pub import_status: Option<String>,
    pub import_summary: Option<String>,
    pub default_browser_status: Option<String>,
    /// Défilement vertical de l'étape, borné au dessin par `FrameOutput::onboarding_max_scroll_y`.
    /// À remettre à zéro en changeant d'étape.
    pub scroll_y: f32,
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
            scroll_y: 0.0,
        }
    }
}

const HEADER_H: f32 = 50.0;
const FOOTER_H: f32 = 72.0;
/// Marge latérale du contenu.
const MARGIN_X: f32 = 18.0;
/// Marge au-dessus et au-dessous du contenu défilant.
const BODY_PAD: f32 = 12.0;
/// Écart entre le contenu et ses actions quand elles le suivent (macOS).
const INLINE_GAP: f32 = 12.0;
/// Colonne des options de personnalisation, puis aperçu à sa droite si la place le permet.
const OPTIONS_W: f32 = 440.0;
const PREVIEW_GAP: f32 = 56.0;
const PREVIEW_MIN_W: f32 = 300.0;

/// Largeur du contenu d'une étape dans `avail` pixels. Le texte garde sa taille : ce sont les
/// grilles qui changent de nombre de colonnes.
fn body_width(step: OnboardingStep, avail: f32) -> f32 {
    let ideal: f32 = match step {
        OnboardingStep::Welcome | OnboardingStep::SearchEngine | OnboardingStep::FinalSettings => {
            600.0
        }
        OnboardingStep::Import => 640.0,
        OnboardingStep::Personalization => {
            if avail >= OPTIONS_W + PREVIEW_GAP + PREVIEW_MIN_W {
                980.0
            } else {
                OPTIONS_W
            }
        }
        OnboardingStep::Ready => 556.0,
    };
    ideal.min(avail).max(1.0)
}

/// Hauteur réservée quand la fenêtre le permet : l'arrivée d'un message ne déplace pas les actions.
fn reserved_height(step: OnboardingStep) -> f32 {
    match step {
        OnboardingStep::Welcome => 316.0,
        OnboardingStep::Import => 520.0,
        OnboardingStep::Personalization => 500.0,
        OnboardingStep::SearchEngine => 448.0,
        OnboardingStep::FinalSettings => 451.0,
        OnboardingStep::Ready => 550.0,
    }
}

fn is_narrow(input: &RenderInput<'_>) -> bool {
    Breakpoint::of(input.width) < Breakpoint::Md
}

pub(crate) fn draw(input: &RenderInput<'_>, state: &OnboardingState, out: &mut FrameOutput) {
    let (w, h) = (input.width.max(1.0), input.height.max(1.0));
    let mut pal = ThemePalette::for_theme_accent_platform(
        input.theme,
        input.browser.settings.accent,
        input.platform,
    );
    if input.theme == ResolvedTheme::Dark {
        pal.content_bg = pal.toolbar_bg;
        pal.surface = pal.overlay_bg;
    }
    let mut p = Painter::new(pal.content_bg, pal, input.ui.hovered_action.clone())
        .with_pressed(input.ui.pressed_action.clone());
    let step = state.step;
    let numbered = step.number().is_some();
    let header = HEADER_H.min(h / 4.0);
    draw_header(&mut p, input, step, w, header);

    let body_w = body_width(step, w - 2.0 * MARGIN_X);
    let mut body = crate::pages::page_painter(&p, input);
    let natural_h = match step {
        OnboardingStep::Welcome => draw_welcome(&mut body, input.ui, body_w),
        OnboardingStep::Import => draw_import(&mut body, body_w, input, state),
        OnboardingStep::Personalization => draw_personalization(&mut body, body_w, input),
        OnboardingStep::SearchEngine => {
            draw_search(&mut body, body_w, input.browser.settings.search_engine)
        }
        OnboardingStep::FinalSettings => draw_final_settings(&mut body, body_w, input, state),
        OnboardingStep::Ready => draw_ready(&mut body, body_w, input, state),
    };

    // Sur macOS, les actions suivent le contenu tant qu'il tient ; dès qu'il défile, elles se
    // fixent en pied de fenêtre pour rester visibles.
    let actions_h = INLINE_GAP + ControlH::PRIMARY;
    let inline = numbered
        && input.platform == PlatformChrome::MacOs
        && natural_h + actions_h + 2.0 * BODY_PAD <= h - header;
    let footer = if step == OnboardingStep::Welcome || (numbered && !inline) {
        (h / 4.0).clamp(ControlH::STANDARD, FOOTER_H)
    } else {
        0.0
    };
    let view = r(0.0, header, w, (h - header - footer).max(0.0));
    let trailing = if inline { actions_h } else { 0.0 };
    let reserved_h = natural_h.max(reserved_height(step));
    let step_h = if reserved_h + trailing + 2.0 * BODY_PAD <= view.height {
        reserved_h
    } else {
        natural_h
    };
    if inline {
        let row = r(0.0, step_h + INLINE_GAP, body_w, ControlH::PRIMARY);
        draw_actions(&mut body, input.ui, row, step);
    }
    let body_h = step_h + trailing;
    let slack = (view.height - body_h).max(0.0);
    let top = match step {
        OnboardingStep::Welcome => slack * 0.30,
        OnboardingStep::Ready => slack * 0.32,
        _ => (slack * 0.50).min(40.0),
    }
    .max(BODY_PAD);
    let content_h = body_h + 2.0 * BODY_PAD;
    let max_scroll = (content_h - view.height).max(0.0);
    let scroll = state.scroll_y.clamp(0.0, max_scroll);
    body.translate((w - body_w) / 2.0, header + top - scroll);

    out.onboarding_max_scroll_y = max_scroll;
    out.onboarding_scroll_viewport = Some(view);
    out.onboarding_focus_targets = focus_order(body.hits.iter().cloned());

    draw_focus_ring(&mut body, input.ui);
    crate::pages::append_page_view(&mut p, body, view);
    if max_scroll > 0.0 {
        if scroll > 0.0 {
            p.separator_h(0.0, header - 1.0, w);
        }
        let thumb_h = (view.height * view.height / content_h).max(24.0_f32.min(view.height));
        let thumb_y = view.y + (view.height - thumb_h) * scroll / max_scroll;
        p.quad(r(w - 6.0, thumb_y, 4.0, thumb_h), pal.border_strong, 2.0);
    }

    if step == OnboardingStep::Welcome {
        draw_welcome_footer(&mut p, r(0.0, h - footer, w, footer));
    } else if footer > 0.0 {
        p.separator_h(0.0, h - footer, w);
        let margin = if is_narrow(input) { MARGIN_X } else { 24.0 };
        let bh = if footer >= ControlH::PRIMARY + 4.0 {
            ControlH::PRIMARY
        } else {
            ControlH::STANDARD
        };
        let row = r(
            margin,
            h - (footer + bh) / 2.0,
            (w - 2.0 * margin).max(1.0),
            bh,
        );
        draw_actions(&mut p, input.ui, row, step);
    }
    if !out
        .onboarding_focus_targets
        .iter()
        .any(|hb| input.ui.focused_action.as_ref() == Some(&hb.action))
    {
        draw_focus_ring(&mut p, input.ui);
    }
    out.main_list = p.list;
    out.hit_boxes = p.hits;
}

/// Anneau de focus clavier autour de la cible focalisée, si `p` la contient.
fn draw_focus_ring(p: &mut Painter, ui: &UiState) {
    let Some(focused) = ui
        .focused_action
        .as_ref()
        .filter(|action| ui.keyboard_focus_visible && action.is_focusable())
    else {
        return;
    };
    let Some(rc) = p
        .hits
        .iter()
        .rfind(|hb| &hb.action == focused)
        .map(|hb| hb.rect)
    else {
        return;
    };
    let radius = match focused {
        UiAction::SetAccent(_) => rc.width * 0.5,
        UiAction::OnboardingSelectImportSource(_)
        | UiAction::SetTheme(_)
        | UiAction::SetLayout(_) => OPTION_RADIUS,
        _ => Radius::MD,
    };
    components::focus_ring(p, rc, radius, true);
}

fn draw_header(
    p: &mut Painter,
    input: &RenderInput<'_>,
    step: OnboardingStep,
    w: f32,
    header: f32,
) {
    let pal = p.pal;
    let mac = input.platform == PlatformChrome::MacOs;
    let control_w = 46.0_f32.min(w / 3.0);
    let left = if mac { MAC_TRAFFIC_LIGHTS_W } else { 0.0 };
    let right = if mac { w } else { w - 3.0 * control_w };
    p.hit(
        r(left, 0.0, right - left, header),
        UiAction::StartWindowDrag,
    );
    if !mac {
        draw_window_controls(p, w, 0.0, control_w, 46.0_f32.min(header));
    }
    let Some(number) = step.number() else {
        return;
    };
    mascot(p, left + 10.0, (header - 22.0) / 2.0, 22.0);

    // La progression passe avant le nom du produit quand la barre est étroite.
    let brand_x = left + 40.0;
    let free_right = right - 8.0;
    let with_brand = free_right - (brand_x + 74.0) >= 164.0;
    if with_brand {
        strong(p, r(brand_x, 0.0, 62.0, header), "Imagine", 13.0);
    }
    let free_left = brand_x + if with_brand { 74.0 } else { 0.0 };
    let label = format!("Étape {number} sur 4");
    let min_w = safe_text_width(&label, TypeScale::CAPTION.size);
    let avail = (free_right - free_left).min(164.0);
    if avail < min_w {
        return;
    }
    let half = avail / 2.0;
    let center_x = if w * 0.5 - half - 4.0 >= free_left && w * 0.5 + half + 4.0 <= free_right {
        w * 0.5
    } else {
        (free_left + free_right) * 0.5
    };
    let bar_w = ((avail - 18.0) / 4.0).min(34.0);
    let x = center_x - 2.0 * (bar_w + 6.0) + 3.0;
    for i in 0..4 {
        let fill = if i < number { pal.accent } else { pal.border };
        p.quad(r(x + i as f32 * (bar_w + 6.0), 13.0, bar_w, 4.0), fill, 2.0);
    }
    p.centered(
        r(center_x - half, 21.0, avail, 19.0),
        &label,
        TypeScale::CAPTION.size,
        pal.text_secondary,
        FontWeight::Medium,
    );
}

/// Langue et promesse de confidentialité : côte à côte, sinon le texte seul sur toute la largeur.
fn draw_welcome_footer(p: &mut Painter, rc: Rect) {
    const PRIVACY: &str = "100 % local · Vos données restent sur votre appareil.";
    const BADGE_W: f32 = 72.0;
    let style = TypeScale::CAPTION;
    let max_lines = ((rc.height - 8.0) / style.line_height).floor().max(1.0) as usize;
    let full = r(24.0, rc.y, (rc.width - 48.0).max(1.0), rc.height);
    let beside = r(
        full.x + BADGE_W + 12.0,
        rc.y,
        (full.width - BADGE_W - 12.0).max(1.0),
        rc.height,
    );
    let center = rc.y + rc.height / 2.0;
    let with_badge = text_lines(PRIVACY, beside.width, style.size) <= max_lines;
    if with_badge {
        components::badge(
            p,
            r(full.x, center - 12.0, BADGE_W, 24.0),
            "Français",
            BadgeTone::Info,
        );
    }
    let area = if with_badge { beside } else { full };
    let lines = text_lines(PRIVACY, area.width, style.size).min(max_lines);
    let color = p.pal.text_secondary;
    let top = center - lines as f32 * style.line_height / 2.0;
    p.with_clip(rc, |p| {
        flow_text(
            p,
            (area.x, top, area.width),
            PRIVACY,
            style,
            FontWeight::Regular,
            color,
            if with_badge {
                TextAlign::Right
            } else {
                TextAlign::Center
            },
        );
    });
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

/// Nombre de lignes que `text` occupe dans `w` pixels. L'estimation n'est pas réduite : SF Pro
/// atteint 97 % de [`safe_text_width`] en graisse normale et 100 % en demi-gras.
fn text_lines(text: &str, w: f32, size: f32) -> usize {
    wrap_text(text, w, size).len().max(1)
}

/// Texte replié à partir de `(x, y)` sur une largeur `w` ; renvoie la hauteur occupée.
fn flow_text(
    p: &mut Painter,
    (x, y, w): (f32, f32, f32),
    text: &str,
    style: TypeStyle,
    weight: FontWeight,
    color: Color,
    align: TextAlign,
) -> f32 {
    let height = text_lines(text, w, style.size) as f32 * style.line_height;
    p.push_text(
        TextSpan::new(x, y, w, height, text, style.size, color)
            .with_weight(weight)
            .with_align(align)
            .with_line_height(style.line_height)
            .multiline(),
    );
    height
}

/// Titre d'étape : la première taille qui tient sur une ligne, sinon sur deux.
fn title(p: &mut Painter, y: f32, w: f32, text: &str, sizes: &[f32], align: TextAlign) -> f32 {
    let fits = |max: usize| {
        sizes
            .iter()
            .copied()
            .find(|size| text_lines(text, w, *size) <= max)
    };
    let size = fits(1)
        .or_else(|| fits(2))
        .or_else(|| sizes.last().copied())
        .unwrap_or(TypeScale::TITLE.size);
    let style = TypeStyle {
        size,
        line_height: (size * 1.3).round(),
    };
    let color = p.pal.text_primary;
    flow_text(p, (0.0, y, w), text, style, FontWeight::Bold, color, align)
}

/// Titre et sous-titre ; renvoie le haut du premier bloc de l'étape.
fn heading(p: &mut Painter, w: f32, text: &str, subtitle: &str) -> f32 {
    let color = p.pal.text_secondary;
    let y = title(p, 0.0, w, text, &[30.0, 24.0], TextAlign::Left) + 9.0;
    let subtitle_h = flow_text(
        p,
        (0.0, y, w),
        subtitle,
        TypeScale::BODY,
        FontWeight::Regular,
        color,
        TextAlign::Left,
    );
    y + subtitle_h + 17.0
}

/// Message d'état sous une étape ; renvoie sa hauteur.
fn status_text(p: &mut Painter, y: f32, w: f32, text: &str) -> f32 {
    let color = p.pal.text_secondary;
    flow_text(
        p,
        (0.0, y, w),
        text,
        TypeScale::CHROME,
        FontWeight::Regular,
        color,
        TextAlign::Left,
    )
}

fn button(
    p: &mut Painter,
    ui: &UiState,
    rc: Rect,
    label: &str,
    action: UiAction,
    variant: ButtonVariant,
) {
    let state = ControlState {
        hovered: ui.hovered_action.as_ref() == Some(&action),
        pressed: ui.pressed_action.as_ref() == Some(&action),
        focused: false,
        keyboard_focus_visible: false,
        disabled: false,
    };
    let size = if rc.height >= ControlH::PRIMARY {
        ButtonSize::Primary
    } else {
        ButtonSize::Standard
    };
    components::button(p, rc, label, variant, size, state, Some(action));
}

fn primary_label(step: OnboardingStep) -> &'static str {
    match step {
        OnboardingStep::Import => "Importer",
        OnboardingStep::FinalSettings => "Terminer",
        _ => "Continuer",
    }
}

/// Retour à gauche, action principale à droite, « Passer » juste avant elle. Sur une rangée
/// étroite, l'action principale occupe toute la place restante.
fn draw_actions(p: &mut Painter, ui: &UiState, row: Rect, step: OnboardingStep) {
    let at = |x: f32, w: f32| r(row.x + x, row.y, w, row.height);
    let narrow = row.width < OPTIONS_W;
    let gap = if narrow { 6.0 } else { 8.0 };
    let (back, back_w) = match row.width {
        w if w < 270.0 => ("‹", 32.0),
        w if w < OPTIONS_W => ("‹  Retour", 96.0),
        _ => ("‹  Retour", 104.0),
    };
    let skip_w = match step {
        OnboardingStep::Import if narrow => 74.0,
        OnboardingStep::Import => 82.0,
        _ => 0.0,
    };
    let taken = back_w + gap + if skip_w > 0.0 { skip_w + gap } else { 0.0 };
    let primary_w = if narrow {
        (row.width - taken).max(1.0)
    } else {
        132.0
    };
    let primary_x = row.width - primary_w;
    button(
        p,
        ui,
        at(0.0, back_w),
        back,
        UiAction::OnboardingBack,
        ButtonVariant::Ghost,
    );
    if skip_w > 0.0 {
        button(
            p,
            ui,
            at(primary_x - gap - skip_w, skip_w),
            "Passer",
            UiAction::OnboardingSkip,
            ButtonVariant::Ghost,
        );
    }
    button(
        p,
        ui,
        at(primary_x, primary_w),
        primary_label(step),
        step.primary_action(),
        ButtonVariant::Primary,
    );
}

fn draw_welcome(p: &mut Painter, ui: &UiState, w: f32) -> f32 {
    let center = w / 2.0;
    mascot(p, center - 52.0, 0.0, 104.0);
    let mut y = 142.0;
    y += title(
        p,
        y,
        w,
        "Bienvenue dans Imagine",
        &[40.0, 32.0, 24.0],
        TextAlign::Center,
    ) + 8.0;
    let text_w = w.min(474.0);
    let color = p.pal.text_secondary;
    y += flow_text(
        p,
        (center - text_w / 2.0, y, text_w),
        "Un navigateur rapide, léger et respectueux de votre vie privée, écrit en Rust.",
        TypeScale::BODY_LARGE,
        FontWeight::Regular,
        color,
        TextAlign::Center,
    ) + 24.0;
    let button_w = w.min(160.0);
    button(
        p,
        ui,
        r(center - button_w / 2.0, y, button_w, ControlH::PRIMARY),
        "Commencer",
        UiAction::OnboardingNext,
        ButtonVariant::Primary,
    );
    y + ControlH::PRIMARY
}

const OPTION_RADIUS: f32 = 10.0;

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
        OPTION_RADIUS,
        if selected { pal.accent } else { pal.border },
    );
}

/// Emplacements de trois options : côte à côte si chacune garde `min_w` pixels, sinon empilées.
struct OptionCells {
    cells: [Rect; 3],
    stacked: bool,
    bottom: f32,
}

impl OptionCells {
    const STACKED_H: f32 = 62.0;
    const STACKED_GAP: f32 = 8.0;

    fn new(y: f32, w: f32, gap: f32, height: f32, min_w: f32) -> Self {
        let cw = (w - 2.0 * gap) / 3.0;
        let stacked = cw < min_w;
        let cells = [0.0, 1.0, 2.0].map(|i| {
            if stacked {
                let step = Self::STACKED_H + Self::STACKED_GAP;
                r(0.0, y + i * step, w, Self::STACKED_H)
            } else {
                r(i * (cw + gap), y, cw, height)
            }
        });
        Self {
            cells,
            stacked,
            bottom: cells[2].y + cells[2].height,
        }
    }

    /// Vignette d'une option, puis coin et largeur de son texte.
    fn parts(&self, i: usize, swatch_h: f32) -> (Rect, f32, f32, f32) {
        let rc = self.cells[i];
        if self.stacked {
            let swatch = r(rc.x + 9.0, rc.y + 9.0, 72.0, rc.height - 18.0);
            (swatch, rc.x + 93.0, rc.y + 10.0, rc.width - 102.0)
        } else {
            let swatch = r(rc.x + 9.0, rc.y + 9.0, rc.width - 18.0, swatch_h);
            (
                swatch,
                swatch.x,
                swatch.y + swatch.height + 2.0,
                swatch.width,
            )
        }
    }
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

fn draw_import(p: &mut Painter, w: f32, input: &RenderInput<'_>, state: &OnboardingState) -> f32 {
    let mut y = heading(p, w, "Importer vos données", "Retrouvez vos favoris, votre historique et vos mots de passe. L’import se fait sur votre appareil : rien n’est envoyé en ligne.");
    strong(p, r(0.0, y, w, 22.0), "Depuis", 14.0);
    y += 27.0;
    let columns = if is_narrow(input) { 1 } else { 2 };
    let cw = (w - 12.0 * (columns - 1) as f32) / columns as f32;
    let (card_h, card_step) = (62.0, 73.0);
    for (i, source) in OnboardingImportSource::ALL.into_iter().enumerate() {
        let x = (i % columns) as f32 * (cw + 12.0);
        let cy = y + (i / columns) as f32 * card_step;
        let rc = r(x, cy, cw, card_h);
        // Sans la place du monogramme et du libellé, c'est le libellé qui reste.
        let text_x = if cw >= 250.0 { 56.0 } else { 14.0 };
        let text_w = cw - text_x - 47.0;
        let browser = source.browser_source(input.platform);
        let (label, mono, status) = browser.as_ref().map_or(
            ("Fichier de favoris", "H", "Format HTML exporté"),
            |browser| {
                let found = input
                    .data
                    .detected_browsers
                    .iter()
                    .any(|b| &b.source == browser);
                let status = if !found {
                    "Non détecté"
                } else if safe_text_width("Détecté sur cet ordinateur", 12.0) <= text_w {
                    "Détecté sur cet ordinateur"
                } else {
                    "Détecté"
                };
                (browser.label(), browser.monogram(), status)
            },
        );
        let action = UiAction::OnboardingSelectImportSource(source);
        let selected = state.selected_source == source;
        option(p, rc, &action, selected);
        if text_x > 14.0 {
            p.monogram(r(x + 14.0, cy + 15.0, 32.0, 32.0), mono, 14.0);
        }
        strong(p, r(x + text_x, cy + 10.0, text_w, 23.0), label, 14.0);
        p.label(
            r(x + text_x, cy + 32.0, text_w, 19.0),
            status,
            TypeScale::CAPTION.size,
            p.pal.text_secondary,
        );
        radio(p, x + cw - 32.0, cy + 22.5, selected);
        p.hit(rc, action);
    }
    let rows = OnboardingImportSource::ALL.len().div_ceil(columns);
    y += rows as f32 * card_step + 8.0;

    strong(p, r(0.0, y, w, 23.0), "Éléments à importer", 14.0);
    y += 29.0;
    let items = [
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
    ];
    // Étroit : la précision passe sous le libellé au lieu de le comprimer.
    let stacked = w < 460.0;
    let label_w = if stacked { w - 62.0 } else { w - 225.0 };
    let metrics = items.each_ref().map(|(label, detail, _, _)| {
        let label_h =
            text_lines(label, label_w, TypeScale::BODY.size) as f32 * TypeScale::BODY.line_height;
        let detail_h = if stacked && !detail.is_empty() {
            TypeScale::CAPTION.line_height
        } else {
            0.0
        };
        (label_h, detail_h, (label_h + detail_h + 20.0).max(44.0))
    });
    card(
        p,
        r(0.0, y, w, metrics.iter().map(|(_, _, row_h)| row_h).sum()),
    );
    for (i, ((label, detail, checked, action), (label_h, detail_h, row_h))) in
        items.into_iter().zip(metrics).enumerate()
    {
        let active = action.is_some();
        let checked = active && checked;
        let pal = p.pal;
        if i > 0 {
            p.separator_h(0.0, y, w);
        }
        if let Some(act) = &action {
            let fill = if p.is_pressed(act) {
                Some(pal.state_pressed)
            } else {
                p.is_hovered(act).then_some(pal.state_hover)
            };
            if let Some(fill) = fill {
                p.quad(r(1.0, y + 1.0, w - 2.0, row_h - 2.0), fill, Radius::MD);
            }
        }
        let check_state = if !active {
            ControlState::disabled()
        } else if let Some(act) = &action {
            ControlState::from_ui(input.ui, act, false, false)
        } else {
            ControlState::normal()
        };
        components::checkbox(p, r(16.0, y, 18.0, row_h), checked, check_state, None);
        if let Some(action) = action {
            p.hit(r(0.0, y, w, row_h), action);
        }
        let text_y = y + (row_h - label_h - detail_h) / 2.0;
        flow_text(
            p,
            (46.0, text_y, label_w),
            label,
            TypeScale::BODY,
            FontWeight::Regular,
            if active {
                pal.text_primary
            } else {
                pal.text_muted
            },
            TextAlign::Left,
        );
        let (detail_rc, align) = if stacked {
            (
                r(46.0, text_y + label_h, label_w, detail_h),
                TextAlign::Left,
            )
        } else {
            (r(w - 180.0, y, 164.0, row_h), TextAlign::Right)
        };
        p.text_ex(
            detail_rc,
            detail,
            TypeScale::CAPTION.size,
            pal.text_secondary,
            FontWeight::Regular,
            align,
        );
        y += row_h;
    }
    if let Some(status) = &state.import_status {
        y += 12.0;
        y += status_text(p, y, w, status);
    }
    y
}

fn draw_personalization(p: &mut Painter, w: f32, input: &RenderInput<'_>) -> f32 {
    let settings = &input.browser.settings;
    let column = w.min(OPTIONS_W);
    let mut y = heading(
        p,
        column,
        "Faites-le à votre image",
        "Tout reste modifiable ensuite depuis le menu ⋯ > Personnaliser Imagine.",
    );
    strong(p, r(0.0, y, column, 22.0), "Thème", 14.0);
    y += 32.0;
    let light = ThemePalette::for_theme(ResolvedTheme::Light);
    let dark = ThemePalette::for_theme(ResolvedTheme::Dark);
    let grid = OptionCells::new(y, column, 12.0, 90.0, 78.0);
    for (i, (theme, label)) in [
        (ThemeMode::System, "Système"),
        (ThemeMode::Light, "Clair"),
        (ThemeMode::Dark, "Sombre"),
    ]
    .into_iter()
    .enumerate()
    {
        let rc = grid.cells[i];
        let action = UiAction::SetTheme(theme);
        option(p, rc, &action, theme == settings.theme);
        let (swatch, tx, ty, tw) = grid.parts(i, 50.0);
        match theme {
            ThemeMode::System => {
                let half = swatch.width / 2.0;
                preview_theme(p, r(swatch.x, swatch.y, half, swatch.height), light);
                preview_theme(p, r(swatch.x + half, swatch.y, half, swatch.height), dark);
            }
            ThemeMode::Light => preview_theme(p, swatch, light),
            ThemeMode::Dark => preview_theme(p, swatch, dark),
        }
        let label_rc = if grid.stacked {
            r(tx, rc.y, tw, rc.height)
        } else {
            r(tx, ty - 1.0, tw, 28.0)
        };
        strong(p, label_rc, label, 13.0);
        p.hit(rc, action);
    }
    y = grid.bottom + 22.0;

    strong(p, r(0.0, y, column, 22.0), "Couleur d’accent", 14.0);
    y += 31.0;
    let dot_w = 36.0;
    let count = AccentColor::ALL.len();
    let per_row = if (column - dot_w) / (count - 1) as f32 >= dot_w + 8.0 {
        count
    } else {
        count.div_ceil(2)
    };
    let dot_step = ((column - dot_w) / (per_row - 1) as f32).min(50.0);
    for (i, accent) in AccentColor::ALL.into_iter().enumerate() {
        let x = (i % per_row) as f32 * dot_step;
        let rc = r(x, y + (i / per_row) as f32 * 44.0, dot_w, dot_w);
        let action = UiAction::SetAccent(accent);
        let fill = ThemePalette::accent_swatch(input.theme, accent);
        let selected = settings.accent == accent;
        if selected || p.is_hovered(&action) {
            p.bordered(rc, Color::TRANSPARENT, 18.0, fill);
        }
        let dot = r(rc.x + 4.0, rc.y + 4.0, 28.0, 28.0);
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
    y += (count.div_ceil(per_row) - 1) as f32 * 44.0 + 40.0;
    p.label(
        r(0.0, y, column, 22.0),
        &format!("Couleur actuelle : {}", settings.accent.label()),
        TypeScale::CAPTION.size,
        p.pal.text_secondary,
    );
    y += 38.0;

    strong(p, r(0.0, y, column, 22.0), "Disposition des onglets", 14.0);
    y += 30.0;
    let grid = OptionCells::new(y, column, 10.0, 100.0, 116.0);
    for (i, (layout, title, detail)) in [
        (LayoutMode::Compact, "Compacte", "Barre flottante"),
        (LayoutMode::Horizontal, "Classique", "Onglets en haut"),
        (LayoutMode::Vertical, "Verticale", "Barre latérale"),
    ]
    .into_iter()
    .enumerate()
    {
        let rc = grid.cells[i];
        let action = UiAction::SetLayout(layout);
        option(p, rc, &action, settings.layout == layout);
        let (mini, tx, ty, tw) = grid.parts(i, 43.0);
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
                p.quad(
                    r(mini.x + 1.0, mini.y + 1.0, mini.width - 2.0, 9.0),
                    p.pal.border_strong,
                    3.0,
                );
            }
            LayoutMode::Vertical => {
                p.quad(
                    r(mini.x + 1.0, mini.y + 1.0, 26.0, mini.height - 2.0),
                    p.pal.border_strong,
                    3.0,
                );
            }
        }
        strong(p, r(tx, ty, tw, 20.0), title, TypeScale::CHROME.size);
        p.label(
            r(tx, ty + 20.0, tw, 18.0),
            &crate::pages::fit_label(detail, tw, TypeScale::CAPTION.size),
            TypeScale::CAPTION.size,
            p.pal.text_secondary,
        );
        p.hit(rc, action);
    }
    y = grid.bottom;

    let preview_w = w - column - PREVIEW_GAP;
    if preview_w >= PREVIEW_MIN_W {
        let x = column + PREVIEW_GAP;
        strong(p, r(x, 0.0, preview_w, 25.0), "Aperçu", 14.0);
        let palette =
            ThemePalette::for_theme_accent_platform(input.theme, settings.accent, input.platform);
        draw_preview(p, r(x, 30.0, preview_w, 330.0), settings.layout, palette);
        p.label(
            r(x, 368.0, preview_w, 22.0),
            "L’aperçu suit vos choix en direct.",
            TypeScale::CAPTION.size,
            p.pal.text_secondary,
        );
        y = y.max(390.0);
    }
    y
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

fn draw_search(p: &mut Painter, w: f32, selected: SearchEngineId) -> f32 {
    const BADGE_W: f32 = 84.0;
    let mut y = heading(p, w, "Choisissez votre moteur de recherche", "Il sera utilisé dans la barre d’adresse et sur la page Nouvel onglet. Google est sélectionné par défaut.");
    let roomy = w >= OPTIONS_W;
    let (radio_x, mono_x, text_x) = if roomy {
        (18.0, 48.0, 94.0)
    } else {
        (14.0, 42.0, 82.0)
    };
    // Le badge occupe sa propre colonne, ou la ligne du nom quand la place manque.
    let desc_w = w - text_x - if roomy { BADGE_W + 24.0 } else { 14.0 };
    let engines = SearchEngineId::ALL.map(|engine| {
        let desc = match engine {
            SearchEngineId::Google => "Moteur par défaut d’Imagine",
            SearchEngineId::Bing => "Le moteur de Microsoft",
            SearchEngineId::DuckDuckGo => "Ne conserve pas d’historique de vos recherches",
            SearchEngineId::Qwant => "Moteur de recherche européen",
            SearchEngineId::Ecosia => "Finance des projets de plantation d’arbres",
        };
        let desc_h = text_lines(desc, desc_w, TypeScale::CAPTION.size) as f32
            * TypeScale::CAPTION.line_height;
        (engine, desc, desc_h + 46.0)
    });
    card(
        p,
        r(0.0, y, w, engines.iter().map(|(_, _, row_h)| row_h).sum()),
    );
    for (i, (engine, desc, row_h)) in engines.into_iter().enumerate() {
        let active = engine == selected;
        let action = UiAction::SetSearchEngine(engine);
        let pal = p.pal;
        if active || p.is_hovered(&action) {
            let fill = if active {
                pal.accent_soft
            } else {
                pal.surface_hover
            };
            p.quad(r(1.0, y + 1.0, w - 2.0, row_h - 2.0), fill, 8.0);
        }
        if i > 0 {
            p.separator_h(0.0, y, w);
        }
        radio(p, radio_x, y + (row_h - 17.0) / 2.0, active);
        p.monogram(
            r(mono_x, y + (row_h - 30.0) / 2.0, 30.0, 30.0),
            engine.monogram(),
            13.0,
        );
        let label_w = if roomy { desc_w } else { w - text_x - 14.0 };
        strong(p, r(text_x, y + 9.0, label_w, 22.0), engine.label(), 14.0);
        flow_text(
            p,
            (text_x, y + 33.0, desc_w),
            desc,
            TypeScale::CAPTION,
            FontWeight::Regular,
            pal.text_secondary,
            TextAlign::Left,
        );
        let badge = r(
            w - BADGE_W - 14.0,
            if roomy {
                y + (row_h - 24.0) / 2.0
            } else {
                y + 8.0
            },
            BADGE_W,
            24.0,
        );
        let name_end = text_x + safe_text_width(engine.label(), 14.0) + 8.0;
        if engine == SearchEngineId::Google && name_end <= badge.x {
            components::badge(p, badge, "Par défaut", BadgeTone::Info);
        }
        p.hit(r(0.0, y, w, row_h), action);
        y += row_h;
    }
    y
}

fn draw_final_settings(
    p: &mut Painter,
    w: f32,
    input: &RenderInput<'_>,
    state: &OnboardingState,
) -> f32 {
    const BUTTON_W: f32 = 150.0;
    let mut y = heading(
        p,
        w,
        "Derniers réglages",
        "Vous pourrez les modifier à tout moment dans les Paramètres.",
    );
    let settings = &input.browser.settings;
    // Étroit : le bouton passe sous le texte de sa rangée.
    let button_below = w < 460.0;
    let rows = [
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
    .map(|(title, desc, value, action)| {
        let control_w = match value {
            Some(_) => ControlH::SWITCH_W + 16.0,
            None if button_below => 0.0,
            None => BUTTON_W + 16.0,
        };
        let text_w = w - 36.0 - control_w;
        let title_h =
            text_lines(title, text_w, TypeScale::BODY.size) as f32 * TypeScale::BODY.line_height;
        let desc_h = text_lines(desc, text_w, TypeScale::CAPTION.size) as f32
            * TypeScale::CAPTION.line_height;
        let below = if value.is_none() && button_below {
            ControlH::PRIMARY + 12.0
        } else {
            0.0
        };
        let row_h = (title_h + 4.0 + desc_h + 28.0 + below).max(68.0);
        (title, desc, value, action, (text_w, title_h, row_h))
    });
    card(p, r(0.0, y, w, rows.iter().map(|row| row.4 .2).sum()));
    for (i, (title, desc, value, action, (text_w, title_h, row_h))) in rows.into_iter().enumerate()
    {
        let pal = p.pal;
        if i > 0 {
            p.separator_h(0.0, y, w);
        }
        if value.is_some() {
            let fill = if p.is_pressed(&action) {
                Some(pal.state_pressed)
            } else {
                p.is_hovered(&action).then_some(pal.state_hover)
            };
            if let Some(fill) = fill {
                p.quad(r(1.0, y + 1.0, w - 2.0, row_h - 2.0), fill, Radius::MD);
            }
        }
        flow_text(
            p,
            (18.0, y + 14.0, text_w),
            title,
            TypeScale::BODY,
            FontWeight::SemiBold,
            pal.text_primary,
            TextAlign::Left,
        );
        flow_text(
            p,
            (18.0, y + 18.0 + title_h, text_w),
            desc,
            TypeScale::CAPTION,
            FontWeight::Regular,
            pal.text_secondary,
            TextAlign::Left,
        );
        if let Some(value) = value {
            let track = r(
                w - 18.0 - ControlH::SWITCH_W,
                y + (row_h - ControlH::SWITCH_H) * 0.5,
                ControlH::SWITCH_W,
                ControlH::SWITCH_H,
            );
            let switch_t = input.ui.motion.toggle_value(action.anim_tag(), value);
            let state = ControlState::from_ui(input.ui, &action, false, false);
            components::toggle_switch(p, track, switch_t, state, None);
            p.hit(r(0.0, y, w, row_h), action);
        } else {
            let rc = if button_below {
                r(
                    18.0,
                    y + row_h - 14.0 - ControlH::PRIMARY,
                    w - 36.0,
                    ControlH::PRIMARY,
                )
            } else {
                r(
                    w - 18.0 - BUTTON_W,
                    y + (row_h - ControlH::PRIMARY) / 2.0,
                    BUTTON_W,
                    ControlH::PRIMARY,
                )
            };
            button(
                p,
                input.ui,
                rc,
                "Définir par défaut",
                action,
                ButtonVariant::Secondary,
            );
        }
        y += row_h;
    }
    let messages = [
        state.default_browser_status.as_deref(),
        input.ui.toast.as_ref().map(|toast| toast.text.as_str()),
    ];
    for message in messages.into_iter().flatten() {
        y += 11.0;
        y += status_text(p, y, w, message);
    }
    y
}

fn draw_ready(p: &mut Painter, w: f32, input: &RenderInput<'_>, state: &OnboardingState) -> f32 {
    let center = w / 2.0;
    let settings = &input.browser.settings;
    let pal = p.pal;
    mascot(p, center - 48.0, 0.0, 96.0);
    let mut y = 107.0;
    y += title(
        p,
        y,
        w,
        "Tout est prêt",
        &[36.0, 32.0, 24.0],
        TextAlign::Center,
    ) + 6.0;
    y += flow_text(
        p,
        (0.0, y, w),
        "Imagine est configuré à votre goût. Bonne navigation !",
        TypeStyle {
            size: 15.0,
            line_height: 21.0,
        },
        FontWeight::Regular,
        pal.text_secondary,
        TextAlign::Center,
    ) + 28.0;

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
    let cw = if is_narrow(input) { w } else { w - 36.0 };
    let x = (w - cw) / 2.0;
    let style = TypeScale::CHROME;
    let inner_w = cw - 30.0;
    // Une valeur trop longue pour sa ligne passe sous son libellé, entière.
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
    ]
    .map(|(label, detail)| {
        let used = safe_text_width(label, style.size) + 28.0 + safe_text_width(detail, style.size);
        let row_h = if used <= inner_w {
            40.0
        } else {
            let lines = text_lines(detail, inner_w, style.size) as f32;
            (lines + 1.0) * style.line_height + 20.0
        };
        (label, detail, used <= inner_w, row_h)
    });
    card(p, r(x, y, cw, rows.iter().map(|row| row.3).sum()));
    for (i, (label, detail, one_line, row_h)) in rows.into_iter().enumerate() {
        if i > 0 {
            p.separator_h(x, y, cw);
        }
        let label_h = if one_line { row_h } else { style.line_height };
        let label_y = if one_line { y } else { y + 10.0 };
        p.label(
            r(x + 15.0, label_y, inner_w, label_h),
            label,
            style.size,
            pal.text_secondary,
        );
        if one_line {
            if i == 1 {
                let label_w = crate::draw::approx_text_width(detail, style.size);
                p.quad(
                    r(x + cw - 27.0 - label_w, y + 15.5, 9.0, 9.0),
                    pal.accent,
                    4.5,
                );
            }
            let detail_w = safe_text_width(detail, style.size)
                .max(inner_w - 136.0)
                .min(inner_w);
            p.text_ex(
                r(x + cw - 15.0 - detail_w, y, detail_w, row_h),
                detail,
                style.size,
                pal.text_primary,
                FontWeight::SemiBold,
                TextAlign::Right,
            );
        } else {
            flow_text(
                p,
                (x + 15.0, label_y + label_h, inner_w),
                detail,
                style,
                FontWeight::SemiBold,
                pal.text_primary,
                TextAlign::Left,
            );
        }
        y += row_h;
    }

    y += 27.0;
    let button_w = w.min(232.0);
    button(
        p,
        input.ui,
        r(center - button_w / 2.0, y, button_w, ControlH::PRIMARY),
        "Commencer à naviguer",
        UiAction::OnboardingFinish,
        ButtonVariant::Primary,
    );
    y += ControlH::PRIMARY + 12.0;
    let tip = match input.platform {
        PlatformChrome::MacOs => "Astuce : ⌘L place le curseur dans la barre d’adresse.",
        PlatformChrome::Windows => "Astuce : Ctrl+L place le curseur dans la barre d’adresse.",
    };
    y + flow_text(
        p,
        (0.0, y, w),
        input
            .ui
            .toast
            .as_ref()
            .map_or(tip, |toast| toast.text.as_str()),
        TypeScale::CAPTION,
        FontWeight::Regular,
        pal.text_secondary,
        TextAlign::Center,
    )
}

fn onboarding_groups(state: &OnboardingState) -> Vec<Vec<UiAction>> {
    match state.step {
        OnboardingStep::Welcome | OnboardingStep::Ready => Vec::new(),
        OnboardingStep::Import => {
            let sources = OnboardingImportSource::ALL
                .into_iter()
                .map(UiAction::OnboardingSelectImportSource)
                .collect();
            let mut checks = vec![UiAction::OnboardingToggleImportBookmarks];
            if state.selected_source != OnboardingImportSource::BookmarksHtml {
                checks.push(UiAction::OnboardingToggleImportHistory);
            }
            checks.push(UiAction::OnboardingToggleImportPasswords);
            vec![sources, checks]
        }
        OnboardingStep::Personalization => vec![
            vec![
                UiAction::SetTheme(ThemeMode::System),
                UiAction::SetTheme(ThemeMode::Light),
                UiAction::SetTheme(ThemeMode::Dark),
            ],
            AccentColor::ALL
                .into_iter()
                .map(UiAction::SetAccent)
                .collect(),
            vec![
                UiAction::SetLayout(LayoutMode::Compact),
                UiAction::SetLayout(LayoutMode::Horizontal),
                UiAction::SetLayout(LayoutMode::Vertical),
            ],
        ],
        OnboardingStep::SearchEngine => vec![SearchEngineId::ALL
            .into_iter()
            .map(UiAction::SetSearchEngine)
            .collect()],
        OnboardingStep::FinalSettings => vec![vec![
            UiAction::RequestDefaultBrowser,
            UiAction::ToggleRestoreTabs,
            UiAction::ToggleLaunchAtLogin,
            UiAction::ToggleAdblock,
        ]],
    }
}

fn default_group_focus(state: &OnboardingState, browser: &BrowserState) -> Option<UiAction> {
    match state.step {
        OnboardingStep::Welcome | OnboardingStep::Ready => None,
        OnboardingStep::Import => Some(UiAction::OnboardingSelectImportSource(
            state.selected_source,
        )),
        OnboardingStep::Personalization => Some(UiAction::SetTheme(browser.settings.theme)),
        OnboardingStep::SearchEngine => {
            Some(UiAction::SetSearchEngine(browser.settings.search_engine))
        }
        OnboardingStep::FinalSettings => Some(UiAction::RequestDefaultBrowser),
    }
}

/// Focalise `action` et fait défiler l'étape juste assez pour la montrer.
fn move_focus(frame: &FrameOutput, ui: &mut UiState, action: UiAction) -> OnboardingKeyOutcome {
    let target = frame
        .onboarding_focus_targets
        .iter()
        .find(|hb| hb.action == action);
    if let (Some(state), Some(target), Some(viewport)) = (
        ui.onboarding.as_mut(),
        target,
        frame.onboarding_scroll_viewport,
    ) {
        let max = frame.onboarding_max_scroll_y;
        state.scroll_y = reveal_scroll(viewport, target.rect, state.scroll_y.clamp(0.0, max), max);
    }
    ui.focused_action = Some(action);
    ui.keyboard_focus_visible = true;
    OnboardingKeyOutcome::Updated
}

/// Active `action` ; une étape suivante ou précédente s'ouvre par le haut.
fn trigger(ui: &mut UiState, action: UiAction) -> OnboardingKeyOutcome {
    if matches!(
        action,
        UiAction::OnboardingNext | UiAction::OnboardingBack | UiAction::OnboardingSkip
    ) {
        if let Some(state) = ui.onboarding.as_mut() {
            state.scroll_y = 0.0;
        }
    }
    OnboardingKeyOutcome::Trigger(action)
}

/// Pilote l'assistant de bienvenue au clavier : `Tab`/`Maj+Tab` parcourt options et boutons,
/// les flèches naviguent dans un groupe d'options, `Entrée`/`Espace` active et `Échap` quitte.
pub fn handle_onboarding_key(
    frame: &FrameOutput,
    state: &OnboardingState,
    browser: &BrowserState,
    ui: &mut UiState,
    key: OnboardingNavKey,
) -> OnboardingKeyOutcome {
    if key == OnboardingNavKey::Escape {
        return OnboardingKeyOutcome::Dismiss;
    }
    let targets: Vec<HitBox> = frame
        .keyboard_targets(ui)
        .into_iter()
        .filter(|hb| {
            !matches!(
                hb.action,
                UiAction::WindowMinimize | UiAction::WindowMaximize | UiAction::WindowClose
            )
        })
        .collect();
    if targets.is_empty() {
        return OnboardingKeyOutcome::Ignored;
    }
    match key {
        OnboardingNavKey::Tab | OnboardingNavKey::BackTab => {
            let count = targets.len();
            let current = ui
                .focused_action
                .as_ref()
                .and_then(|cur| targets.iter().position(|hb| &hb.action == cur));
            let next = match (key, current) {
                (OnboardingNavKey::Tab, Some(i)) => (i + 1) % count,
                (OnboardingNavKey::Tab, None) => 0,
                (OnboardingNavKey::BackTab, Some(i)) => (i + count - 1) % count,
                (OnboardingNavKey::BackTab, None) => count - 1,
                _ => unreachable!(),
            };
            move_focus(frame, ui, targets[next].action.clone())
        }
        OnboardingNavKey::Left
        | OnboardingNavKey::Right
        | OnboardingNavKey::Up
        | OnboardingNavKey::Down => {
            let groups = onboarding_groups(state);
            if groups.is_empty() {
                return OnboardingKeyOutcome::Ignored;
            }
            let current = ui.focused_action.as_ref();
            if let Some((gi, group, idx)) = groups.iter().enumerate().find_map(|(gi, g)| {
                current
                    .and_then(|cur| g.iter().position(|a| a == cur))
                    .map(|idx| (gi, g, idx))
            }) {
                let len = group.len();
                // Les sources d'import forment une grille 2×2, ou une colonne si c'est étroit.
                let row_of = |action: &UiAction| {
                    targets
                        .iter()
                        .find(|hb| &hb.action == action)
                        .map(|hb| hb.rect.y)
                };
                let two_by_two = state.step == OnboardingStep::Import
                    && gi == 0
                    && len == 4
                    && row_of(&group[0]) == row_of(&group[1]);
                let next_idx = if two_by_two {
                    match key {
                        OnboardingNavKey::Left => (idx + len - 1) % len,
                        OnboardingNavKey::Right => (idx + 1) % len,
                        OnboardingNavKey::Up | OnboardingNavKey::Down => idx ^ 2,
                        _ => unreachable!(),
                    }
                } else {
                    match key {
                        OnboardingNavKey::Left | OnboardingNavKey::Up => (idx + len - 1) % len,
                        OnboardingNavKey::Right | OnboardingNavKey::Down => (idx + 1) % len,
                        _ => unreachable!(),
                    }
                };
                return move_focus(frame, ui, group[next_idx].clone());
            }
            if let Some(first) = default_group_focus(state, browser) {
                return move_focus(frame, ui, first);
            }
            OnboardingKeyOutcome::Ignored
        }
        OnboardingNavKey::Enter | OnboardingNavKey::Space => {
            if let Some(action) = ui
                .focused_action
                .as_ref()
                .filter(|a| targets.iter().any(|hb| &hb.action == *a))
                .cloned()
            {
                return trigger(ui, action);
            }
            if key == OnboardingNavKey::Enter {
                return trigger(ui, state.step.primary_action());
            }
            OnboardingKeyOutcome::Ignored
        }
        OnboardingNavKey::Escape => unreachable!(),
    }
}

#[cfg(test)]
mod mission_c_tests {
    use imagine_core::{
        AccentColor, BrowserState, LayoutMode, MemoryPressure, ResolvedTheme, SearchEngineId,
        ThemeMode,
    };
    use imagine_platform::MemorySnapshot;

    use super::{
        handle_onboarding_key, OnboardingImportSource, OnboardingKeyOutcome, OnboardingNavKey,
        OnboardingState, OnboardingStep,
    };
    use crate::layout::{build_frame, reveal_scroll, FrameOutput, PageData, RenderInput};
    use crate::state::{HitBox, PlatformChrome, UiAction, UiState};
    use crate::tokens::{ControlH, TypeScale};

    #[test]
    fn onboarding_all_steps_stay_in_the_window_and_clickable_from_480x400_to_1280x800() {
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
                let f = frame_at(&b, &ui, platform, w, h);
                for text in &f.main_list.texts {
                    let [cx, cy, cw, ch] = text.clip_rect.unwrap_or([0.0, 0.0, w, h]);
                    assert!(
                        text.x >= -0.01 && text.x + text.max_width <= w + 0.01,
                        "{step:?} {platform:?} {w}x{h}: débordement X pour {}",
                        text.text
                    );
                    assert!(
                        text.y.max(cy) >= -0.01
                            && (text.y + text.max_height).min(cy + ch) <= h + 0.01
                            && cx >= -0.01
                            && cx + cw <= w + 0.01,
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
                    assert_reachable(&b, &ui, platform, (w, h), action);
                }
            }
        }
    }

    /// Construit l'image de l'assistant dans une fenêtre `w`×`h`.
    fn frame_at(
        b: &BrowserState,
        ui: &UiState,
        platform: PlatformChrome,
        w: f32,
        h: f32,
    ) -> FrameOutput {
        build_frame(&RenderInput {
            browser: b,
            ui,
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
        })
    }

    /// Vérifie que `action` répond au clic en son centre, après défilement si nécessaire.
    fn assert_reachable(
        b: &BrowserState,
        ui: &UiState,
        platform: PlatformChrome,
        (w, h): (f32, f32),
        action: &UiAction,
    ) {
        let ctx = format!("{action:?} {platform:?} {w}x{h}");
        let mut ui = ui.clone();
        let mut f = frame_at(b, &ui, platform, w, h);
        if let Some(target) = f
            .onboarding_focus_targets
            .iter()
            .find(|hb| &hb.action == action)
        {
            let state = ui.onboarding.as_mut().unwrap();
            state.scroll_y = reveal_scroll(
                f.onboarding_scroll_viewport.unwrap(),
                target.rect,
                state.scroll_y.clamp(0.0, f.onboarding_max_scroll_y),
                f.onboarding_max_scroll_y,
            );
            f = frame_at(b, &ui, platform, w, h);
        }
        let hit = f
            .hit_boxes
            .iter()
            .find(|hb| &hb.action == action)
            .unwrap_or_else(|| panic!("{ctx} : absent"));
        assert!(
            hit.rect.x >= -0.01 && hit.rect.x + hit.rect.width <= w + 0.01,
            "{ctx}"
        );
        assert!(
            hit.rect.y >= -0.01 && hit.rect.y + hit.rect.height <= h + 0.01,
            "{ctx}"
        );
        let cx = hit.rect.x + hit.rect.width * 0.5;
        let cy = hit.rect.y + hit.rect.height * 0.5;
        assert_eq!(f.hit_test_main(cx, cy).as_ref(), Some(action), "{ctx}");
    }

    const STEPS: [OnboardingStep; 6] = [
        OnboardingStep::Welcome,
        OnboardingStep::Import,
        OnboardingStep::Personalization,
        OnboardingStep::SearchEngine,
        OnboardingStep::FinalSettings,
        OnboardingStep::Ready,
    ];

    /// État le plus bavard d'une étape : messages d'import, de navigateur et bilan présents.
    fn verbose_state(step: OnboardingStep) -> OnboardingState {
        OnboardingState {
            step,
            import_status: Some(
                "Import impossible : fermez Google Chrome, puis relancez l’import de vos données."
                    .into(),
            ),
            import_summary: Some(
                "Google Chrome · 1 204 favoris, 38 512 entrées d’historique".into(),
            ),
            default_browser_status: Some(
                "Confirmez le choix d’Imagine dans la fenêtre ouverte par votre système.".into(),
            ),
            ..OnboardingState::default()
        }
    }

    #[test]
    fn onboarding_keeps_text_and_buttons_full_size_at_critical_sizes() {
        const SIZES: [(f32, f32); 8] = [
            (240.0, 400.0),
            (320.0, 640.0),
            (480.0, 720.0),
            (639.0, 480.0),
            (720.0, 720.0),
            (1024.0, 640.0),
            (1280.0, 820.0),
            (1920.0, 1080.0),
        ];
        let b = BrowserState::new_with_defaults(0);
        for step in STEPS {
            for state in [
                OnboardingState {
                    step,
                    ..OnboardingState::default()
                },
                verbose_state(step),
            ] {
                let mut ui = UiState {
                    onboarding: Some(state),
                    ..UiState::default()
                };
                for (platform, (w, h)) in [PlatformChrome::MacOs, PlatformChrome::Windows]
                    .into_iter()
                    .flat_map(|pl| SIZES.into_iter().map(move |s| (pl, s)))
                {
                    let ctx = format!("{step:?} {platform:?} {w}x{h}");
                    ui.onboarding.as_mut().unwrap().scroll_y = 0.0;
                    let f = frame_at(&b, &ui, platform, w, h);
                    let view = f.onboarding_scroll_viewport.expect("viewport");
                    let max = f.onboarding_max_scroll_y;
                    let bottom = view.y + view.height;

                    for text in &f.main_list.texts {
                        assert!(
                            text.size >= TypeScale::CAPTION.size,
                            "{ctx} : {} px pour {}",
                            text.size,
                            text.text
                        );
                        assert!(
                            text.x >= 0.0 && text.x + text.max_width <= w + 0.01,
                            "{ctx} : {} déborde",
                            text.text
                        );
                        assert!(
                            !text.single_line
                                || super::safe_text_width(&text.text, text.size)
                                    <= text.max_width + 1.0,
                            "{ctx} : « {} » comprimé dans {} px",
                            text.text,
                            text.max_width
                        );
                        // Sans réduire l'estimation : sinon le dernier mot d'un titre disparaît.
                        let lines =
                            crate::dialog::wrap_text(&text.text, text.max_width, text.size).len();
                        assert!(
                            text.single_line
                                || lines as f32 * text.line_height <= text.max_height + 0.5,
                            "{ctx} : « {} » rogné ({lines} lignes dans {} px)",
                            text.text,
                            text.max_height
                        );
                    }

                    // Les cibles gardent leur taille et ne se recouvrent pas, même hors écran.
                    let targets = f.keyboard_targets(&ui);
                    assert!(targets.iter().any(|hb| hb.action == step.primary_action()));
                    for (i, target) in targets.iter().enumerate() {
                        let rc = target.rect;
                        let action = &target.action;
                        let min_h = if matches!(
                            action,
                            UiAction::OnboardingNext
                                | UiAction::OnboardingBack
                                | UiAction::OnboardingSkip
                                | UiAction::OnboardingRunImport
                                | UiAction::OnboardingFinish
                                | UiAction::RequestDefaultBrowser
                        ) {
                            ControlH::PRIMARY
                        } else {
                            ControlH::STANDARD
                        };
                        assert!(rc.height >= min_h, "{ctx} : {action:?} {rc:?}");
                        assert!(rc.width >= ControlH::STANDARD, "{ctx} : {action:?} {rc:?}");
                        assert!(
                            rc.x >= 0.0 && rc.x + rc.width <= w + 0.01,
                            "{ctx} : {action:?} {rc:?}"
                        );
                        for other in &targets[i + 1..] {
                            // Le contenu hors écran passe sous l'en-tête et le pied fixes.
                            let scrolls = |hb: &HitBox| {
                                f.onboarding_focus_targets
                                    .iter()
                                    .any(|t| t.action == hb.action)
                            };
                            if scrolls(target) != scrolls(other) {
                                continue;
                            }
                            let common = crate::pages::page_intersection(rc, other.rect);
                            assert!(
                                common.width <= 0.01 || common.height <= 0.01,
                                "{ctx} : {action:?} recouvre {:?}",
                                other.action
                            );
                        }
                    }

                    // Les zones de clic du contenu s'arrêtent au bord du viewport.
                    for hit in f.hit_boxes.iter().filter(|hb| {
                        f.onboarding_focus_targets
                            .iter()
                            .any(|t| t.action == hb.action)
                    }) {
                        assert!(
                            hit.rect.y >= view.y - 0.01
                                && hit.rect.y + hit.rect.height <= bottom + 0.01,
                            "{ctx} : {:?} {:?}",
                            hit.action,
                            hit.rect
                        );
                    }

                    // Le défilement existe si et seulement si une partie du contenu dépasse, et sa
                    // borne amène le bas du contenu à l'écran, avec sa marge.
                    let lowest = |f: &FrameOutput| {
                        f.onboarding_focus_targets
                            .iter()
                            .map(|hb| hb.rect.y + hb.rect.height)
                            .chain(
                                f.main_list
                                    .texts
                                    .iter()
                                    .filter(|t| t.y < bottom && t.y >= view.y)
                                    .map(|t| t.y + t.max_height),
                            )
                            .fold(0.0_f32, f32::max)
                    };
                    if max == 0.0 {
                        assert!(lowest(&f) <= bottom + 0.01, "{ctx} : contenu coupé");
                    }
                    ui.onboarding.as_mut().unwrap().scroll_y = max;
                    let end = frame_at(&b, &ui, platform, w, h);
                    assert!(lowest(&end) <= bottom + 0.01, "{ctx} : bas inaccessible");
                    if max > 0.0 {
                        assert!(
                            (lowest(&end) - (bottom - super::BODY_PAD)).abs() < 1.0,
                            "{ctx} : borne {max} trop grande, bas à {} pour {bottom}",
                            lowest(&end)
                        );
                    }
                    ui.onboarding.as_mut().unwrap().scroll_y = max + 5_000.0;
                    let beyond = frame_at(&b, &ui, platform, w, h);
                    assert_eq!(
                        beyond.main_list.texts, end.main_list.texts,
                        "{ctx} : défilement non borné"
                    );

                    for target in &targets {
                        if !matches!(
                            target.action,
                            UiAction::WindowMinimize
                                | UiAction::WindowMaximize
                                | UiAction::WindowClose
                        ) {
                            assert_reachable(&b, &ui, platform, (w, h), &target.action);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn onboarding_scrolls_only_when_the_step_overflows() {
        let b = BrowserState::new_with_defaults(0);
        let max_at = |step, platform, w, h| {
            let ui = UiState {
                onboarding: Some(OnboardingState {
                    step,
                    ..OnboardingState::default()
                }),
                ..UiState::default()
            };
            frame_at(&b, &ui, platform, w, h).onboarding_max_scroll_y
        };
        for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
            for step in [
                OnboardingStep::Import,
                OnboardingStep::Personalization,
                OnboardingStep::FinalSettings,
            ] {
                assert!(
                    max_at(step, platform, 320.0, 640.0) > 0.0,
                    "{step:?} {platform:?}"
                );
            }
            for step in STEPS {
                for (w, h) in [(1024.0, 640.0), (1280.0, 820.0), (1920.0, 1080.0)] {
                    assert_eq!(
                        max_at(step, platform, w, h),
                        0.0,
                        "{step:?} {platform:?} {w}x{h}"
                    );
                }
                // Plus la fenêtre est basse, plus la borne grandit, d'autant de pixels.
                let (short, shorter) = (
                    max_at(step, platform, 1024.0, 400.0),
                    max_at(step, platform, 1024.0, 380.0),
                );
                assert!(shorter >= short, "{step:?} {platform:?}");
            }
        }
    }

    #[test]
    fn onboarding_keyboard_reveals_off_screen_targets_and_resets_on_step_change() {
        let b = BrowserState::new_with_defaults(0);
        for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
            for step in STEPS {
                let mut ui = UiState {
                    onboarding: Some(verbose_state(step)),
                    ..UiState::default()
                };
                let mut f = frame_at(&b, &ui, platform, 320.0, 480.0);
                let count = f
                    .keyboard_targets(&ui)
                    .iter()
                    .filter(|hb| {
                        !matches!(
                            hb.action,
                            UiAction::WindowMinimize
                                | UiAction::WindowMaximize
                                | UiAction::WindowClose
                        )
                    })
                    .count();
                let mut visited = Vec::new();
                for key in [OnboardingNavKey::Tab, OnboardingNavKey::BackTab] {
                    for _ in 0..count {
                        let state = ui.onboarding.clone().unwrap();
                        assert_eq!(
                            handle_onboarding_key(&f, &state, &b, &mut ui, key),
                            OnboardingKeyOutcome::Updated
                        );
                        f = frame_at(&b, &ui, platform, 320.0, 480.0);
                        let focused = ui.focused_action.clone().unwrap();
                        let full = f
                            .keyboard_targets(&ui)
                            .into_iter()
                            .find(|hb| hb.action == focused)
                            .unwrap();
                        let shown = f
                            .hit_boxes
                            .iter()
                            .find(|hb| hb.action == focused)
                            .unwrap_or_else(|| panic!("{focused:?} hors écran ({step:?})"));
                        assert!(
                            (shown.rect.y - full.rect.y).abs() < 0.01
                                && (shown.rect.height - full.rect.height).abs() < 0.01,
                            "{focused:?} coupé ({step:?}) : {:?} / {:?}",
                            shown.rect,
                            full.rect
                        );
                        if key == OnboardingNavKey::Tab {
                            assert!(!visited.contains(&focused), "{focused:?} répété");
                            visited.push(focused);
                        }
                    }
                }
            }
        }

        // Une colonne : la flèche bas suit l'ordre affiché, et non celui de la grille 2×2.
        let mut ui = UiState {
            onboarding: Some(OnboardingState {
                step: OnboardingStep::Import,
                scroll_y: 40.0,
                ..OnboardingState::default()
            }),
            focused_action: Some(UiAction::OnboardingSelectImportSource(
                OnboardingImportSource::Chrome,
            )),
            ..UiState::default()
        };
        let f = frame_at(&b, &ui, PlatformChrome::MacOs, 320.0, 480.0);
        let state = ui.onboarding.clone().unwrap();
        handle_onboarding_key(&f, &state, &b, &mut ui, OnboardingNavKey::Down);
        assert_eq!(
            ui.focused_action,
            Some(UiAction::OnboardingSelectImportSource(
                OnboardingImportSource::SafariOrEdge
            ))
        );

        ui.onboarding.as_mut().unwrap().scroll_y = 40.0;
        ui.focused_action = Some(UiAction::OnboardingSkip);
        assert_eq!(
            handle_onboarding_key(&f, &state, &b, &mut ui, OnboardingNavKey::Enter),
            OnboardingKeyOutcome::Trigger(UiAction::OnboardingSkip)
        );
        assert_eq!(ui.onboarding.unwrap().scroll_y, 0.0);
    }

    #[test]
    fn onboarding_keyboard_navigation_covers_all_steps_groups_buttons_and_focus_ring() {
        let b = BrowserState::new_with_defaults(0);
        let steps = [
            OnboardingStep::Welcome,
            OnboardingStep::Import,
            OnboardingStep::Personalization,
            OnboardingStep::SearchEngine,
            OnboardingStep::FinalSettings,
            OnboardingStep::Ready,
        ];
        let build_onboarding_frame =
            |ui: &UiState| frame_at(&b, ui, PlatformChrome::current(), 1280.0, 800.0);

        for step in steps {
            let state = OnboardingState {
                step,
                ..OnboardingState::default()
            };
            let mut ui = UiState {
                onboarding: Some(state.clone()),
                ..UiState::default()
            };
            let frame = build_onboarding_frame(&ui);
            let mut expected: Vec<UiAction> = frame
                .focusable_targets(&ui)
                .into_iter()
                .map(|hb| hb.action)
                .filter(|a| {
                    !matches!(
                        a,
                        UiAction::WindowMinimize | UiAction::WindowMaximize | UiAction::WindowClose
                    )
                })
                .collect();
            assert!(
                !expected.is_empty(),
                "cibles focusables manquantes pour {step:?}"
            );
            expected.dedup();

            // Tab parcourt toutes les options et boutons dans l'ordre puis boucle.
            let mut visited = Vec::new();
            for _ in 0..expected.len() {
                assert_eq!(
                    handle_onboarding_key(&frame, &state, &b, &mut ui, OnboardingNavKey::Tab),
                    OnboardingKeyOutcome::Updated
                );
                assert!(ui.keyboard_focus_visible);
                let focused = ui.focused_action.clone().expect("contrôle focusé");
                visited.push(focused.clone());

                // Vérifie que l'anneau de focus unique est dessiné avec Entrée/Espace actifs.
                let ring_frame = build_onboarding_frame(&ui);
                let hit_rc = frame
                    .hit_boxes
                    .iter()
                    .rfind(|hb| hb.action == focused)
                    .unwrap()
                    .rect;
                assert!(
                    ring_frame
                        .main_list
                        .quads
                        .iter()
                        .chain(&ring_frame.main_list.overlay_quads)
                        .any(|q| (q.x - (hit_rc.x - 2.0)).abs() < 0.5
                            && (q.width - (hit_rc.width + 4.0)).abs() < 0.5
                            && q.border_width == 2.0),
                    "focus ring manquant pour {focused:?} à {step:?}"
                );
                assert_eq!(
                    handle_onboarding_key(&frame, &state, &b, &mut ui, OnboardingNavKey::Space),
                    OnboardingKeyOutcome::Trigger(focused.clone())
                );
                assert_eq!(
                    handle_onboarding_key(&frame, &state, &b, &mut ui, OnboardingNavKey::Enter),
                    OnboardingKeyOutcome::Trigger(focused)
                );
            }
            assert_eq!(visited, expected, "ordre Tab incorrect sur {step:?}");

            // BackTab revient en arrière proprement.
            assert_eq!(
                handle_onboarding_key(&frame, &state, &b, &mut ui, OnboardingNavKey::BackTab),
                OnboardingKeyOutcome::Updated
            );
            let expected_prev = if expected.len() >= 2 {
                &expected[expected.len() - 2]
            } else {
                &expected[0]
            };
            assert_eq!(ui.focused_action.as_ref(), Some(expected_prev));

            // Échap quitte proprement.
            assert_eq!(
                handle_onboarding_key(&frame, &state, &b, &mut ui, OnboardingNavKey::Escape),
                OnboardingKeyOutcome::Dismiss
            );
        }

        // Flèches dans les groupes d'options (ex. sources d'import 2x2 et moteurs de recherche).
        let import_state = OnboardingState {
            step: OnboardingStep::Import,
            ..OnboardingState::default()
        };
        let mut import_ui = UiState {
            onboarding: Some(import_state.clone()),
            ..UiState::default()
        };
        let import_frame = build_onboarding_frame(&import_ui);
        assert_eq!(
            handle_onboarding_key(
                &import_frame,
                &import_state,
                &b,
                &mut import_ui,
                OnboardingNavKey::Right
            ),
            OnboardingKeyOutcome::Updated
        );
        let first_focus = import_ui.focused_action.clone().unwrap();
        assert_eq!(
            handle_onboarding_key(
                &import_frame,
                &import_state,
                &b,
                &mut import_ui,
                OnboardingNavKey::Down
            ),
            OnboardingKeyOutcome::Updated
        );
        assert_ne!(import_ui.focused_action.as_ref(), Some(&first_focus));
    }
}
