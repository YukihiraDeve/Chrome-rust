//! Composition d'une frame : chrome (onglets, barre d'outils / sidebar), page, overlay.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use imagine_core::{
    extract_monogram, split_display_url, AccentColor, Bookmark, BookmarkFolder, BrowserState,
    DownloadItem, EngineKind, InternalPage, LayoutMode, Lifecycle, PasswordMeta, PipCorner,
    PipDragMode, ResolvedTheme, SplitDividerKind, SplitEdge, SplitGroup, TabId, TabMeta,
    UpdateStatus, BOOKMARKS_BAR_FOLDER_ID, MAX_CHROME_OPACITY, MIN_CHROME_OPACITY,
    OTHER_BOOKMARKS_FOLDER_ID,
};
use imagine_engine::{ReaderDocument, Rect};
use imagine_gpu::{Color, DrawList, FontWeight, Quad, QuadIcon, TextAlign, TextSpan};
use imagine_platform::MemorySnapshot;
use imagine_search::HistoryEntry;

use crate::draw::{
    approx_text_width, contains, r, safe_text_width, short_host, truncate, Painter, DISABLED_ALPHA,
};
use crate::pages::{accent_button, small_button, text_field, FieldFocus};
use crate::state::{
    BookmarkDragPreview, BookmarkDragSurface, ContextMenuState, HitBox, MainSubmenu,
    PlatformChrome, ToastMessage, ToastTone, UiAction, UiState, DEFAULT_PIP_ASPECT,
};
use crate::theme::ThemePalette;
use crate::tokens::{Radius, TypeScale};
use crate::{components, customize, dialog, menu, omnibox, pages, split_ui};

pub const TAB_BAR_H: f32 = 38.0;
pub const TOOLBAR_H: f32 = 44.0;
pub const BOOKMARKS_BAR_H: f32 = 32.0;
pub const SIDEBAR_W: f32 = 240.0;
pub const MAC_TRAFFIC_LIGHTS_W: f32 = 88.0;
pub const COMPACT_TOP_SAFE_H: f32 = 56.0;
pub const COMPACT_TOP_EDGE_TRIGGER_H: f32 = 6.0;
pub const SPLIT_PANE_HEADER_H: f32 = 48.0;
pub const SPLIT_PANE_PAD: f32 = 6.0;
const WIN_BTN_H: f32 = 46.0;
const WIN_BTN_V: f32 = 38.0;
const PROGRESS_H: f32 = 2.5;
const DOTS_W: f32 = 30.0;
const READER_W: f32 = 72.0;
const ZOOM_W: f32 = 54.0;
const PIP_SPACE: f32 = 32.0;
const UPDATE_W: f32 = 116.0;
const UPDATE_H: f32 = 28.0;
const UPDATE_GAP: f32 = 8.0;
const PIP_DRAG_MARGIN: f32 = 8.0;
const PIP_MIN_SIDE: f32 = 110.0;

/// Données de pages et d'état de la page active fournies par l'application.
#[derive(Debug, Default, Clone, Copy)]
pub struct PageData<'a> {
    pub active_bookmarked: bool,
    pub matching_passwords: &'a [PasswordMeta],
    pub history: &'a [HistoryEntry],
    pub bookmarks: &'a [Bookmark],
    pub bookmark_folders: &'a [BookmarkFolder],
    pub passwords: &'a [PasswordMeta],
    pub downloads: &'a [DownloadItem],
    pub detected_browsers: &'a [imagine_core::DetectedBrowser],
    pub last_import_report: Option<&'a imagine_core::ImportReport>,
    pub imported_cookies_count: usize,
    pub os_vault_name: &'a str,
}

pub struct RenderInput<'a> {
    pub browser: &'a BrowserState,
    pub ui: &'a UiState,
    pub theme: ResolvedTheme,
    /// La surface et le fond natif permettent de rendre la chrome translucide.
    pub chrome_translucent_effective: bool,
    pub platform: PlatformChrome,
    pub memory: MemorySnapshot,
    pub reader_doc: Option<&'a ReaderDocument>,
    pub pane_reader_docs: &'a [(TabId, &'a ReaderDocument)],
    pub pane_reader_scrolls: &'a [(TabId, f32)],
    pub width: f32,
    pub height: f32,
    /// Gouttière de redimensionnement à laisser autour du contenu.
    pub resize_inset: f32,
    pub inline_overlay: bool,
    /// La fenêtre overlay est opaque (pas de surface transparente) : pas de marge d'ombre.
    pub overlay_opaque: bool,
    /// Place le chrome flottant compact dans `FrameOutput::floating_list` (couche transparente dédiée).
    pub floating_separate_layer: bool,
    /// `true` sur macOS quand `NSGlassEffectView`/`NSVisualEffectView` floute déjà l'arrière-plan.
    pub native_glass_active: bool,
    pub data: PageData<'a>,
}

#[derive(Debug, Clone, Copy)]
pub struct BookmarkDropdownPanel {
    pub folder_id: i64,
    pub rect: Rect,
    pub scroll_limit: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MainMenuScrollPanel {
    pub submenu: Option<MainSubmenu>,
    pub rect: Rect,
    pub scroll_limit: f32,
}

#[derive(Debug, Clone)]
pub struct FrameOutput {
    pub main_list: DrawList,
    pub overlay_list: Option<DrawList>,
    pub overlay_rect: Option<Rect>,
    /// La fenêtre d'overlay d'un glissement laisse passer les événements du pointeur.
    pub overlay_pointer_passthrough: bool,
    /// Rectangle englobant les panneaux d'overlay, sans marge d'ombre, en coordonnées fenêtre.
    pub overlay_panel_rect: Option<Rect>,
    /// Panneau principal du menu ⋯, en coordonnées fenêtre.
    pub main_menu_rect: Option<Rect>,
    /// Panneaux défilants du menu principal et de son sous-menu ouvert, en coordonnées fenêtre.
    pub main_menu_panels: Vec<MainMenuScrollPanel>,
    /// Rectangles et rayons des panneaux, en coordonnées fenêtre en mode inline
    /// ou dans le repère local de la fenêtre d’overlay séparée.
    pub overlay_panels: Vec<(Rect, f32)>,
    pub bookmark_dropdown_panels: Vec<BookmarkDropdownPanel>,
    pub password_picker_scroll: Option<(Rect, f32)>,
    /// Géométrie au repos, indépendante des décalages d’animation.
    pub bookmark_bar_rects: Vec<(i64, Rect)>,
    pub bookmark_bar_folder_rects: Vec<(i64, Rect)>,
    pub manager_bookmark_rects: Vec<(i64, Rect)>,
    pub manager_folder_rects: Vec<(i64, Rect)>,
    pub bookmark_bar_drop_rect: Rect,
    pub manager_bookmark_drop_rect: Rect,
    pub content_rect: Rect,
    /// Zone de contenu avant toute réduction pour un aperçu de dépôt opaque.
    pub tab_drop_content: Rect,
    /// Bas de la rangée horizontale, indépendamment de l'animation compacte.
    pub tab_row_bottom: f32,
    pub split_active: bool,
    pub pane_rects: Vec<(TabId, Rect)>,
    pub pane_webview_rects: Vec<(TabId, Rect)>,
    pub splitter_rects: Vec<(usize, SplitDividerKind, Rect)>,
    pub split_button_rect: Option<Rect>,
    pub pane_dots_rects: Vec<(TabId, Rect)>,
    pub pane_url_rects: Vec<(TabId, Rect)>,
    /// Zone dockée qui reçoit le défilement du panneau Personnaliser.
    pub customize_panel_rect: Option<Rect>,
    /// Pistes visibles des sliders d'intensité de transparence (Personnaliser et Paramètres).
    pub opacity_slider_rects: Vec<Rect>,
    /// Zone de dépôt des onglets, hors des contrôles de fenêtre.
    pub tab_bar_rect: Rect,
    /// Rectangles des onglets visibles, dans l'ordre de la liste.
    pub tab_rects: Vec<(TabId, Rect)>,
    pub hit_boxes: Vec<HitBox>,
    pub overlay_hit_boxes: Vec<HitBox>,
    /// Borne exacte du défilement de la vue active, `(contenu - viewport).max(0.0)`. Le décalage
    /// associé est `ui.page_scroll_y` pour les pages internes, `ui.reader_scroll_y` en Mode
    /// Lecture. Sans page défilable à l'écran, ces trois champs reprennent ceux de Personnaliser.
    pub page_max_scroll_y: f32,
    /// Zone de la fenêtre où défile le contenu de la vue active, hors en-têtes fixes.
    pub page_scroll_viewport: Option<Rect>,
    /// Cibles focusables du contenu défilant, y compris hors écran : rectangles non découpés, au
    /// défilement courant, en ordre de lecture. Les commandes fixes (en-tête, recherche) n'y sont
    /// pas. Vide tant qu'une modale ou un menu confine le focus.
    pub page_focus_targets: Vec<HitBox>,
    /// Même contrat pour le panneau Personnaliser, qui défile avec `ui.customize_scroll_y`.
    pub customize_max_scroll_y: f32,
    pub customize_scroll_viewport: Option<Rect>,
    pub customize_focus_targets: Vec<HitBox>,
    /// Même contrat pour le premier lancement, qui défile avec `OnboardingState::scroll_y`.
    pub onboarding_max_scroll_y: f32,
    pub onboarding_scroll_viewport: Option<Rect>,
    pub onboarding_focus_targets: Vec<HitBox>,
    /// Couche flottante transparente dédiée au chrome compact (lorsque `floating_separate_layer` est actif).
    pub floating_list: Option<DrawList>,
    pub floating_hit_boxes: Vec<HitBox>,
    /// Régions interactives `(rect, radius)` de la couche flottante (`hitTest:` macOS / `SetWindowRgn` Windows).
    pub floating_hit_regions: Vec<(Rect, f32)>,
    /// Régions verre/flou natif `(rect, radius)` de la couche flottante.
    pub floating_backdrop_regions: Vec<(Rect, f32)>,
    pub compact_active: bool,
    /// Rangée d'onglets affichée (Compact, ou Classique à onglets masqués) : pilote les feux macOS.
    pub compact_tabs_visible: bool,
    /// En Classique avec masquage automatique, la barre d’outils suit le bas des onglets.
    pub classic_tabs_autohide: bool,
    /// Zones où le pointeur maintient les onglets visibles en mode Compact ou Classique.
    pub compact_hover_keep_rects: Vec<Rect>,
    /// Rectangle courant de la pilule URL ou de la pastille réduite.
    pub compact_pill_rect: Rect,
    inline_menu_backdrop: Option<(Rect, usize, UiAction)>,
    pub(crate) modal_hit_start: Option<usize>,
}

fn hit_in(boxes: &[HitBox], x: f32, y: f32) -> Option<UiAction> {
    boxes
        .iter()
        .rev()
        .find(|h| contains(&h.rect, x, y))
        .map(|h| h.action.clone())
}

impl FrameOutput {
    /// Action située sous `(x, y)` (coordonnées fenêtre) ; le dernier dessiné gagne.
    pub fn hit_test_main(&self, x: f32, y: f32) -> Option<UiAction> {
        if let Some((_, start, dismiss)) = self
            .inline_menu_backdrop
            .as_ref()
            .filter(|(rect, _, _)| contains(rect, x, y))
        {
            return hit_in(&self.hit_boxes[*start..], x, y).or_else(|| Some(dismiss.clone()));
        }
        hit_in(&self.hit_boxes, x, y)
    }

    /// Action sous `(local_x, local_y)` (coordonnées locales à `overlay_rect`).
    pub fn hit_test_overlay(&self, local_x: f32, local_y: f32) -> Option<UiAction> {
        hit_in(&self.overlay_hit_boxes, local_x, local_y)
    }

    /// Action sous `(x, y)` dans la couche flottante compacte (coordonnées fenêtre).
    pub fn hit_test_floating(&self, x: f32, y: f32) -> Option<UiAction> {
        hit_in(&self.floating_hit_boxes, x, y)
    }

    /// Cibles interactives focusables au clavier, confinées au panneau actif et triées en ordre
    /// de lecture (haut → bas, gauche → droite), hors fonds/scrims et non-contrôles.
    ///
    /// Ces cibles sont découpées à l'écran ; [`Self::keyboard_targets`] y ajoute le contenu défilé.
    pub fn focusable_targets(&self, ui: &UiState) -> Vec<HitBox> {
        let raw: Vec<&HitBox> = if overlay_confines_focus(ui) {
            if !self.overlay_hit_boxes.is_empty() {
                self.overlay_hit_boxes.iter().collect()
            } else if let Some((_, start, _)) = self.inline_menu_backdrop.as_ref() {
                self.hit_boxes[*start..].iter().collect()
            } else {
                Vec::new()
            }
        } else if let Some(start) = self.modal_hit_start {
            self.hit_boxes[start..].iter().collect()
        } else {
            self.floating_hit_boxes
                .iter()
                .chain(&self.hit_boxes)
                .collect()
        };

        focus_order(raw.into_iter().cloned())
    }

    /// Ordre de tabulation complet : [`Self::focusable_targets`], où les cibles visibles de chaque
    /// zone défilante sont remplacées par toutes les siennes. Leurs rectangles ne sont pas
    /// découpés : [`reveal_scroll`] donne le défilement qui amène une cible hors écran dans la vue.
    pub fn keyboard_targets(&self, ui: &UiState) -> Vec<HitBox> {
        let mut targets = self.focusable_targets(ui);
        for (region, viewport) in [
            (&self.page_focus_targets, self.page_scroll_viewport),
            (
                &self.customize_focus_targets,
                self.customize_scroll_viewport,
            ),
            (
                &self.onboarding_focus_targets,
                self.onboarding_scroll_viewport,
            ),
        ] {
            let Some(viewport) = viewport.filter(|_| !region.is_empty()) else {
                continue;
            };
            let is_member = |hb: &HitBox| region.iter().any(|t| t.action == hb.action);
            // Une commande fixe (navigation latérale) peut partager l'action d'une ligne.
            let at = targets
                .iter()
                .position(|hb| {
                    let (x, y) = (
                        hb.rect.x + hb.rect.width / 2.0,
                        hb.rect.y + hb.rect.height / 2.0,
                    );
                    contains(&viewport, x, y) && is_member(hb)
                })
                .unwrap_or(targets.len());
            let at = targets[..at].iter().filter(|hb| !is_member(hb)).count();
            targets.retain(|hb| !is_member(hb));
            targets.splice(at..at, region.iter().cloned());
        }
        targets
    }

    /// Décrit la zone défilante de la page active (voir `page_max_scroll_y`).
    pub(crate) fn record_page_scroll(
        &mut self,
        viewport: Rect,
        content_h: f32,
        targets: impl IntoIterator<Item = HitBox>,
    ) {
        self.page_max_scroll_y = (content_h - viewport.height).max(0.0);
        self.page_scroll_viewport = Some(viewport);
        self.page_focus_targets = focus_order(targets);
    }
}

/// Décalage de défilement qui amène `target` (non découpé, au défilement `scroll`) dans `viewport`,
/// avec une petite marge. Une cible déjà visible ne fait rien défiler ; une cible plus haute que la
/// zone est alignée sur son bord supérieur.
pub fn reveal_scroll(viewport: Rect, target: Rect, scroll: f32, max_scroll: f32) -> f32 {
    let margin = 8.0_f32.min((viewport.height - target.height).max(0.0) / 2.0);
    let above = target.y - margin - viewport.y;
    let below = target.y + target.height + margin - viewport.y - viewport.height;
    let delta = if above < 0.0 || target.height > viewport.height {
        above
    } else {
        below.max(0.0)
    };
    (scroll + delta).clamp(0.0, max_scroll.max(0.0))
}

/// Menus et bulles qui confinent le focus à leur panneau.
fn overlay_confines_focus(ui: &UiState) -> bool {
    ui.split_popover_open
        || ui.split_pane_menu.is_some()
        || ui.bookmark_popover.is_some()
        || ui.password_picker_open
        || ui.open_bookmark_folder.is_some()
}

/// Cibles focusables non vides, une par action (la dernière dessinée gagne), en ordre de lecture.
pub(crate) fn focus_order(hits: impl IntoIterator<Item = HitBox>) -> Vec<HitBox> {
    let mut slots: Vec<Option<HitBox>> = Vec::new();
    let mut by_tag: HashMap<u64, Vec<usize>> = HashMap::new();
    for hb in hits {
        if !hb.action.is_focusable() || hb.rect.width <= 0.0 || hb.rect.height <= 0.0 {
            continue;
        }
        let same_tag = by_tag.entry(hb.action.anim_tag()).or_default();
        same_tag.retain(|&i| {
            let duplicate = slots[i].as_ref().is_some_and(|old| old.action == hb.action);
            if duplicate {
                slots[i] = None;
            }
            !duplicate
        });
        same_tag.push(slots.len());
        slots.push(Some(hb));
    }
    let mut targets: Vec<HitBox> = slots.into_iter().flatten().collect();
    sort_reading_order(&mut targets);
    targets
}

fn sort_reading_order(boxes: &mut [HitBox]) {
    if boxes.len() <= 1 {
        return;
    }
    let cy = |rc: &Rect| rc.y + rc.height * 0.5;
    boxes.sort_by(|a, b| {
        cy(&a.rect)
            .total_cmp(&cy(&b.rect))
            .then_with(|| a.rect.x.total_cmp(&b.rect.x))
            .then_with(|| a.rect.y.total_cmp(&b.rect.y))
    });
    // Regroupe les contrôles d'une même rangée visuelle (ex. onglet + bouton ×, ou barre
    // d'outils) malgré de légers écarts de centrage vertical, puis trie gauche → droite.
    let mut start = 0;
    while start < boxes.len() {
        let anchor_cy = cy(&boxes[start].rect);
        let mut end = start + 1;
        while end < boxes.len() && (cy(&boxes[end].rect) - anchor_cy).abs() <= 10.0 {
            end += 1;
        }
        boxes[start..end].sort_by(|a, b| {
            a.rect
                .x
                .total_cmp(&b.rect.x)
                .then_with(|| a.rect.y.total_cmp(&b.rect.y))
                .then_with(|| a.rect.width.total_cmp(&b.rect.width))
        });
        start = end;
    }
}

/// Libellé accessible d'infobulle pour les boutons icônes sans texte visible.
pub fn action_tooltip_label(action: &UiAction) -> Option<&'static str> {
    match action {
        UiAction::GoBack | UiAction::PaneGoBack(_) => Some("Précédent"),
        UiAction::GoForward => Some("Suivant"),
        UiAction::Reload | UiAction::PaneReload(_) => Some("Recharger"),
        UiAction::StopLoading | UiAction::PaneStopLoading(_) => Some("Arrêter le chargement"),
        UiAction::GoHome => Some("Accueil"),
        UiAction::OpenBookmarkPopover | UiAction::ToggleBookmark => Some("Ajouter aux favoris"),
        UiAction::OpenInternalPage(InternalPage::Downloads) => Some("Téléchargements"),
        UiAction::ToggleSplitPopover | UiAction::OpenSplitPopoverFromPane => Some("Vue partagée"),
        UiAction::ToggleReaderMode => Some("Mode Lecture"),
        UiAction::TogglePip | UiAction::ToggleTabPip(_) => Some("Picture-in-Picture"),
        UiAction::ClosePip => Some("Fermer Picture-in-Picture"),
        UiAction::CyclePipCorner => Some("Changer de coin"),
        UiAction::ToggleMenu | UiAction::TogglePaneMenu(_) => Some("Menu"),
        UiAction::NewTab => Some("Nouvel onglet"),
        UiAction::CloseTab(_) | UiAction::CloseSplitPane(_) | UiAction::CloseSplitGroup(_) => {
            Some("Fermer l’onglet")
        }
        UiAction::ToggleCompactTabsPinned | UiAction::TogglePinTab(_) => Some("Épingler"),
        UiAction::ToggleLayout => Some("Changer de disposition"),
        UiAction::WindowMinimize => Some("Réduire"),
        UiAction::WindowMaximize => Some("Agrandir"),
        UiAction::WindowClose => Some("Fermer"),
        UiAction::DragCurrentUrl => Some("Glisser l’adresse"),
        UiAction::ExpandCompactPill => Some("Déplier la barre d’adresse"),
        UiAction::FindPrev => Some("Occurrence précédente"),
        UiAction::FindNext => Some("Occurrence suivante"),
        UiAction::CloseFindInPage => Some("Fermer la recherche"),
        UiAction::CloseCustomize => Some("Fermer Personnaliser"),
        UiAction::DeletePassword(_) => Some("Supprimer le mot de passe"),
        UiAction::DeleteHistoryEntry(_) => Some("Supprimer de l’historique"),
        UiAction::DeleteBookmark(_) => Some("Supprimer le favori"),
        UiAction::OpenBookmarkRowMenu(_) => Some("Actions du favori"),
        UiAction::ToggleMoveBookmarksMenu => Some("Plus d’actions"),
        UiAction::ClearBookmarkSelection => Some("Désélectionner"),
        UiAction::RemoveShortcut(_) => Some("Supprimer le raccourci"),
        _ => None,
    }
}

/// Rectangle de l'incrustation, en coordonnées logiques dans la zone de contenu.
pub fn pip_rect(content: Rect, corner: PipCorner) -> Rect {
    pip_rect_for_aspect(content, corner, DEFAULT_PIP_ASPECT)
}

pub fn normalize_pip_aspect(ratio: f32) -> f32 {
    if !ratio.is_finite() || ratio <= 0.0 {
        DEFAULT_PIP_ASPECT
    } else {
        ratio.clamp(0.45, 3.0)
    }
}

pub fn pip_rect_for_aspect(content: Rect, corner: PipCorner, aspect: f32) -> Rect {
    if content.width < 180.0 || content.height < 110.0 {
        return Rect::default();
    }
    const MARGIN: f32 = 16.0;
    const TARGET_AREA: f32 = 384.0 * 216.0;
    let aspect = normalize_pip_aspect(aspect);
    let available_w = content.width - 2.0 * MARGIN;
    let available_h = content.height - 2.0 * MARGIN;
    let ideal_w = (TARGET_AREA * aspect).sqrt();
    let max_w = 480.0_f32.min(0.45 * available_w);
    let max_h = 360.0_f32.min(0.45 * available_h);
    let width = ideal_w.min(max_w).min(max_h * aspect);
    let height = width / aspect;
    let x = match corner {
        PipCorner::BottomLeft | PipCorner::TopLeft => content.x + MARGIN,
        PipCorner::BottomRight | PipCorner::TopRight => content.x + content.width - MARGIN - width,
    };
    let y = match corner {
        PipCorner::TopLeft | PipCorner::TopRight => content.y + MARGIN,
        PipCorner::BottomLeft | PipCorner::BottomRight => {
            content.y + content.height - MARGIN - height
        }
    };
    r(x, y, width, height)
}

fn pip_drag_area(content: Rect) -> Option<Rect> {
    (content.width >= 180.0 && content.height >= 110.0).then(|| {
        r(
            content.x + PIP_DRAG_MARGIN,
            content.y + PIP_DRAG_MARGIN,
            content.width - 2.0 * PIP_DRAG_MARGIN,
            content.height - 2.0 * PIP_DRAG_MARGIN,
        )
    })
}

fn pip_max_width(content: Rect, aspect: f32) -> f32 {
    (0.75 * content.width).min(0.75 * content.height * aspect)
}

fn clamp_pip_position(rect: Rect, area: Rect) -> Rect {
    r(
        clamp_safe(rect.x, area.x, area.x + (area.width - rect.width).max(0.0)),
        clamp_safe(
            rect.y,
            area.y,
            area.y + (area.height - rect.height).max(0.0),
        ),
        rect.width,
        rect.height,
    )
}

/// Adapte la géométrie personnalisée à la zone de contenu et au format vidéo.
pub fn resolve_pip_rect(
    content: Rect,
    corner: PipCorner,
    custom: Option<Rect>,
    aspect: f32,
) -> Rect {
    let Some(rect) = custom else {
        return pip_rect_for_aspect(content, corner, aspect);
    };
    let Some(area) = pip_drag_area(content) else {
        return Rect::default();
    };
    let aspect = normalize_pip_aspect(aspect);
    let ideal_w = if (rect.width / rect.height - aspect).abs() <= 0.01 {
        rect.width
    } else {
        (rect.width * rect.height * aspect).max(0.0).sqrt()
    };
    let max_width = pip_max_width(content, aspect);
    let min_width = 140.0_f32.max(PIP_MIN_SIDE * aspect).min(max_width);
    let width = clamp_safe(ideal_w, min_width, max_width);
    clamp_pip_position(r(rect.x, rect.y, width, width / aspect), area)
}

/// Applique le delta total d'un geste à son rectangle de départ, en points logiques.
pub fn apply_pip_drag(
    start: Rect,
    mode: PipDragMode,
    dx: f32,
    dy: f32,
    content: Rect,
    aspect: f32,
) -> Rect {
    let Some(area) = pip_drag_area(content) else {
        return Rect::default();
    };
    let aspect = normalize_pip_aspect(aspect);
    let start = if start.width > area.width || start.height > area.height {
        let width = area.width.min(area.height * aspect);
        r(start.x, start.y, width, width / aspect)
    } else {
        start
    };
    if mode == PipDragMode::Move {
        let moved = r(start.x + dx, start.y + dy, start.width, start.height);
        return clamp_pip_position(moved, area);
    }

    let (horizontal, vertical, width_delta) = pip_resize_delta(mode, dx, dy, aspect);
    let start = clamp_pip_position(start, area);
    let (anchor_x, width_limit) =
        pip_resize_anchor(start.x, start.width, area.x, area.width, horizontal);
    let (anchor_y, height_limit) =
        pip_resize_anchor(start.y, start.height, area.y, area.height, vertical);
    let max_width = pip_max_width(content, aspect)
        .min(width_limit)
        .min(height_limit * aspect);
    let min_width = 160.0_f32.max(PIP_MIN_SIDE * aspect).min(max_width);
    let width = clamp_safe(start.width + width_delta, min_width, max_width);
    let height = width / aspect;
    let x = anchor_x - width * f32::from(1 - horizontal) * 0.5;
    let y = anchor_y - height * f32::from(1 - vertical) * 0.5;
    clamp_pip_position(r(x, y, width, height), area)
}

fn pip_resize_delta(mode: PipDragMode, dx: f32, dy: f32, aspect: f32) -> (i8, i8, f32) {
    use PipDragMode::*;
    match mode {
        Move => unreachable!(),
        North => (0, -1, -dy * aspect),
        South => (0, 1, dy * aspect),
        East => (1, 0, dx),
        West => (-1, 0, -dx),
        NorthWest => (-1, -1, (-dx - dy * aspect) * 0.5),
        NorthEast => (1, -1, (dx - dy * aspect) * 0.5),
        SouthWest => (-1, 1, (-dx + dy * aspect) * 0.5),
        SouthEast => (1, 1, (dx + dy * aspect) * 0.5),
    }
}

fn detached_pip_max_width(aspect: f32) -> f32 {
    1600.0_f32.min(1200.0 * aspect)
}

/// Dimensions minimales `(min_width, min_height)` en points logiques d'une fenêtre PiP détachée.
pub fn detached_pip_min_size(aspect: f32) -> (f32, f32) {
    let aspect = normalize_pip_aspect(aspect);
    let min_width = 200.0_f32.max(PIP_MIN_SIDE * aspect);
    (min_width, min_width / aspect)
}

/// Convertit le rectangle du PiP intégré en rectangle écran logique initial pour la fenêtre dédiée.
pub fn detached_pip_initial_rect(
    window_inner_pos: (f32, f32),
    inline_rect: Rect,
    aspect: f32,
) -> Rect {
    const TARGET_AREA: f32 = 384.0 * 216.0;
    let aspect = normalize_pip_aspect(aspect);
    let min_w = detached_pip_min_size(aspect).0;
    let max_w = detached_pip_max_width(aspect);
    if inline_rect.width.is_finite()
        && inline_rect.height.is_finite()
        && inline_rect.width > 0.0
        && inline_rect.height > 0.0
    {
        let width = inline_rect.width.clamp(min_w, max_w);
        r(
            window_inner_pos.0 + inline_rect.x,
            window_inner_pos.1 + inline_rect.y,
            width,
            width / aspect,
        )
    } else {
        let width = (TARGET_AREA * aspect).sqrt().clamp(min_w, max_w);
        r(
            window_inner_pos.0 + 48.0,
            window_inner_pos.1 + 48.0,
            width,
            width / aspect,
        )
    }
}

/// Applique un déplacement libre ou un redimensionnement par poignée à une fenêtre PiP détachée.
pub fn apply_detached_pip_drag(
    start: Rect,
    mode: PipDragMode,
    dx: f32,
    dy: f32,
    aspect: f32,
) -> Rect {
    let aspect = normalize_pip_aspect(aspect);
    if mode == PipDragMode::Move {
        return r(start.x + dx, start.y + dy, start.width, start.height);
    }

    let (horizontal, vertical, width_delta) = pip_resize_delta(mode, dx, dy, aspect);
    let anchor_x = start.x + start.width * f32::from(1 - horizontal) * 0.5;
    let anchor_y = start.y + start.height * f32::from(1 - vertical) * 0.5;
    let min_width = detached_pip_min_size(aspect).0;
    let max_width = detached_pip_max_width(aspect);
    let width = clamp_safe(start.width + width_delta, min_width, max_width);
    let height = width / aspect;
    let x = anchor_x - width * f32::from(1 - horizontal) * 0.5;
    let y = anchor_y - height * f32::from(1 - vertical) * 0.5;
    r(x, y, width, height)
}

/// Adapte une fenêtre PiP détachée existante à un nouveau format vidéo en conservant son centre.
pub fn detached_pip_rect_for_aspect(current: Rect, aspect: f32) -> Rect {
    let aspect = normalize_pip_aspect(aspect);
    let cx = current.x + current.width * 0.5;
    let cy = current.y + current.height * 0.5;
    let ideal_w = if current.width > 0.0
        && current.height > 0.0
        && (current.width / current.height - aspect).abs() <= 0.01
    {
        current.width
    } else {
        (current.width.max(0.0) * current.height.max(0.0) * aspect).sqrt()
    };
    let min_width = detached_pip_min_size(aspect).0;
    let max_width = detached_pip_max_width(aspect);
    let width = clamp_safe(ideal_w, min_width, max_width);
    let height = width / aspect;
    r(cx - width * 0.5, cy - height * 0.5, width, height)
}

/// Position fixe et espace disponible dans l'axe du geste.
fn pip_resize_anchor(
    origin: f32,
    size: f32,
    area_origin: f32,
    area_size: f32,
    direction: i8,
) -> (f32, f32) {
    match direction {
        -1 => {
            let far = origin + size;
            (far, far - area_origin)
        }
        1 => (origin, (area_origin + area_size - origin).max(0.0)),
        _ => (origin + size * 0.5, area_size),
    }
}

/// Rectangle de la barre d'adresse en mode Horizontal (centrée entre boutons gauche et contrôles droite).
pub fn address_bar_rect(width: f32, show_reader: bool) -> Rect {
    address_bar_rect_ex(width, TAB_BAR_H, show_reader, false, false, false, 0.0)
}

#[allow(clippy::too_many_arguments)]
fn address_bar_rect_ex(
    width: f32,
    top: f32,
    show_reader: bool,
    show_zoom: bool,
    show_home: bool,
    show_downloads: bool,
    reserved_right: f32,
) -> Rect {
    let right = toolbar_menu_rect(width, top).x
        - reserved_right
        - if show_downloads { 32.0 } else { 0.0 }
        - if show_zoom && width >= 560.0 {
            ZOOM_W + 8.0
        } else {
            0.0
        }
        - if show_reader && width >= 560.0 {
            READER_W + 8.0
        } else {
            0.0
        };
    let end = (right - 8.0).max(0.0);
    let left = (20.0 + (toolbar_nav_count(width) + usize::from(show_home)) as f32 * 32.0).min(end);
    let avail = end - left;
    let w = avail.min(660.0);
    r(
        left + (avail - w) / 2.0,
        top + (TOOLBAR_H - 30.0) / 2.0,
        w,
        30.0,
    )
}

fn toolbar_nav_count(w: f32) -> usize {
    if w >= 400.0 {
        3
    } else if w >= 300.0 {
        2
    } else {
        0
    }
}

fn toolbar_menu_rect(w: f32, top: f32) -> Rect {
    let width = DOTS_W.min(w);
    let margin = 12.0_f32.min((w - width).max(0.0));
    r(w - margin - width, top + 8.0, width, 28.0)
}

/// Placement de la barre d'outils Classique : `top` est son bord haut, `width` la largeur
/// disponible pour ses contrôles (les boutons de fenêtre Windows occupent le reste à droite).
#[derive(Debug, Clone, Copy)]
struct ToolbarFrame {
    top: f32,
    width: f32,
    autohide: bool,
}

/// Vrai quand la disposition Classique masque sa rangée d'onglets : réglage actif, hors Split View
/// (sa rangée porte les contrôles des panneaux), hors accueil et hors plein écran du contenu.
pub fn classic_tabs_autohide_active(browser: &BrowserState, ui: &UiState) -> bool {
    browser.settings.layout == LayoutMode::Horizontal
        && browser.settings.classic_tabs_autohide
        && browser.active_split_group().is_none()
        && ui.onboarding.is_none()
        && !ui.content_fullscreen
}

fn classic_toolbar_frame_for(
    browser: &BrowserState,
    ui: &UiState,
    platform: PlatformChrome,
    w: f32,
) -> ToolbarFrame {
    if !classic_tabs_autohide_active(browser, ui) {
        return ToolbarFrame {
            top: TAB_BAR_H,
            width: w,
            autohide: false,
        };
    }
    let controls = if platform == PlatformChrome::Windows {
        3.0 * WIN_BTN_H.min(w / 3.0)
    } else {
        0.0
    };
    ToolbarFrame {
        top: TAB_BAR_H * ui.compact_tabs_anim.clamp(0.0, 1.0),
        width: (w - controls).max(0.0),
        autohide: true,
    }
}

fn classic_toolbar_frame(input: &RenderInput<'_>, w: f32) -> ToolbarFrame {
    classic_toolbar_frame_for(input.browser, input.ui, input.platform, w)
}

pub(crate) fn main_menu_anchor_rect(
    browser: &BrowserState,
    ui: &UiState,
    platform: PlatformChrome,
    w: f32,
    h: f32,
) -> (bool, Rect) {
    let compact = browser.settings.layout == LayoutMode::Compact && !ui.compact_force_classic;
    let vertical =
        !compact && browser.settings.layout == LayoutMode::Vertical && w >= 640.0 && h >= 360.0;
    if vertical {
        (true, sidebar_menu_rect(h))
    } else if compact {
        (false, CompactMetrics::compute_for(browser, ui, w).dots_rect)
    } else {
        let toolbar = classic_toolbar_frame_for(browser, ui, platform, w);
        (false, toolbar_menu_rect(toolbar.width, toolbar.top))
    }
}

fn shows_reader(tab: Option<&TabMeta>) -> bool {
    tab.is_some_and(|t| t.engine != EngineKind::Native)
}

pub(crate) fn uses_compact_layout(input: &RenderInput<'_>) -> bool {
    input.browser.settings.layout == LayoutMode::Compact && !input.ui.compact_force_classic
}

pub(crate) fn uses_vertical_layout(input: &RenderInput<'_>) -> bool {
    input.browser.settings.layout == LayoutMode::Vertical
        && input.width >= 640.0
        && input.height >= 360.0
}

/// Taille de police du champ de saisie Omnibox actif, utilisée pour mesurer la position du curseur.
pub fn omnibox_input_font_size(browser: &BrowserState, ui: &UiState) -> f32 {
    if ui.omnibox_from_newtab && active_tab_is_newtab(browser.active_tab_meta()) {
        omnibox::NEWTAB_SEARCH_FONT
    } else if browser.active_split_group().is_some()
        || (browser.settings.layout == LayoutMode::Compact && !ui.compact_force_classic)
    {
        omnibox::COMPACT_INPUT_FONT
    } else {
        omnibox::PANEL_INPUT_FONT
    }
}

fn active_tab_is_newtab(tab: Option<&TabMeta>) -> bool {
    tab.is_none_or(|t| {
        t.engine == EngineKind::Native
            && (t.url.is_empty() || InternalPage::from_url(&t.url) == Some(InternalPage::NewTab))
    })
}

struct ChromeLayout {
    content: Rect,
    bookmarks: Option<Rect>,
    find: Option<Rect>,
    password: Option<Rect>,
    customize: Option<Rect>,
}

/// Vrai quand la barre d'onglets compacte est affichée (épinglée, révélée, popover Split View ou animation).
fn compact_tabs_shown(input: &RenderInput<'_>) -> bool {
    input.ui.split_popover_open
        || input.browser.settings.compact_tabs_pinned
        || input.ui.compact_tabs_revealed
        || input.ui.compact_tabs_anim > 0.02
}

fn chrome_layout(
    input: &RenderInput<'_>,
    w: f32,
    h: f32,
    inset: f32,
    compact: bool,
    vertical: bool,
) -> ChromeLayout {
    let active_tab = input.browser.active_tab_meta();
    let active_is_newtab = active_tab_is_newtab(active_tab);
    let split_active = input.browser.active_split_group().is_some();
    let mut content = if compact {
        let pinned_h = if input.browser.settings.compact_tabs_pinned {
            TAB_BAR_H
        } else {
            0.0
        };
        let top = if split_active
            || active_is_newtab
            || active_tab.is_some_and(|t| t.engine != EngineKind::Native)
        {
            pinned_h
        } else {
            pinned_h + COMPACT_TOP_SAFE_H
        };
        r(inset, top, w - 2.0 * inset, (h - top - inset).max(0.0))
    } else if vertical {
        r(
            SIDEBAR_W + 8.0,
            8.0,
            w - SIDEBAR_W - 16.0 - inset,
            h - 16.0 - inset,
        )
    } else if split_active {
        r(inset, TAB_BAR_H, w - 2.0 * inset, h - TAB_BAR_H - inset)
    } else {
        let top = classic_toolbar_frame(input, w).top + TOOLBAR_H;
        r(inset, top, w - 2.0 * inset, (h - top - inset).max(0.0))
    };
    // Les bandeaux réduisent la zone de la WebView pour rester visibles.
    let bookmarks_visible = !vertical
        && !compact
        && !split_active
        && input
            .browser
            .settings
            .bookmarks_bar_mode
            .is_visible(active_is_newtab)
        && content.height >= BOOKMARKS_BAR_H + 40.0;
    // En Compact, la pilule et les onglets flottent au-dessus de la page : les bandeaux se posent
    // en bas pour que leurs boutons ne soient ni masqués ni interceptés par la chrome flottante.
    let mut dock = |visible: bool, height: f32, bottom: bool| {
        visible.then(|| {
            let height = height.min(content.height);
            if bottom {
                content.height -= height;
                r(content.x, content.y + content.height, content.width, height)
            } else {
                let rect = r(content.x, content.y, content.width, height);
                content.y += height;
                content.height -= height;
                rect
            }
        })
    };
    let bookmarks = dock(bookmarks_visible, BOOKMARKS_BAR_H, false);
    let find = dock(input.ui.find_open, FIND_BAR_H, compact);
    let password = dock(input.ui.pending_password.is_some(), PASSWORD_BAR_H, compact);
    let customize =
        (input.ui.customize_open && content.width > 0.0 && content.height > 0.0).then(|| {
            let width = customize::CUSTOMIZE_PANEL_W
                .min((w - 16.0).max(200.0))
                .min(content.width);
            content.width -= width;
            // En Compact (hors Split View), l'en-tête du panneau reste sous la pilule flottante et ses bulles.
            let top = if compact && !split_active {
                // Position stable : dès que les onglets sont affichés (épinglés, révélés, popover ou animation
                // en cours), la pilule descend d'une barre d'onglets ; le panneau suit sans glisser pendant l'animation.
                let tabs_h = if compact_tabs_shown(input) {
                    TAB_BAR_H
                } else {
                    0.0
                };
                (tabs_h + COMPACT_TOP_SAFE_H).clamp(content.y, content.y + content.height)
            } else {
                content.y
            };
            r(
                content.x + content.width,
                top,
                width,
                content.y + content.height - top,
            )
        });
    ChromeLayout {
        content,
        bookmarks,
        find,
        password,
        customize,
    }
}

pub(crate) fn clamp_safe(value: f32, lo: f32, hi: f32) -> f32 {
    value.max(lo).min(hi.max(lo))
}

/// Renvoie la moitié du partenaire et la cible du dépôt dans le repère de la fenêtre.
pub fn split_drop_layout(content: Rect, edge: SplitEdge, compact: bool) -> (Rect, Rect) {
    let (remaining, mut target) = split_ui::drop_halves(content, edge);
    if compact {
        let top = target.y.max(TAB_BAR_H);
        target.height = (target.y + target.height - top).max(0.0);
        target.y = top;
    }
    (remaining, target)
}

fn opaque_split_drop(input: &RenderInput<'_>) -> Option<SplitEdge> {
    input.ui.split_drop_edge.filter(|_| input.overlay_opaque)
}

/// Calcule la place disponible pour le contenu et le PiP sans construire la scène.
pub fn content_bounds(input: &RenderInput<'_>) -> Rect {
    let (w, h) = (input.width.max(1.0), input.height.max(1.0));
    if input.ui.onboarding.is_some() {
        Rect::default()
    } else if input.ui.content_fullscreen {
        r(0.0, 0.0, w, h)
    } else {
        let content = chrome_layout(
            input,
            w,
            h,
            input.resize_inset.max(0.0),
            uses_compact_layout(input),
            uses_vertical_layout(input),
        )
        .content;
        if let Some(edge) = opaque_split_drop(input) {
            split_ui::drop_halves(content, edge).0
        } else {
            content
        }
    }
}

/// Accent appliqué à la palette de l'interface : celui de la dernière extension activée qui
/// en fournit un, sinon la préférence de l'utilisateur. Toujours la préférence en navigation
/// privée. Les réglages sauvegardés ne sont jamais modifiés : retirer ou désactiver
/// l'extension rétablit immédiatement la préférence.
pub(crate) fn effective_accent(input: &RenderInput<'_>) -> AccentColor {
    let preference = input.browser.settings.accent;
    if input.ui.extension_private {
        return preference;
    }
    input
        .ui
        .extensions
        .iter()
        .rev()
        .filter(|e| e.enabled)
        .find_map(|e| e.manifest.accent)
        .unwrap_or(preference)
}

/// Vrai si le gestionnaire d'extensions est affiché dans l'onglet actif ou dans un volet visible.
fn extensions_manager_visible(input: &RenderInput<'_>) -> bool {
    let is_manager = |t: &TabMeta| {
        t.engine == EngineKind::Native
            && InternalPage::from_url(&t.url) == Some(InternalPage::Extensions)
    };
    if input.browser.active_tab_meta().is_some_and(is_manager) {
        return true;
    }
    input.browser.active_split_group().is_some_and(|g| {
        g.panes.iter().any(|id| {
            input
                .browser
                .tabs
                .iter()
                .any(|t| t.id == *id && is_manager(t))
        })
    })
}

pub fn build_frame(input: &RenderInput<'_>) -> FrameOutput {
    let settings = &input.browser.settings;
    let pal = ThemePalette::for_theme_accent_platform(
        input.theme,
        effective_accent(input),
        input.platform,
    )
    .with_chrome_translucency(
        input.chrome_translucent_effective,
        settings.chrome_opacity,
        input.platform,
    );
    let (w, h) = (input.width.max(1.0), input.height.max(1.0));
    let content_rect = r(0.0, 0.0, w, h);
    let mut out = FrameOutput {
        main_list: DrawList::new(pal.content_bg),
        overlay_list: None,
        overlay_rect: None,
        overlay_pointer_passthrough: false,
        overlay_panel_rect: None,
        main_menu_rect: None,
        main_menu_panels: Vec::new(),
        overlay_panels: Vec::new(),
        bookmark_dropdown_panels: Vec::new(),
        password_picker_scroll: None,
        bookmark_bar_rects: Vec::new(),
        bookmark_bar_folder_rects: Vec::new(),
        manager_bookmark_rects: Vec::new(),
        manager_folder_rects: Vec::new(),
        bookmark_bar_drop_rect: Rect::default(),
        manager_bookmark_drop_rect: Rect::default(),
        content_rect,
        tab_drop_content: Rect::default(),
        tab_row_bottom: 0.0,
        split_active: false,
        pane_rects: Vec::new(),
        pane_webview_rects: Vec::new(),
        splitter_rects: Vec::new(),
        split_button_rect: None,
        pane_dots_rects: Vec::new(),
        pane_url_rects: Vec::new(),
        customize_panel_rect: None,
        opacity_slider_rects: Vec::new(),
        tab_bar_rect: Rect::default(),
        tab_rects: Vec::new(),
        hit_boxes: Vec::new(),
        overlay_hit_boxes: Vec::new(),
        page_max_scroll_y: 0.0,
        page_scroll_viewport: None,
        page_focus_targets: Vec::new(),
        customize_max_scroll_y: 0.0,
        customize_scroll_viewport: None,
        customize_focus_targets: Vec::new(),
        onboarding_max_scroll_y: 0.0,
        onboarding_scroll_viewport: None,
        onboarding_focus_targets: Vec::new(),
        floating_list: None,
        floating_hit_boxes: Vec::new(),
        floating_hit_regions: Vec::new(),
        floating_backdrop_regions: Vec::new(),
        compact_active: false,
        compact_tabs_visible: false,
        classic_tabs_autohide: false,
        compact_hover_keep_rects: Vec::new(),
        compact_pill_rect: Rect::default(),
        inline_menu_backdrop: None,
        modal_hit_start: None,
    };
    if let Some(state) = &input.ui.onboarding {
        crate::onboarding::draw(input, state, &mut out);
        out.content_rect = Rect::default();
        return out;
    }
    if input.ui.content_fullscreen {
        return out;
    }

    let inset = input.resize_inset.max(0.0);
    let compact = uses_compact_layout(input);
    let vertical = !compact && uses_vertical_layout(input);
    out.tab_row_bottom = if vertical { 0.0 } else { TAB_BAR_H };
    let split_group = input.browser.active_split_group();
    out.split_active = split_group.is_some();

    // Chaque zone de chrome est peinte une fois pour conserver son alpha.
    let clear = if compact {
        if input.chrome_translucent_effective
            && settings.compact_tabs_pinned
            && !input.floating_separate_layer
        {
            imagine_gpu::Color::TRANSPARENT
        } else {
            pal.content_bg
        }
    } else if input.chrome_translucent_effective {
        imagine_gpu::Color::TRANSPARENT
    } else {
        pal.chrome_bg
    };
    let mut p = Painter::new(clear, pal, input.ui.hovered_action.clone())
        .with_pressed(input.ui.pressed_action.clone());

    let compact_metrics = compact.then(|| CompactMetrics::compute(input, w));
    let tabs_anim = compact_metrics
        .as_ref()
        .map_or(0.0, |metrics| metrics.tabs_anim);
    let anchor = if let Some(metrics) = &compact_metrics {
        out.compact_active = true;
        out.compact_tabs_visible = compact_tabs_shown(input);
        if !out.split_active && input.ui.split_drop_edge.is_none() {
            out.compact_pill_rect = metrics.pill_rect;
        }
        if clear == imagine_gpu::Color::TRANSPARENT {
            p.quad(r(0.0, TAB_BAR_H, w, h - TAB_BAR_H), pal.content_bg, 0.0);
        }
        Anchor::Compact {
            pill: metrics.full_pill_rect,
            dots: metrics.dots_rect,
        }
    } else if vertical {
        p.quad(r(SIDEBAR_W, 0.0, w - SIDEBAR_W, h), pal.chrome_bg, 0.0);
        out.tab_bar_rect = draw_sidebar(&mut p, input, h, &mut out);
        Anchor::Vertical
    } else {
        let toolbar = classic_toolbar_frame(input, w);
        let (bar, y, menu) = if toolbar.autohide {
            out.classic_tabs_autohide = true;
            out.tab_row_bottom = toolbar.top;
            out.compact_tabs_visible =
                input.ui.compact_tabs_revealed && toolbar.top > 0.02 * TAB_BAR_H;
            if toolbar.top > 0.0 {
                draw_autohide_tab_bar(&mut p, input, w, toolbar, &mut out);
            }
            let bar = draw_toolbar(&mut p, input, w, toolbar);
            (bar, toolbar.top + TOOLBAR_H, None)
        } else {
            let (tab_bar, menu) = draw_tab_bar(&mut p, input, w, h, 0.0, &mut out);
            out.tab_bar_rect = tab_bar;
            if out.split_active {
                (Rect::default(), TAB_BAR_H, menu)
            } else {
                (
                    draw_toolbar(&mut p, input, w, toolbar),
                    TAB_BAR_H + TOOLBAR_H,
                    menu,
                )
            }
        };
        p.quad(r(0.0, y, inset, h - y), pal.chrome_bg, 0.0);
        p.quad(r(w - inset, y, inset, h - y), pal.chrome_bg, 0.0);
        p.quad(
            r(inset, h - inset, w - 2.0 * inset, inset),
            pal.chrome_bg,
            0.0,
        );
        Anchor::Horizontal {
            bar,
            dots: menu.unwrap_or_else(|| toolbar_menu_rect(toolbar.width, toolbar.top)),
        }
    };

    let chrome = chrome_layout(input, w, h, inset, compact, vertical);
    if out.classic_tabs_autohide && input.ui.compact_tabs_revealed {
        let bottom = chrome
            .bookmarks
            .map_or(out.tab_row_bottom + TOOLBAR_H, |rect| rect.y + rect.height);
        out.compact_hover_keep_rects.push(r(0.0, 0.0, w, bottom));
    }
    if let Some(rect) = chrome.bookmarks {
        draw_bookmarks_bar(&mut p, input, rect, &mut out);
    }
    if let Some(rect) = chrome.find {
        draw_find_bar(&mut p, input, rect);
    }
    if let (Some(pending), Some(rect)) = (&input.ui.pending_password, chrome.password) {
        draw_pending_password(&mut p, pending, rect, input.ui.motion.password_bar);
    }
    out.tab_drop_content = chrome.content;
    out.content_rect = chrome.content;
    out.customize_panel_rect = chrome.customize;
    if chrome.content.width > 0.0 && chrome.content.height > 0.0 {
        if let Some(edge) = opaque_split_drop(input) {
            let (remaining, target) = split_drop_layout(chrome.content, edge, compact);
            if target.width > 0.0 && target.height > 0.0 {
                let zone = split_ui::draw_drop_preview(&mut p, target, edge);
                split_ui::draw_drop_chip(&mut p, input, zone);
            }
            out.content_rect = remaining;
        }
        if let Some(group) = split_group {
            split_ui::draw_split_view(&mut p, input, out.content_rect, group, tabs_anim, &mut out);
        } else {
            let page_rect = input
                .browser
                .active_tab
                .and_then(|tab| input.ui.split_animated_panes.get(&tab).copied())
                .unwrap_or(out.content_rect);
            draw_content(&mut p, input, page_rect, vertical, &mut out);
        }
    }

    if let Some(panel) = out.customize_panel_rect {
        customize::draw_customize(&mut p, input, panel, &mut out);
    }

    let mut floating = compact_metrics.as_ref().map(|metrics| {
        let mut fp = Painter::new(Color::TRANSPARENT, pal, input.ui.hovered_action.clone())
            .with_pressed(input.ui.pressed_action.clone());
        if tabs_anim > 0.01 {
            draw_compact_tab_bar(&mut fp, input, w, tabs_anim, &mut out);
            out.compact_hover_keep_rects
                .push(r(0.0, 0.0, w, TAB_BAR_H + 6.0));
        }
        if out.split_active {
            split_ui::draw_compact_pane_controls(&mut fp, input, tabs_anim, &mut out);
        }
        (metrics, fp)
    });
    let newtab_search_bar = if input.ui.omnibox_open
        && input.ui.omnibox_from_newtab
        && active_tab_is_newtab(input.browser.active_tab_meta())
    {
        let body = out
            .pane_rects
            .iter()
            .find(|&&(id, _)| Some(id) == input.browser.active_tab)
            .map_or(out.content_rect, |&(_, pane)| {
                split_ui::pane_page_rect(input, pane, tabs_anim, &out)
            });
        pages::newtab_search_bar_rect(input, body)
    } else {
        None
    };
    let pane_url = out
        .pane_url_rects
        .iter()
        .find(|&&(id, _)| Some(id) == input.browser.active_tab);
    let anchor = if let Some(bar) = newtab_search_bar {
        Anchor::NewTabSearch(bar)
    } else if (input.ui.omnibox_open && !input.ui.omnibox_from_newtab)
        || input.ui.bookmark_popover.is_some()
        || input.ui.password_picker_open
    {
        pane_url.map_or(anchor, |&(_, bar)| Anchor::SplitPane(bar))
    } else {
        anchor
    };
    let interactive_or_drag = has_interactive_or_drag_overlay(input, &out);
    if let Some((metrics, fp)) = floating.as_mut() {
        if input.ui.split_drop_edge.is_none() && !out.split_active {
            draw_compact_chrome(fp, input, w, h, metrics, interactive_or_drag, &mut out);
        }
    }
    let floating_hits = floating.as_ref().map_or(&[][..], |(_, fp)| &fp.hits);
    let mut overlay = build_overlay(
        input,
        pal,
        anchor,
        content_rect,
        compact_metrics.as_ref(),
        &p.hits,
        floating_hits,
        &mut out,
    );
    out.modal_hit_start = p.modal_hit_start;
    apply_keyboard_focus_ring(
        input,
        &mut p,
        floating.as_mut().map(|(_, fp)| fp),
        overlay.as_mut(),
    );
    let split_drop_overlay = !input.overlay_opaque
        && (input.ui.split_drop_edge.is_some()
            || (input.ui.dragging_tab.is_some() && input.ui.split_drop_cursor.is_some()))
        && overlay
            .as_ref()
            .is_some_and(|overlay| overlay.dismiss == UiAction::NoOp);
    let inline_overlay = input.inline_overlay && !split_drop_overlay;
    if let Some((_, fp)) = floating {
        if input.ui.split_drop_edge.is_none() {
            if let Some(ov) = overlay.as_ref().filter(|ov| ov.dismiss != UiAction::NoOp) {
                out.compact_hover_keep_rects.push(ov.panel);
            }
        }
        if input.floating_separate_layer {
            out.floating_list = Some(fp.list);
            out.floating_hit_boxes = fp.hits;
        } else if inline_overlay && overlay.is_some() {
            p.append(fp);
        } else {
            p.append_as_overlay(fp);
        }
    }

    if let Some(Overlay {
        rect,
        panel,
        mut painter,
        dismiss,
        mut panels,
    }) = overlay
    {
        out.overlay_pointer_passthrough = dismiss == UiAction::NoOp;
        if inline_overlay {
            // Fond cliquable : un clic hors du panneau ferme l'overlay (omnibox / menu).
            let ctx = input.ui.context_menu.is_some();
            if input.ui.omnibox_open && !ctx && newtab_search_bar.is_none() && !out.split_active {
                // Scrim subtil dans la couche overlay (sous le panneau, au-dessus de la page).
                let alpha = if compact {
                    if input.theme == ResolvedTheme::Dark {
                        0.34
                    } else {
                        0.16
                    }
                } else if input.theme == ResolvedTheme::Dark {
                    0.30
                } else {
                    0.08
                };
                let mut scrim = Painter::new(Color::TRANSPARENT, pal, None);
                scrim.quad(r(0.0, 0.0, w, h), pal.scrim.with_alpha(alpha), 0.0);
                p.append_as_overlay(scrim);
            }
            if ctx {
                p.hit(content_rect, UiAction::CloseContextMenu);
            } else if input.ui.omnibox_open {
                let address = newtab_search_bar.and_then(|_| {
                    p.hits
                        .iter()
                        .rfind(|hit| hit.action == UiAction::OpenOmnibox)
                        .map(|hit| hit.rect)
                });
                p.hit(content_rect, UiAction::CloseOmnibox);
                if let Some(address) = address {
                    p.hit(address, UiAction::OpenOmnibox);
                }
            } else if dismiss != UiAction::NoOp {
                out.inline_menu_backdrop = Some((content_rect, p.hits.len(), dismiss));
            }
            p.append_as_overlay(painter);
        } else {
            for (panel, _) in &mut panels {
                panel.x -= rect.x;
                panel.y -= rect.y;
            }
            painter.translate(-rect.x, -rect.y);
            out.overlay_rect = Some(rect);
            out.overlay_panel_rect = Some(panel);
            out.overlay_hit_boxes = painter.hits;
            out.overlay_list = Some(painter.list);
        }
        out.overlay_panels = panels;
    }
    out.main_list = p.list;
    out.hit_boxes = p.hits;
    if out.modal_hit_start.is_some() || overlay_confines_focus(input.ui) {
        // Rien derrière une modale ou une bulle ne doit recevoir le focus.
        out.page_focus_targets.clear();
        out.customize_focus_targets.clear();
    }
    out
}

enum Anchor {
    Horizontal { bar: Rect, dots: Rect },
    Vertical,
    Compact { pill: Rect, dots: Rect },
    NewTabSearch(Rect),
    SplitPane(Rect),
}

fn bookmark_bar_button(p: &mut Painter, rc: Rect, label: &str, action: UiAction) {
    let pal = p.pal;
    let fill = if p.is_hovered(&action) {
        pal.surface_hover
    } else {
        pal.surface_alt
    };
    p.bordered(rc, fill, 7.0, pal.border);
    p.centered(
        rc,
        label,
        TypeScale::CAPTION.size,
        pal.text_secondary,
        FontWeight::Medium,
    );
    p.hit(rc, action);
}

fn bookmark_bar_folder(
    p: &mut Painter,
    rc: Rect,
    label: &str,
    action: UiAction,
    open: bool,
    targeted: bool,
) {
    let pal = p.pal;
    if targeted {
        p.bordered(rc, pal.accent_soft, 7.0, pal.accent_bright);
    } else if open || p.is_hovered(&action) {
        p.quad(
            rc,
            if open {
                pal.accent_soft
            } else {
                pal.surface_hover
            },
            7.0,
        );
    }
    menu::folder_icon(p, r(rc.x + 5.0, rc.y, 18.0, rc.height), pal.text_secondary);
    let text_w = rc.width - 30.0;
    p.label(
        r(rc.x + 26.0, rc.y, text_w, rc.height),
        &truncate(label, (text_w / 6.4) as usize),
        12.0,
        pal.text_primary,
    );
    p.hit(rc, action);
}

pub const BOOKMARK_BAR_GAP: f32 = 4.0;

fn draw_bookmarks_bar(p: &mut Painter, input: &RenderInput<'_>, bar: Rect, out: &mut FrameOutput) {
    const GAP: f32 = BOOKMARK_BAR_GAP;
    let pal = p.pal;
    p.quad(bar, pal.toolbar_bg, 0.0);
    p.separator_h(bar.x, bar.y + bar.height - 1.0, bar.width);

    let y = bar.y + 4.0;
    let mut x = bar.x + 8.0;
    let mut right = bar.x + bar.width - 8.0;
    let open_manager = UiAction::OpenInternalPage(InternalPage::Bookmarks);
    let drag = input
        .ui
        .bookmark_drag
        .as_ref()
        .filter(|drag| drag.surface == BookmarkDragSurface::Bar);
    let targeted = |id, rect: Rect| {
        input.ui.bookmark_drag.as_ref().is_some_and(|drag| {
            drag.target_folder_drop == Some(id) && contains(&rect, drag.cursor.0, drag.cursor.1)
        })
    };
    let open_folder = |id| {
        input
            .ui
            .open_bookmark_folder
            .is_some_and(|(folder, _)| folder == id)
    };
    let has_other = menu::bookmarks_in(OTHER_BOOKMARKS_FOLDER_ID, input.data.bookmarks)
        .next()
        .is_some()
        || input
            .data
            .bookmark_folders
            .iter()
            .any(|folder| folder.parent_id == Some(OTHER_BOOKMARKS_FOLDER_ID));
    if bar.width >= 136.0 {
        right -= 122.0;
        let action = if has_other {
            UiAction::OpenBookmarkBarFolder {
                folder_id: OTHER_BOOKMARKS_FOLDER_ID,
                anchor_x: right,
            }
        } else {
            open_manager.clone()
        };
        let chip = r(right, y, 122.0, 24.0);
        out.bookmark_bar_folder_rects
            .push((OTHER_BOOKMARKS_FOLDER_ID, chip));
        bookmark_bar_folder(
            p,
            chip,
            "Autres favoris",
            action,
            open_folder(OTHER_BOOKMARKS_FOLDER_ID),
            targeted(OTHER_BOOKMARKS_FOLDER_ID, chip),
        );
        right -= 8.0;
    }

    let folders: Vec<_> = input
        .data
        .bookmark_folders
        .iter()
        .filter(|folder| folder.parent_id == Some(BOOKMARKS_BAR_FOLDER_ID))
        .collect();
    let bookmarks: Vec<_> =
        menu::bookmarks_in(BOOKMARKS_BAR_FOLDER_ID, input.data.bookmarks).collect();
    if folders.is_empty() && bookmarks.is_empty() {
        let label = "Ajoutez des sites avec ☆ ou importez vos favoris";
        let show_import = right - x >= 136.0;
        let text_w =
            (right - x - if show_import { 74.0 } else { 0.0 }).min(approx_text_width(label, 12.0));
        if text_w >= 7.0 {
            p.label(
                r(x, y, text_w, 24.0),
                &truncate(label, (text_w / 6.72).round() as usize),
                12.0,
                pal.text_muted,
            );
        }
        if show_import {
            bookmark_bar_button(
                p,
                r(x + text_w + 8.0, y, 66.0, 24.0),
                "Importer",
                UiAction::OpenInternalPage(InternalPage::Import),
            );
        }
        return;
    }

    let count = folders.len() + bookmarks.len();
    let overflow_w = approx_text_width(&format!("+{count}"), 11.5) + 16.0;
    let desired_width = |label| (approx_text_width(label, 12.0) + 32.0).clamp(40.0, 188.0);
    let total_width: f32 = folders
        .iter()
        .map(|f| f.name.as_str())
        .chain(bookmarks.iter().map(|b| menu::bookmark_label(b)))
        .map(desired_width)
        .sum();
    let primary_right = if total_width + (count - 1) as f32 * GAP <= right - x {
        right
    } else {
        right - overflow_w - GAP
    };
    let max_chip_w = (primary_right - x).min(188.0);
    let mut shown = 0;
    if max_chip_w >= 40.0 {
        for folder in folders {
            let width = desired_width(&folder.name).min(max_chip_w);
            if x + width > primary_right {
                break;
            }
            let action = UiAction::OpenBookmarkBarFolder {
                folder_id: folder.id,
                anchor_x: x,
            };
            let chip = r(x, y, width, 24.0);
            out.bookmark_bar_folder_rects.push((folder.id, chip));
            bookmark_bar_folder(
                p,
                chip,
                &folder.name,
                action,
                open_folder(folder.id),
                targeted(folder.id, chip),
            );
            x += width + GAP;
            shown += 1;
        }
        let strip = r(x, y, primary_right - x, 24.0);
        out.bookmark_bar_drop_rect = strip;
        let mut chips = crate::pages::page_painter(p, input);
        for bookmark in bookmarks {
            let label = menu::bookmark_label(bookmark);
            let width = desired_width(label).min(max_chip_w);
            if x + width > primary_right {
                break;
            }
            let rest = r(x, y, width, 24.0);
            x += width + GAP;
            shown += 1;
            out.bookmark_bar_rects.push((bookmark.id, rest));
            if drag.is_some_and(|drag| drag.bookmark_id == bookmark.id) {
                continue;
            }
            let chip =
                animated_bookmark_rect(input.ui, BookmarkDragSurface::Bar, bookmark.id, rest);
            let action = menu::bookmark_action(bookmark);
            if p.is_hovered(&action) {
                chips.quad(chip, pal.surface_hover, 7.0);
            }
            let mono = extract_monogram(&bookmark.url, &bookmark.title);
            draw_bookmark_chip(&mut chips, chip, label, &mono, 16.0);
            chips.hit(chip, action);
        }
        if let Some(slot) = drag.and_then(|drag| bookmark_slot(drag, &out.bookmark_bar_rects)) {
            draw_bookmark_slot(&mut chips, slot);
        }
        crate::pages::append_page_view(p, chips, strip);
    }
    if shown < count && x + overflow_w <= right {
        let label = format!("+{}", count - shown);
        bookmark_bar_button(p, r(x, y, overflow_w, 24.0), &label, open_manager);
    }
}

fn draw_bookmark_chip(p: &mut Painter, chip: Rect, label: &str, mono: &str, badge: f32) {
    let badge = badge.min((chip.width - 12.0).max(0.0));
    let x = chip.x + 6.0;
    p.monogram(
        r(x, chip.y + (chip.height - badge) / 2.0, badge, badge),
        mono,
        // Seule l'initiale d'une pastille de 16 px passe sous 12 px.
        if badge >= 20.0 {
            TypeScale::CAPTION.size
        } else {
            10.0
        },
    );
    let text_x = x + badge + 4.0;
    let text_w = chip.x + chip.width - 6.0 - text_x;
    p.label(
        r(text_x, chip.y, text_w, chip.height),
        &truncate(label, (text_w / 6.72).round() as usize),
        12.0,
        p.pal.text_primary,
    );
}

pub(crate) fn animated_bookmark_rect(
    ui: &UiState,
    surface: BookmarkDragSurface,
    id: i64,
    mut rect: Rect,
) -> Rect {
    if ui.bookmark_anim_surface == Some(surface) {
        if let Some(&(x, y)) = ui.bookmark_anim_offsets.get(&id) {
            rect.x += x;
            rect.y += y;
        }
    }
    rect
}

pub(crate) fn bookmark_slot(drag: &BookmarkDragPreview, rects: &[(i64, Rect)]) -> Option<Rect> {
    let target = drag
        .target_index
        .filter(|_| drag.target_folder_drop.is_none())?;
    let from = rects.iter().position(|(id, _)| *id == drag.bookmark_id)?;
    let mut slot = rects[from].1;
    if target != from {
        let other = rects.get(target)?.1;
        match drag.surface {
            BookmarkDragSurface::Bar => {
                slot.x = other.x
                    + if target > from {
                        other.width - slot.width
                    } else {
                        0.0
                    };
            }
            BookmarkDragSurface::Manager => slot.y = other.y,
        }
    }
    Some(slot)
}

pub(crate) fn draw_bookmark_slot(p: &mut Painter, slot: Rect) {
    let pal = p.pal;
    p.quad(slot, pal.accent_soft, 7.0);
    let right = slot.x + slot.width;
    let bottom = slot.y + slot.height;
    for (length, horizontal) in [(slot.width, true), (slot.height, false)] {
        let mut offset = 4.0;
        while offset < length - 4.0 {
            let dash = 5.0_f32.min(length - 4.0 - offset);
            if horizontal {
                p.quad(
                    r(slot.x + offset, slot.y, dash, 1.0),
                    pal.accent_bright,
                    0.0,
                );
                p.quad(
                    r(slot.x + offset, bottom - 1.0, dash, 1.0),
                    pal.accent_bright,
                    0.0,
                );
            } else {
                p.quad(
                    r(slot.x, slot.y + offset, 1.0, dash),
                    pal.accent_bright,
                    0.0,
                );
                p.quad(
                    r(right - 1.0, slot.y + offset, 1.0, dash),
                    pal.accent_bright,
                    0.0,
                );
            }
            offset += 9.0;
        }
    }
}

fn has_interactive_or_drag_overlay(input: &RenderInput<'_>, out: &FrameOutput) -> bool {
    input.ui.pending_confirmation.is_some()
        || input.ui.context_menu.is_some()
        || input.ui.omnibox_open
        || (out.split_button_rect.is_some() && input.ui.split_popover_open)
        || (out.split_active && input.ui.split_pane_menu.is_some())
        || input.ui.bookmark_popover.is_some()
        || (input.ui.password_picker_open && !input.data.matching_passwords.is_empty())
        || input.ui.open_bookmark_folder.is_some()
        || input.ui.menu_open
        || (out.split_active && input.ui.split_dragging_divider.is_some())
        || input
            .ui
            .split_drop_edge
            .filter(|_| !input.overlay_opaque)
            .is_some()
        || (input.ui.dragging_tab.is_some()
            && input.ui.split_drop_cursor.is_some()
            && !input.overlay_opaque)
        || input.ui.bookmark_drag.is_some()
}

fn focus_ring_radius(quads: &[Quad], rect: Rect, action: &UiAction) -> f32 {
    if let Some(q) = quads.iter().rev().find(|q| {
        (q.x - rect.x).abs() <= 1.5
            && (q.y - rect.y).abs() <= 1.5
            && (q.width - rect.width).abs() <= 2.5
            && (q.height - rect.height).abs() <= 2.5
    }) {
        return q.corner_radius;
    }
    match action {
        UiAction::OpenOmnibox
        | UiAction::ExpandCompactPill
        | UiAction::ToggleSplitPopover
        | UiAction::ResetZoom
        | UiAction::InstallUpdate
        | UiAction::LookupOsKeychain
        | UiAction::AutofillPassword(_)
        | UiAction::TogglePasswordPicker => (rect.height * 0.5).min(Radius::FULL),
        UiAction::ActivateTab(_) | UiAction::ActivateSplitPane(_) => 10.0,
        UiAction::ToggleSelectBookmark(_) | UiAction::ToggleSelectAllBookmarks => Radius::SM,
        _ if (rect.width - 32.0).abs() < 0.5 && (rect.height - 32.0).abs() < 0.5 => 16.0,
        _ => Radius::MD,
    }
}

fn apply_keyboard_focus_ring(
    input: &RenderInput<'_>,
    p: &mut Painter,
    floating: Option<&mut Painter>,
    overlay: Option<&mut Overlay>,
) {
    if !input.ui.keyboard_focus_visible {
        return;
    }
    let Some(focused) = &input.ui.focused_action else {
        return;
    };
    if !focused.is_focusable() {
        return;
    }
    if let Some(ov) = overlay.filter(|ov| ov.dismiss != UiAction::NoOp) {
        if let Some(rect) = ov
            .painter
            .hits
            .iter()
            .rfind(|h| &h.action == focused)
            .map(|h| h.rect)
        {
            let radius = focus_ring_radius(&ov.painter.list.quads, rect, focused);
            components::focus_ring(&mut ov.painter, rect, radius, true);
        }
        return;
    }
    if let Some(start) = p.modal_hit_start {
        if let Some(rect) = p.hits[start..]
            .iter()
            .rfind(|h| &h.action == focused)
            .map(|h| h.rect)
        {
            let radius = focus_ring_radius(&p.list.overlay_quads, rect, focused);
            let mut layer = p.layer();
            components::focus_ring(&mut layer, rect, radius, true);
            p.append_as_overlay(layer);
        }
        return;
    }
    if let Some(fp) = floating {
        if let Some(rect) = fp
            .hits
            .iter()
            .rfind(|h| &h.action == focused)
            .map(|h| h.rect)
        {
            let radius = focus_ring_radius(&fp.list.quads, rect, focused);
            components::focus_ring(fp, rect, radius, true);
            return;
        }
    }
    if let Some(rect) = p
        .hits
        .iter()
        .rfind(|h| &h.action == focused)
        .map(|h| h.rect)
    {
        let radius = focus_ring_radius(&p.list.quads, rect, focused);
        components::focus_ring(p, rect, radius, true);
    }
}

struct Overlay {
    rect: Rect,
    panel: Rect,
    panels: Vec<(Rect, f32)>,
    painter: Painter,
    dismiss: UiAction,
}

fn active_tooltip_target<'a>(
    input: &'a RenderInput<'_>,
    has_modal_or_menu: bool,
) -> Option<(&'a UiAction, &'static str)> {
    if has_modal_or_menu
        || input.ui.content_fullscreen
        || input.ui.onboarding.is_some()
        || input.ui.modal_form_open()
        || input.ui.extension_pending.is_some()
        || input.ui.webextension_pending.is_some()
        || input.ui.extension_pending_remove.is_some()
    {
        return None;
    }
    if input.ui.hover_tooltip_visible {
        return input
            .ui
            .hovered_action
            .as_ref()
            .and_then(|a| action_tooltip_label(a).map(|label| (a, label)));
    }
    if input.ui.keyboard_focus_visible {
        return input
            .ui
            .focused_action
            .as_ref()
            .and_then(|a| action_tooltip_label(a).map(|label| (a, label)));
    }
    None
}

/// Construit l'overlay (omnibox / menu / toast / infobulle) en coordonnées fenêtre ; renvoie son
/// `Rect` englobant (ombre incluse, sauf en mode opaque), le panneau exact et le `Painter`.
#[allow(clippy::too_many_arguments)]
fn build_overlay(
    input: &RenderInput<'_>,
    pal: ThemePalette,
    anchor: Anchor,
    viewport: Rect,
    compact_metrics: Option<&CompactMetrics>,
    main_hits: &[HitBox],
    floating_hits: &[HitBox],
    out: &mut FrameOutput,
) -> Option<Overlay> {
    let (w, h) = (viewport.width, viewport.height);
    let pad: f32 = if input.overlay_opaque { 0.0 } else { 28.0 };
    let clear = if input.overlay_opaque {
        pal.overlay_bg
    } else {
        imagine_gpu::Color::TRANSPARENT
    };
    let mut op = Painter::new(clear, pal, input.ui.hovered_action.clone())
        .with_pressed(input.ui.pressed_action.clone());
    let mut panels = Vec::new();
    let animate_entry = |op: &mut Painter, progress: f32, panel_y: f32, mut anim: Painter| {
        let t = progress.clamp(0.0, 1.0);
        if t < 1.0 {
            anim.multiply_alpha(t);
            if !input.overlay_opaque {
                let slide_y = -((1.0 - t) * 6.0).round().min(panel_y.max(0.0));
                anim.translate_visual(0.0, slide_y);
            }
        }
        op.append(anim);
    };
    if let Some(pending) = &input.ui.pending_confirmation {
        let progress = input.ui.motion.dialog.clamp(0.0, 1.0);
        // Prioritaire sur tout autre panneau. Sans transparence, seule la carte est affichée.
        if !input.overlay_opaque {
            // Dans sa propre fenêtre, le voile suit les coins arrondis de la fenêtre principale.
            let radius = match (input.inline_overlay, input.platform) {
                (true, _) => 0.0,
                (false, PlatformChrome::MacOs) => 16.0,
                (false, PlatformChrome::Windows) => 8.0,
            };
            dialog::scrim_alpha(
                &mut op,
                viewport,
                radius,
                progress,
                UiAction::CancelConfirmation,
            );
        }
        let mut card_layer = op.layer();
        let card = dialog::draw_pending(
            &mut card_layer,
            viewport,
            pending,
            input.ui.dialog_confirm_focused,
        );
        if progress < 1.0 {
            card_layer.multiply_alpha(progress);
            card_layer.translate_visual(0.0, dialog::modal_slide_y(viewport, card, progress));
        }
        op.append(card_layer);
        panels.push((card, 14.0));
        let mut rect = if input.overlay_opaque { card } else { viewport };
        if let Some(toast) = &input.ui.toast {
            if let Some((toast_panel, toast_env)) =
                draw_toast(&mut op, input, toast, out.content_rect, compact_metrics)
            {
                panels.push((toast_panel, 14.0));
                if input.overlay_opaque {
                    rect = rect_union(rect, toast_env);
                }
            }
        }
        return Some(Overlay {
            rect,
            panel: card,
            panels,
            painter: op,
            dismiss: UiAction::CancelConfirmation,
        });
    }
    let menu_progress = input.ui.motion.main_menu;
    let omnibox_progress = input.ui.motion.omnibox;
    let primary = if let Some(menu) = &input.ui.context_menu {
        let panel = context_menu_rect(menu, w, h);
        let mut anim = op.layer();
        draw_context_menu(&mut anim, menu, panel);
        animate_entry(&mut op, menu_progress, panel.y, anim);
        panels.push((panel, 12.0));
        Some((panel, panel, UiAction::CloseContextMenu))
    } else if input.ui.omnibox_open {
        Some(match anchor {
            Anchor::NewTabSearch(bar) => {
                let y = bar.y + bar.height + omnibox::COMPACT_DROPDOWN_GAP;
                let avail_h = (h - y - 8.0).max(36.0);
                let dh = omnibox::compact_dropdown_height(input.ui)
                    .min(avail_h)
                    .min(h);
                let dropdown = r(bar.x, clamp_safe(y, 0.0, h - dh), bar.width, dh);
                let mut anim = op.layer();
                omnibox::draw_compact_dropdown(&mut anim, input, dropdown);
                animate_entry(&mut op, omnibox_progress, dropdown.y, anim);
                omnibox::draw_newtab_bar_field(&mut op, input, bar);
                panels.push((bar, bar.height * 0.5));
                panels.push((dropdown, 14.0));
                let bounds = rect_union(bar, dropdown);
                (bounds, bounds, UiAction::CloseOmnibox)
            }
            Anchor::Compact { pill, .. } | Anchor::SplitPane(pill) => {
                let y = pill.y + pill.height + omnibox::COMPACT_DROPDOWN_GAP;
                let avail_h = (h - y - 8.0).max(36.0);
                let dh = omnibox::compact_dropdown_height(input.ui)
                    .min(avail_h)
                    .min(h);
                let dropdown = r(pill.x, clamp_safe(y, 0.0, h - dh), pill.width, dh);
                omnibox::draw_compact_pill_field(&mut op, input, pill);
                let mut anim = op.layer();
                omnibox::draw_compact_dropdown(&mut anim, input, dropdown);
                animate_entry(&mut op, omnibox_progress, dropdown.y, anim);
                panels.push((pill, pill.height * 0.5));
                panels.push((dropdown, 14.0));
                let bounds = rect_union(pill, dropdown);
                (bounds, bounds, UiAction::CloseOmnibox)
            }
            Anchor::Horizontal { bar, .. } => {
                let width = bar.width.max(560.0).min((w - 40.0).max(w.min(120.0)));
                let x = bar.x + (bar.width - width) / 2.0;
                let y = bar.y - (TOOLBAR_H - 30.0) / 2.0 + 4.0;
                let available_height = if out.classic_tabs_autohide {
                    (h - y).max(0.0)
                } else {
                    h
                };
                let height = omnibox::panel_height(input.ui).min(available_height);
                // Fenêtre étroite : le panneau garde la même marge des deux côtés.
                let margin = ((w - width) / 2.0).clamp(0.0, 20.0);
                let panel = r(
                    clamp_safe(x, margin, w - width - margin),
                    clamp_safe(y, 0.0, h - height),
                    width,
                    height,
                );
                let mut anim = op.layer();
                omnibox::draw_omnibox(&mut anim, input, panel);
                animate_entry(&mut op, omnibox_progress, panel.y, anim);
                panels.push((panel, 14.0));
                (panel, panel, UiAction::CloseOmnibox)
            }
            Anchor::Vertical => {
                let height = omnibox::panel_height(input.ui).min(h);
                let width = 640.0_f32.min((w - 80.0).max(w.min(200.0)));
                let x = (w - width) / 2.0;
                let y = h * 0.18;
                let panel = r(
                    clamp_safe(x, 0.0, w - width),
                    clamp_safe(y, 0.0, h - height),
                    width,
                    height,
                );
                let mut anim = op.layer();
                omnibox::draw_omnibox(&mut anim, input, panel);
                animate_entry(&mut op, omnibox_progress, panel.y, anim);
                panels.push((panel, 14.0));
                (panel, panel, UiAction::CloseOmnibox)
            }
        })
    } else if let Some(button) = out
        .split_button_rect
        .filter(|_| input.ui.split_popover_open)
    {
        let mut anim = op.layer();
        let panel = split_ui::draw_popover(&mut anim, input, button, viewport, out.split_active);
        animate_entry(&mut op, menu_progress, panel.y, anim);
        panels.push((panel, split_ui::SPLIT_POPOVER_RADIUS));
        Some((panel, panel, UiAction::ToggleSplitPopover))
    } else if let Some((tab, anchor)) = input.ui.split_pane_menu.filter(|_| out.split_active) {
        let mut anim = op.layer();
        let panel = split_ui::draw_pane_menu(&mut anim, input, tab, anchor, viewport);
        animate_entry(&mut op, menu_progress, panel.y, anim);
        panels.push((panel, split_ui::PANE_MENU_RADIUS));
        Some((panel, panel, UiAction::TogglePaneMenu(tab)))
    } else if let Some(popover) = &input.ui.bookmark_popover {
        let bar = match anchor {
            Anchor::Horizontal { bar, .. } | Anchor::NewTabSearch(bar) | Anchor::SplitPane(bar) => {
                bar
            }
            Anchor::Vertical => sidebar_address_rect(),
            Anchor::Compact { pill, .. } => pill,
        };
        let mut anim = op.layer();
        let panel = menu::draw_bookmark_popover(
            &mut anim,
            input,
            popover,
            bookmark_star_rect(bar),
            viewport,
        );
        animate_entry(&mut op, menu_progress, panel.y, anim);
        panels.push((panel, 12.0));
        Some((panel, panel, UiAction::CloseBookmarkPopover))
    } else if input.ui.password_picker_open && !input.data.matching_passwords.is_empty() {
        let bar = match anchor {
            Anchor::Horizontal { bar, .. } | Anchor::NewTabSearch(bar) | Anchor::SplitPane(bar) => {
                bar
            }
            Anchor::Vertical => sidebar_address_rect(),
            Anchor::Compact { pill, .. } => pill,
        };
        let mut anim = op.layer();
        let (panel, scroll) = menu::draw_password_picker(&mut anim, input, bar, viewport);
        animate_entry(&mut op, menu_progress, panel.y, anim);
        out.password_picker_scroll = Some((panel, scroll));
        panels.push((panel, 12.0));
        Some((panel, panel, UiAction::TogglePasswordPicker))
    } else if let Some((folder_id, anchor_x)) = input.ui.open_bookmark_folder {
        let dropdowns = &mut out.bookmark_dropdown_panels;
        let y = classic_toolbar_frame(input, w).top + TOOLBAR_H + BOOKMARKS_BAR_H + 3.0;
        let mut anim = op.layer();
        let (panel, bounds) = menu::draw_bookmark_folder_dropdown(
            &mut anim,
            input,
            folder_id,
            (anchor_x, y),
            viewport,
            dropdowns,
        );
        animate_entry(&mut op, menu_progress, bounds.y, anim);
        panels.extend(dropdowns.iter().map(|p| (p.rect, 12.0)));
        Some((
            panel,
            bounds,
            UiAction::OpenBookmarkBarFolder {
                folder_id,
                anchor_x,
            },
        ))
    } else if input.ui.menu_open {
        let (vertical, dots) = match anchor {
            Anchor::Vertical => (true, sidebar_menu_rect(h)),
            Anchor::Horizontal { dots, .. } | Anchor::Compact { dots, .. } => (false, dots),
            Anchor::NewTabSearch(_) | Anchor::SplitPane(_) => {
                let toolbar = classic_toolbar_frame(input, w);
                (false, toolbar_menu_rect(toolbar.width, toolbar.top))
            }
        };
        let mut anim = op.layer();
        let (panel, bounds) = menu::draw_menu(
            &mut anim,
            input,
            dots,
            vertical,
            viewport,
            &mut panels,
            &mut out.main_menu_panels,
        );
        animate_entry(&mut op, menu_progress, bounds.y, anim);
        out.main_menu_rect = panels.first().map(|(rect, _)| *rect);
        Some((panel, bounds, UiAction::ToggleMenu))
    } else if let Some(drag) = input.ui.split_dragging_divider.filter(|_| out.split_active) {
        let badge = split_ui::draw_ratio(&mut op, viewport, drag);
        panels.push((badge, 10.0));
        Some((badge, badge, UiAction::NoOp))
    } else if let Some(edge) = input.ui.split_drop_edge.filter(|_| !input.overlay_opaque) {
        let (_, target) = split_drop_layout(out.tab_drop_content, edge, out.compact_active);
        if target.width <= 0.0 || target.height <= 0.0 {
            return None;
        }
        let panel = split_ui::draw_drop_preview(&mut op, target, edge);
        panels.push((panel, 12.0));
        let chip = split_ui::draw_drop_chip(&mut op, input, viewport);
        if let Some(chip) = chip {
            panels.push((chip, 9.0));
        }
        if let Some(toast) = &input.ui.toast {
            if let Some((toast_panel, _)) =
                draw_toast(&mut op, input, toast, out.content_rect, compact_metrics)
            {
                panels.push((toast_panel, 14.0));
            }
        }
        let bounds = chip.map_or(panel, |c| rect_union(panel, c));
        return Some(Overlay {
            rect: r(0.0, 0.0, w, h),
            panel: bounds,
            panels,
            painter: op,
            dismiss: UiAction::NoOp,
        });
    } else if input.ui.dragging_tab.is_some()
        && input.ui.split_drop_cursor.is_some()
        && !input.overlay_opaque
    {
        let chip = split_ui::draw_drop_chip(&mut op, input, viewport)?;
        panels.push((chip, 10.0));
        if let Some(toast) = &input.ui.toast {
            if let Some((toast_panel, _)) =
                draw_toast(&mut op, input, toast, out.content_rect, compact_metrics)
            {
                panels.push((toast_panel, 14.0));
            }
        }
        return Some(Overlay {
            rect: r(0.0, 0.0, w, h),
            panel: chip,
            panels,
            painter: op,
            dismiss: UiAction::NoOp,
        });
    } else if let Some(drag) = &input.ui.bookmark_drag {
        let panel = drag.rect();
        op.push_quad(
            Quad::rounded(
                panel.x,
                panel.y,
                panel.width,
                panel.height,
                pal.overlay_bg,
                12.0,
            )
            .with_border(pal.accent_bright, 1.0)
            .with_shadow(pal.shadow, 24.0, 8.0),
        );
        draw_bookmark_chip(&mut op, panel, &drag.label, &drag.monogram, 20.0);
        let visible = crate::pages::page_intersection(panel, viewport);
        if visible.width == 0.0 || visible.height == 0.0 {
            return None;
        }
        panels.push((panel, 12.0));
        Some((panel, panel, UiAction::NoOp))
    } else {
        None
    };

    let has_primary = primary.is_some();
    let mut passive_panel: Option<Rect> = None;
    let mut passive_bounds: Option<Rect> = None;

    if let Some(toast) = &input.ui.toast {
        if let Some((toast_panel, toast_env)) =
            draw_toast(&mut op, input, toast, out.content_rect, compact_metrics)
        {
            panels.push((toast_panel, 14.0));
            passive_panel = Some(toast_panel);
            passive_bounds = Some(toast_env);
        }
    }

    if let Some((action, label)) = active_tooltip_target(input, has_primary) {
        if let Some(anchor_hit) = floating_hits
            .iter()
            .chain(main_hits)
            .rfind(|h| &h.action == action)
        {
            let tip_rc = components::tooltip_rect(anchor_hit.rect, viewport, label);
            if tip_rc.width > 0.0 && tip_rc.height > 0.0 {
                components::tooltip(&mut op, tip_rc, label);
                panels.push((tip_rc, Radius::SM));
                passive_panel = Some(passive_panel.map_or(tip_rc, |p| rect_union(p, tip_rc)));
                passive_bounds = Some(passive_bounds.map_or(tip_rc, |b| rect_union(b, tip_rc)));
            }
        }
    }

    let (panel, bounds, dismiss) = match (primary, passive_panel, passive_bounds) {
        (Some((panel, bounds, dismiss)), _, Some(extra_bounds)) => {
            (panel, rect_union(bounds, extra_bounds), dismiss)
        }
        (Some((panel, bounds, dismiss)), _, None) => (panel, bounds, dismiss),
        (None, Some(panel), Some(bounds)) => (panel, bounds, UiAction::NoOp),
        (None, _, _) => return None,
    };

    let x0 = (bounds.x - pad).max(0.0);
    let y0 = (bounds.y - pad).max(0.0);
    let x1 = (bounds.x + bounds.width + pad).min(w);
    let y1 = (bounds.y + bounds.height + pad).min(h);
    Some(Overlay {
        rect: r(x0, y0, x1 - x0, y1 - y0),
        panel,
        panels,
        painter: op,
        dismiss,
    })
}

fn rect_union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    r(
        x,
        y,
        (a.x + a.width).max(b.x + b.width) - x,
        (a.y + a.height).max(b.y + b.height) - y,
    )
}

// ───────────────────────────── Chrome Compacte (flottante Liquid Glass) ─────────────────────────────

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

struct CompactMetrics {
    tabs_anim: f32,
    pill_anim: f32,
    detail_alpha: f32,
    full_pill_rect: Rect,
    pill_rect: Rect,
    back_rect: Rect,
    reload_rect: Rect,
    dots_rect: Rect,
    show_bubbles: bool,
    bubbles_interactive: bool,
    is_newtab: bool,
}

impl CompactMetrics {
    fn compute(input: &RenderInput<'_>, w: f32) -> Self {
        Self::compute_for(input.browser, input.ui, w)
    }

    fn compute_for(browser: &BrowserState, ui: &UiState, w: f32) -> Self {
        let settings = &browser.settings;
        let tab = browser.active_tab_meta();
        let is_newtab = active_tab_is_newtab(tab);
        let tabs_anim = if settings.compact_tabs_pinned || ui.split_popover_open {
            1.0
        } else {
            ui.compact_tabs_anim.clamp(0.0, 1.0)
        };
        let pill_anim = if ui.omnibox_open || is_newtab {
            0.0
        } else {
            ui.compact_pill_anim.clamp(0.0, 1.0)
        };
        let detail_alpha = (1.0 - pill_anim).clamp(0.0, 1.0);
        let show_bubbles = w >= 360.0 && detail_alpha > 0.02;
        let bubbles_interactive = w >= 360.0 && pill_anim <= 0.5;

        let base_full_w = (w - 180.0).clamp(280.0, 560.0);
        let max_w = if w >= 360.0 {
            (w - 168.0).max(160.0)
        } else {
            (w - 24.0).max(120.0)
        };
        let full_w = base_full_w.min(max_w);
        let full_h = 36.0;

        let url = tab.map_or("", |t| t.url.as_str());
        let du = split_display_url(url);
        let lock_w = if du.is_https { 16.0 } else { 0.0 };
        let domain = if du.domain.is_empty() {
            short_host(url)
        } else {
            du.domain
        };
        let compact_w = (lock_w + approx_text_width(&domain, 12.5) + 28.0)
            .clamp(116.0, 280.0)
            .min(full_w);
        let compact_h = 28.0;

        let bar_y = 10.0 + (TAB_BAR_H - 2.0) * tabs_anim;
        let full_pill_rect = r(((w - full_w) * 0.5).round(), bar_y, full_w, full_h);

        let pill_w = lerp(full_w, compact_w, pill_anim);
        let pill_h = lerp(full_h, compact_h, pill_anim);
        let pill_rect = r(((w - pill_w) * 0.5).round(), bar_y, pill_w, pill_h);

        let bubble_y = pill_rect.y + (pill_rect.height - 32.0) * 0.5;
        let reload_rect = r(pill_rect.x - 8.0 - 32.0, bubble_y, 32.0, 32.0);
        let back_rect = r(reload_rect.x - 6.0 - 32.0, bubble_y, 32.0, 32.0);
        let dots_x = (pill_rect.x + pill_rect.width + 8.0).min((w - 32.0).max(0.0));
        let dots_rect = r(dots_x, bubble_y, 32.0, 32.0);

        Self {
            tabs_anim,
            pill_anim,
            detail_alpha,
            full_pill_rect,
            pill_rect,
            back_rect,
            reload_rect,
            dots_rect,
            show_bubbles,
            bubbles_interactive,
            is_newtab,
        }
    }
}

fn compact_glass_base_alpha(input: &RenderInput<'_>) -> f32 {
    let settings = &input.browser.settings;
    if input.ui.reduce_transparency
        || !settings.chrome_translucent
        || settings.chrome_opacity >= MAX_CHROME_OPACITY
    {
        return 1.0;
    }
    let user_alpha = f32::from(
        settings
            .chrome_opacity
            .clamp(MIN_CHROME_OPACITY, MAX_CHROME_OPACITY),
    ) / 100.0;
    if input.native_glass_active {
        match input.theme {
            ResolvedTheme::Light => (user_alpha * 0.80).clamp(0.16, 0.96),
            ResolvedTheme::Dark => (user_alpha * 0.74).clamp(0.14, 0.96),
        }
    } else {
        (user_alpha * 0.92).clamp(0.18, 1.0)
    }
}

pub(crate) fn compact_glass_fill(
    input: &RenderInput<'_>,
    hovered: bool,
    alpha_scale: f32,
) -> Color {
    let pal = ThemePalette::for_theme(input.theme);
    let base = match input.theme {
        ResolvedTheme::Light => pal.toolbar_bg,
        ResolvedTheme::Dark => pal.surface,
    };
    let alpha = compact_glass_base_alpha(input);
    let alpha = (alpha + if hovered { 0.08 } else { 0.0 }).min(1.0) * alpha_scale;
    base.with_alpha(alpha)
}

pub(crate) fn compact_glass_border(
    input: &RenderInput<'_>,
    pal: ThemePalette,
    alpha_scale: f32,
) -> Color {
    let settings = &input.browser.settings;
    let opaque = input.ui.reduce_transparency
        || !settings.chrome_translucent
        || settings.chrome_opacity >= MAX_CHROME_OPACITY;
    if opaque {
        return pal.border_strong.with_alpha(alpha_scale);
    }
    match input.theme {
        ResolvedTheme::Light => pal.text_primary.with_alpha(0.16 * alpha_scale),
        ResolvedTheme::Dark => pal.on_close_hover.with_alpha(0.16 * alpha_scale),
    }
}

pub(crate) fn compact_tab_bar_fill(
    input: &RenderInput<'_>,
    pal: ThemePalette,
    alpha_scale: f32,
) -> Color {
    let settings = &input.browser.settings;
    let opaque = input.ui.reduce_transparency
        || !settings.chrome_translucent
        || settings.chrome_opacity >= MAX_CHROME_OPACITY;
    let alpha = if opaque {
        1.0
    } else {
        (compact_glass_base_alpha(input) + 0.08).clamp(0.22, 1.0)
    };
    pal.chrome_bg.with_alpha(alpha * alpha_scale)
}

pub(crate) fn glass_quad(
    reduce_transparency: bool,
    rc: Rect,
    fill: Color,
    radius: f32,
    border: Color,
    shadow: (Color, f32, f32),
) -> Quad {
    let q = Quad::rounded(rc.x, rc.y, rc.width, rc.height, fill, radius)
        .with_border(border, 1.0)
        .with_shadow(shadow.0, shadow.1, shadow.2);
    if reduce_transparency {
        q
    } else {
        q.with_glass_rim()
    }
}

/// Petit cadenas vectoriel net dessiné en quads (aucune dépendance glyphe/emoji).
pub(crate) fn draw_padlock(p: &mut Painter, x: f32, y: f32, color: Color) {
    // Anse arrondie
    p.push_quad(
        Quad::rounded(x + 2.0, y, 5.0, 5.5, Color::TRANSPARENT, 2.5).with_border(color, 1.2),
    );
    // Corps
    p.push_quad(
        Quad::rounded(x, y + 4.5, 9.0, 6.5, Color::TRANSPARENT, 1.8).with_border(color, 1.2),
    );
}

/// Punaise géométrique dessinée en quads pour le bouton Épingle.
fn draw_pin_icon(p: &mut Painter, rc: Rect, color: Color) {
    let cx = rc.x + rc.width * 0.5;
    let cy = rc.y + rc.height * 0.5;
    // Tête haute
    p.quad(r(cx - 3.5, cy - 5.5, 7.0, 2.0), color, 1.0);
    // Corps
    p.quad(r(cx - 2.25, cy - 3.5, 4.5, 4.0), color, 0.8);
    // Collerette
    p.quad(r(cx - 5.0, cy + 0.5, 10.0, 2.0), color, 1.0);
    // Pointe
    p.quad(r(cx - 0.75, cy + 2.5, 1.5, 4.5), color, 0.75);
}

enum BubbleContent<'a> {
    Glyph(&'a str, Color),
    Icon(QuadIcon, Color),
}

fn draw_compact_bubble(
    p: &mut Painter,
    input: &RenderInput<'_>,
    m: &CompactMetrics,
    rc: Rect,
    content: BubbleContent<'_>,
    action: Option<UiAction>,
    out: &mut FrameOutput,
) {
    let pal = p.pal;
    let alpha = m.detail_alpha;
    let interactive = m.bubbles_interactive;
    let hovered = interactive && action.as_ref().is_some_and(|a| p.is_hovered(a));
    let fill = compact_glass_fill(input, hovered, alpha);
    let border = compact_glass_border(input, pal, alpha);
    let shadow = pal.shadow.with_alpha(pal.shadow.a * 0.75 * alpha);
    p.push_quad(glass_quad(
        input.ui.reduce_transparency,
        rc,
        fill,
        16.0,
        border,
        (shadow, 14.0, 4.0),
    ));
    match content {
        BubbleContent::Glyph(glyph, color) => {
            p.centered(
                rc,
                glyph,
                14.0,
                color.with_alpha(color.a * alpha),
                FontWeight::Medium,
            );
        }
        BubbleContent::Icon(icon, color) => {
            p.vector_icon(rc, icon, 16.0, 1.65, color.with_alpha(color.a * alpha));
        }
    }
    if interactive {
        p.hit(rc, action.unwrap_or(UiAction::NoOp));
        out.floating_hit_regions.push((rc, 16.0));
        out.floating_backdrop_regions.push((rc, 16.0));
    }
}

fn draw_compact_chrome(
    p: &mut Painter,
    input: &RenderInput<'_>,
    w: f32,
    h: f32,
    m: &CompactMetrics,
    has_overlay: bool,
    out: &mut FrameOutput,
) {
    let pal = p.pal;
    let settings = &input.browser.settings;
    let tab = input.browser.active_tab_meta();

    // 2. Bulles circulaires gauche (<, ↻/×) et droite (⋯).
    if m.show_bubbles {
        let can_back = tab.is_some_and(|t| t.can_go_back);
        let back_color = if can_back {
            pal.text_secondary
        } else {
            pal.text_muted.with_alpha(DISABLED_ALPHA)
        };
        draw_compact_bubble(
            p,
            input,
            m,
            m.back_rect,
            BubbleContent::Icon(QuadIcon::Back, back_color),
            can_back.then_some(UiAction::GoBack),
            out,
        );

        let loading = tab.is_some_and(|t| t.is_loading);
        let (reload_icon, reload_action) = if loading {
            (QuadIcon::Stop, UiAction::StopLoading)
        } else {
            (QuadIcon::Reload, UiAction::Reload)
        };
        draw_compact_bubble(
            p,
            input,
            m,
            m.reload_rect,
            BubbleContent::Icon(reload_icon, pal.text_secondary),
            Some(reload_action),
            out,
        );

        draw_compact_bubble(
            p,
            input,
            m,
            m.dots_rect,
            BubbleContent::Glyph("⋯", pal.text_secondary),
            Some(UiAction::ToggleMenu),
            out,
        );
        if input.ui.update_status.has_actionable_update() && m.bubbles_interactive {
            p.quad(
                r(
                    m.dots_rect.x + m.dots_rect.width - 7.0,
                    m.dots_rect.y + 1.0,
                    7.0,
                    7.0,
                ),
                pal.accent,
                3.5,
            );
        }
    }

    // 3. Pilule URL centrale (complète ou pastille réduite domaine).
    let pill = m.pill_rect;
    let pill_r = pill.height * 0.5;
    out.floating_hit_regions.push((pill, pill_r));
    out.floating_backdrop_regions.push((pill, pill_r));

    if !input.ui.omnibox_open || input.ui.omnibox_from_newtab {
        let is_reduced = m.pill_anim > 0.5;
        let pill_action = if is_reduced {
            UiAction::ExpandCompactPill
        } else {
            UiAction::OpenOmnibox
        };
        let hovered = p.is_hovered(&pill_action);
        let fill = compact_glass_fill(input, hovered, 1.0);
        let border = compact_glass_border(input, pal, 1.0);
        let shadow = pal
            .shadow
            .with_alpha(pal.shadow.a * lerp(0.95, 0.75, m.pill_anim));
        p.push_quad(glass_quad(
            input.ui.reduce_transparency,
            pill,
            fill,
            pill_r,
            border,
            (shadow, 18.0, 5.0),
        ));
        p.hit(pill, pill_action);

        // Étoile favori à droite (s'efface en pastille réduite).
        if m.detail_alpha > 0.02 && pill.width >= 120.0 {
            let star = r(
                pill.x + pill.width - 32.0,
                pill.y + (pill.height - 26.0) * 0.5,
                26.0,
                26.0,
            );
            draw_bookmark_star(p, input, star, m.detail_alpha, m.bubbles_interactive);
        }

        // Contenu central de la pilule : marges symétriques (réserve l'étoile à droite tout en gardant le texte centré).
        let side_pad = if pill.width >= 120.0 {
            lerp(36.0, 12.0, m.pill_anim)
        } else {
            12.0
        };
        let cx_left = pill.x + side_pad;
        let avail_w = (pill.width - 2.0 * side_pad).max(0.0);
        let font = lerp(13.0, 12.5, m.pill_anim);

        if m.is_newtab {
            let placeholder = omnibox::address_placeholder(input);
            let icon_w = if avail_w >= 80.0 { 20.0 } else { 0.0 };
            let text_max_w = (avail_w - icon_w).max(0.0);
            let shown = truncate(&placeholder, (text_max_w / (font * 0.56)).max(1.0) as usize);
            let text_w = approx_text_width(&shown, font).min(text_max_w);
            let total_w = icon_w + text_w;
            let start_x = cx_left + ((avail_w - total_w) * 0.5).max(0.0);
            if icon_w > 0.0 {
                p.magnifier(start_x, pill.y + (pill.height - 15.0) * 0.5, pal.text_muted);
            }
            if text_max_w >= 8.0 {
                p.label(
                    r(start_x + icon_w, pill.y, text_max_w, pill.height),
                    &shown,
                    font,
                    pal.text_muted,
                );
            }
        } else {
            let url = tab.map_or("", |t| t.url.as_str());
            let du = split_display_url(url);
            let domain_raw = if du.domain.is_empty() {
                short_host(url)
            } else {
                du.domain
            };
            let lock_w = if du.is_https && avail_w >= 40.0 {
                15.0
            } else {
                0.0
            };
            let max_domain_w = (avail_w - lock_w).max(0.0);
            let domain = truncate(
                &domain_raw,
                (max_domain_w / (font * 0.56)).max(1.0) as usize,
            );
            let domain_w = approx_text_width(&domain, font).min(max_domain_w);

            let rem_w = (avail_w - lock_w - domain_w).max(0.0);
            let show_path = m.detail_alpha > 0.02 && !du.path.is_empty() && rem_w >= 14.0;
            let path = if show_path {
                truncate(&du.path, (rem_w / (font * 0.56)).max(1.0) as usize)
            } else {
                String::new()
            };
            let path_w = if show_path {
                approx_text_width(&path, font).min(rem_w)
            } else {
                0.0
            };
            let total_w = lock_w + domain_w + path_w;
            let start_x = cx_left + ((avail_w - total_w) * 0.5).max(0.0);

            if lock_w > 0.0 {
                draw_padlock(
                    p,
                    start_x,
                    pill.y + (pill.height - 11.0) * 0.5,
                    pal.text_muted,
                );
            }
            if domain_w >= 4.0 {
                p.text_ex(
                    r(
                        start_x + lock_w,
                        pill.y,
                        (domain_w + 4.0).min(max_domain_w),
                        pill.height,
                    ),
                    &domain,
                    font,
                    pal.text_primary,
                    FontWeight::Medium,
                    TextAlign::Left,
                );
            }
            if show_path && path_w >= 4.0 {
                p.label(
                    r(start_x + lock_w + domain_w, pill.y, rem_w, pill.height),
                    &path,
                    font,
                    pal.text_muted.with_alpha(m.detail_alpha),
                );
            }
        }

        // Barre de progression fine en bas de la pilule pendant le chargement.
        if tab.is_some() && input.ui.load_progress > 0.0 && input.ui.load_progress_alpha > 0.0 {
            let pad = pill_r * 0.7;
            let max_pw = (pill.width - 2.0 * pad).max(0.0);
            let pw = max_pw * input.ui.load_progress.clamp(0.05, 1.0);
            p.quad(
                r(pill.x + pad, pill.y + pill.height - 2.5, pw, 2.0),
                pal.accent_bright
                    .with_alpha(pal.accent_bright.a * input.ui.load_progress_alpha),
                1.0,
            );
        }
    }

    // 4. Zones de maintien de survol pour la barre d'onglets révélée.
    let bar_left = if m.show_bubbles {
        m.back_rect.x
    } else {
        pill.x
    };
    let bar_right = if m.show_bubbles {
        m.dots_rect.x + m.dots_rect.width
    } else {
        pill.x + pill.width
    };
    out.compact_hover_keep_rects.push(r(
        (bar_left - 6.0).max(0.0),
        0.0,
        (bar_right - bar_left + 12.0).min(w),
        pill.y + pill.height + 6.0,
    ));
    // 5. Bandeau astuce premier lancement en bas au centre, sans masquer les bandeaux ni le panneau docké.
    // Le gestionnaire d'extensions occupe tout le contenu (consentement, pagination) : l'astuce,
    // qui n'est qu'un affichage différé, ne le recouvre pas ; la préférence reste inchangée.
    let docked_ui = input.ui.find_open
        || input.ui.pending_password.is_some()
        || input.ui.customize_open
        || extensions_manager_visible(input);
    if !settings.compact_hint_dismissed
        && !has_overlay
        && !docked_ui
        && input.ui.toast.is_none()
        && w >= 240.0
        && h >= 120.0
    {
        draw_compact_hint(p, input, w, h, out);
    }
}

fn draw_compact_tab_bar(
    p: &mut Painter,
    input: &RenderInput<'_>,
    w: f32,
    tabs_anim: f32,
    out: &mut FrameOutput,
) {
    let pal = p.pal;
    let settings = &input.browser.settings;
    let alpha = tabs_anim.clamp(0.0, 1.0);
    let y0 = -(1.0 - alpha) * TAB_BAR_H;
    let bar_full = r(0.0, y0, w, TAB_BAR_H);

    let bg = compact_tab_bar_fill(input, pal, alpha);
    let shadow = if settings.compact_tabs_pinned {
        Color::TRANSPARENT
    } else {
        pal.shadow.with_alpha(pal.shadow.a * 0.7 * alpha)
    };
    let q = Quad::rounded(
        bar_full.x,
        bar_full.y,
        bar_full.width,
        bar_full.height,
        bg,
        0.0,
    )
    .with_shadow(
        shadow,
        if settings.compact_tabs_pinned {
            0.0
        } else {
            16.0
        },
        4.0,
    );
    p.push_quad(if input.ui.reduce_transparency {
        q
    } else {
        q.with_glass_rim()
    });
    p.quad(
        r(0.0, y0 + TAB_BAR_H - 1.0, w, 1.0),
        pal.border.with_alpha(alpha),
        0.0,
    );
    p.hit(bar_full, UiAction::StartWindowDrag);

    let visible_h = (TAB_BAR_H + y0).max(0.0);
    if visible_h > 0.0 {
        let vis = r(0.0, 0.0, w, visible_h);
        out.floating_hit_regions.push((vis, 0.0));
        out.floating_backdrop_regions.push((vis, 0.0));
    }

    let left = match input.platform {
        PlatformChrome::MacOs => MAC_TRAFFIC_LIGHTS_W,
        PlatformChrome::Windows => 8.0,
    };
    let win_ctrl_w = match input.platform {
        PlatformChrome::MacOs => 0.0,
        PlatformChrome::Windows => 3.0 * WIN_BTN_H,
    };
    let pin_w = 28.0;
    let pin_x = match input.platform {
        PlatformChrome::MacOs => (w - 12.0 - pin_w).max(left),
        PlatformChrome::Windows => (w - win_ctrl_w - 8.0 - pin_w).max(left),
    };
    let usable = (pin_x - left - 4.0).max(0.0);
    let button = split_button_rect(left, usable, y0, TAB_BAR_H);
    let tabs_end = button.map_or(pin_x - 8.0, |button| button.x - 4.0);
    let bar = r(left.min(w), y0, tabs_end - left, TAB_BAR_H);
    out.tab_bar_rect = bar;
    draw_horizontal_tabs(p, input, bar, alpha, out);
    if let Some(button) = button {
        split_ui::draw_split_button(p, input, button, alpha, out);
    }

    // Bouton Épingle à droite.
    let pin_rc = r(pin_x, y0 + (TAB_BAR_H - 28.0) * 0.5, pin_w, 28.0);
    let pin_action = UiAction::ToggleCompactTabsPinned;
    if settings.compact_tabs_pinned {
        p.quad(pin_rc, pal.accent_soft.with_alpha(alpha), 8.0);
    } else if p.is_hovered(&pin_action) {
        p.quad(pin_rc, pal.surface_hover.with_alpha(alpha), 8.0);
    }
    let pin_color = if settings.compact_tabs_pinned {
        pal.accent_text.with_alpha(alpha)
    } else if p.is_hovered(&pin_action) {
        pal.text_primary.with_alpha(alpha)
    } else {
        pal.text_secondary.with_alpha(alpha)
    };
    draw_pin_icon(p, pin_rc, pin_color);
    p.hit(pin_rc, pin_action);

    if input.platform == PlatformChrome::Windows {
        draw_window_controls(p, w, y0, WIN_BTN_H.min(w / 3.0), TAB_BAR_H);
    }
}

/// Onglet simple, identique dans les trois dispositions ; `alpha` suit la barre compacte.
#[allow(clippy::too_many_arguments)]
fn draw_tab(
    p: &mut Painter,
    input: &RenderInput<'_>,
    tab: &TabMeta,
    rc: Rect,
    hit_rc: Rect,
    compact: bool,
    show_close: bool,
    alpha: f32,
) {
    let pal = p.pal;
    let active = input.browser.active_tab == Some(tab.id);
    let action = UiAction::ActivateTab(tab.id);
    if input.ui.split_selected_tabs.contains(&tab.id) {
        split_ui::draw_selected_tab(p, rc, 10.0, alpha);
    } else if input.ui.dragging_tab == Some(tab.id) {
        p.bordered(
            rc,
            pal.surface_hover.with_alpha(0.65 * alpha),
            10.0,
            pal.accent_bright.with_alpha(alpha),
        );
    } else if active {
        let ind = input.ui.motion.tab_indicator.clamp(0.0, 1.0);
        p.push_quad(
            Quad::rounded(
                rc.x,
                rc.y,
                rc.width,
                rc.height,
                pal.surface.with_alpha(alpha * ind),
                10.0,
            )
            .with_border(pal.border.with_alpha(alpha * ind), 1.0)
            .with_shadow(
                pal.shadow.with_alpha(pal.shadow.a * 0.45 * alpha * ind),
                8.0,
                2.0,
            ),
        );
        if rc.width >= 16.0 {
            p.quad(
                r(rc.x + 8.0, rc.y + rc.height - 2.0, rc.width - 16.0, 2.0),
                pal.accent.with_alpha(alpha * ind),
                1.0,
            );
        }
    } else if p.is_hovered(&action) {
        p.quad(rc, pal.surface_hover.with_alpha(0.8 * alpha), 10.0);
    }
    p.hit(hit_rc, action);

    let is_pip = input.ui.pip_tab == Some(tab.id);
    if compact && is_pip && rc.width >= 14.0 {
        let icon_x = if show_close {
            4.0
        } else {
            (rc.width - 14.0) / 2.0
        };
        draw_pip_icon(
            p,
            rc.x + icon_x,
            rc.y + (rc.height - 10.0) / 2.0,
            14.0,
            10.0,
            pal.accent.with_alpha(alpha),
        );
    } else if rc.width >= 22.0 {
        let icon_x = if !compact {
            10.0
        } else if show_close {
            4.0
        } else {
            (rc.width - 16.0) / 2.0
        };
        tab_icon_alpha(
            p,
            tab,
            r(rc.x + icon_x, rc.y + (rc.height - 16.0) / 2.0, 16.0, 16.0),
            alpha,
        );
    }
    if !compact {
        let title_w = (rc.width - if is_pip { 78.0 } else { 60.0 }).max(0.0);
        let color = if active {
            pal.text_primary
        } else {
            pal.text_secondary
        }
        .with_alpha(alpha);
        let weight = if active {
            FontWeight::Medium
        } else {
            FontWeight::Regular
        };
        p.text_ex(
            r(rc.x + 34.0, rc.y, title_w, rc.height),
            &truncate(&tab_title(tab), (title_w / 7.0) as usize),
            12.5,
            color,
            weight,
            TextAlign::Left,
        );
        if is_pip {
            draw_pip_icon(
                p,
                rc.x + rc.width - 41.0,
                rc.y + (rc.height - 10.0) / 2.0,
                14.0,
                10.0,
                pal.accent.with_alpha(alpha),
            );
        }
    }
    if show_close {
        let right = if compact { 22.0 } else { 24.0 };
        let close_rc = r(
            rc.x + rc.width - right,
            rc.y + (rc.height - 20.0) / 2.0,
            20.0,
            20.0,
        );
        p.icon_button_alpha(
            close_rc,
            "×",
            pal.text_muted,
            alpha,
            UiAction::CloseTab(tab.id),
        );
    }
}

fn draw_compact_hint(
    p: &mut Painter,
    input: &RenderInput<'_>,
    w: f32,
    h: f32,
    out: &mut FrameOutput,
) {
    let sc = menu::compact_tabs_shortcut(input.platform);
    let ok_w = 34.0;
    // Phrase la plus complète qui tient dans la fenêtre.
    let msg = [
        format!("↑  Approchez la souris du haut de la fenêtre pour voir vos onglets · {sc}"),
        format!("↑  Souris en haut de la fenêtre : voir vos onglets · {sc}"),
    ]
    .into_iter()
    .find(|msg| approx_text_width(msg, 12.5) + ok_w + 42.0 <= w - 24.0)
    .unwrap_or_else(|| "↑  Souris en haut : voir vos onglets".to_string());
    let total_w = (approx_text_width(&msg, 12.5) + ok_w + 42.0)
        .min(w - 24.0)
        .max(160.0);
    let hint = r(((w - total_w) * 0.5).round(), h - 54.0, total_w, 38.0);
    let (bg, border, fg) = {
        let light = ThemePalette::for_theme(ResolvedTheme::Light);
        let dark = ThemePalette::for_theme(ResolvedTheme::Dark);
        match input.theme {
            ResolvedTheme::Light => (
                light.text_primary.with_alpha(0.94),
                dark.on_close_hover.with_alpha(0.10),
                dark.text_primary,
            ),
            ResolvedTheme::Dark => (
                dark.badge_bg.with_alpha(0.96),
                p.pal.border_strong,
                dark.text_primary,
            ),
        }
    };
    p.push_quad(
        Quad::rounded(hint.x, hint.y, hint.width, hint.height, bg, Radius::LG)
            .with_border(border, 1.0)
            .with_shadow(p.pal.shadow, 20.0, 6.0),
    );
    p.hit(hint, UiAction::NoOp);

    let text_w = (hint.width - ok_w - 30.0).max(0.0);
    if text_w >= 20.0 {
        p.label(
            r(hint.x + 14.0, hint.y, text_w, hint.height),
            &truncate(&msg, (text_w / 6.9).ceil() as usize),
            12.5,
            fg,
        );
    }
    let ok = r(
        hint.x + hint.width - ok_w - 10.0,
        hint.y + 4.0,
        ok_w,
        hint.height - 8.0,
    );
    if p.is_hovered(&UiAction::DismissCompactHint) {
        p.quad(ok, fg.with_alpha(0.14), Radius::SM);
    }
    p.centered(ok, "OK", 12.5, fg, FontWeight::SemiBold);
    p.quad(
        r(ok.x + 7.0, ok.y + ok.height - 6.0, ok.width - 14.0, 1.0),
        fg,
        0.0,
    );
    p.hit(ok, UiAction::DismissCompactHint);

    out.floating_hit_regions.push((hint, 12.0));
    out.floating_backdrop_regions.push((hint, 12.0));
}

const FIND_BAR_H: f32 = 38.0;
const PASSWORD_BAR_H: f32 = 42.0;

/// Bandeau de recherche dans la page, docké sous la chrome (`panel` = `FIND_BAR_H` de haut).
fn draw_find_bar(p: &mut Painter, input: &RenderInput<'_>, panel: Rect) {
    let pal = p.pal;
    p.quad(panel, pal.toolbar_bg, 0.0);
    p.separator_h(panel.x, panel.y + panel.height - 1.0, panel.width);
    p.hit(panel, UiAction::NoOp);
    let mut inner = p.layer();
    inner.magnifier(
        panel.x + 14.0,
        panel.y + (panel.height - 15.0) / 2.0,
        pal.text_muted,
    );
    let q = &input.ui.find_query;
    let counter = input
        .ui
        .find_results
        .filter(|_| !q.is_empty())
        .map(|(cur, total)| {
            let label = format!("{cur} / {total}");
            let width = (approx_text_width(&label, 12.0) + 12.0).max(62.0);
            let color = if total == 0 {
                pal.accent_text
            } else {
                pal.text_secondary
            };
            (label, width, color)
        });
    let counter_width = counter.as_ref().map_or(0.0, |(_, width, _)| *width);
    let field_width = (panel.width - 38.0 - counter_width - 3.0 * 28.0 - 12.0).clamp(60.0, 420.0);
    let field = r(panel.x + 38.0, panel.y + 5.0, field_width, 28.0);
    text_field(
        &mut inner,
        field,
        q,
        "Rechercher dans la page",
        FieldFocus::new(true, input.ui),
        UiAction::OpenFindInPage,
    );
    if let Some((label, width, color)) = counter {
        let rect = r(field.x + field.width + 4.0, field.y, width, field.height);
        inner.text_ex(
            rect,
            &label,
            12.0,
            color,
            FontWeight::Regular,
            TextAlign::Right,
        );
    }
    let bx = field.x + field.width + counter_width + 6.0;
    let by = panel.y + 5.0;
    inner.icon_button(
        r(bx, by, 28.0, 28.0),
        "▲",
        pal.text_secondary,
        UiAction::FindPrev,
    );
    inner.icon_button(
        r(bx + 28.0, by, 28.0, 28.0),
        "▼",
        pal.text_secondary,
        UiAction::FindNext,
    );
    inner.icon_button(
        r(bx + 56.0, by, 28.0, 28.0),
        "×",
        pal.text_secondary,
        UiAction::CloseFindInPage,
    );
    inner.multiply_alpha(input.ui.motion.find_bar.clamp(0.0, 1.0));
    p.append(inner);
}

/// Bannière « Enregistrer le mot de passe ? » dockée sous la chrome.
fn draw_pending_password(
    p: &mut Painter,
    pending: &crate::state::PendingPassword,
    panel: Rect,
    progress: f32,
) {
    let pal = p.pal;
    p.quad(panel, pal.surface, 0.0);
    p.separator_h(panel.x, panel.y + panel.height - 1.0, panel.width);
    p.hit(panel, UiAction::NoOp);
    let mut inner = p.layer();
    let bh = 28.0;
    let by = panel.y + (panel.height - bh) / 2.0;
    let ok = r(panel.x + panel.width - 12.0 - 100.0, by, 100.0, bh);
    let later = r(ok.x - 8.0 - 84.0, by, 84.0, bh);
    let msg = format!(
        "Enregistrer le mot de passe pour {} · {} ?",
        pending.username,
        short_host(&pending.origin)
    );
    let tw = (later.x - panel.x - 28.0).max(0.0);
    inner.text_ex(
        r(panel.x + 16.0, panel.y, tw, panel.height),
        &truncate(&msg, (tw / 7.0) as usize),
        13.0,
        pal.text_primary,
        FontWeight::Medium,
        imagine_gpu::TextAlign::Left,
    );
    small_button(
        &mut inner,
        later,
        "Plus tard",
        UiAction::DismissPendingPassword,
    );
    accent_button(&mut inner, ok, "Enregistrer", UiAction::SavePendingPassword);
    inner.multiply_alpha(progress.clamp(0.0, 1.0));
    p.append(inner);
}

fn draw_toast(
    p: &mut Painter,
    input: &RenderInput<'_>,
    toast: &ToastMessage,
    content_rect: Rect,
    compact_metrics: Option<&CompactMetrics>,
) -> Option<(Rect, Rect)> {
    let area = if content_rect.width >= 32.0 && content_rect.height >= 20.0 {
        content_rect
    } else {
        r(0.0, 0.0, input.width.max(1.0), input.height.max(1.0))
    };
    if area.width < 32.0 {
        return None;
    }
    let pal = p.pal;
    let progress = input.ui.motion.toast.clamp(0.0, 1.0);
    let pad_x = 12.0;
    let chip_size = 20.0;
    let gap = 8.0;
    let max_w = (area.width - 24.0).max(120.0).min(area.width);
    let natural_w = pad_x * 2.0 + chip_size + gap + safe_text_width(&toast.text, 12.5) + 4.0;
    let tw = natural_w.max(140.0).min(max_w);
    let inner_text_w = (tw - pad_x * 2.0 - chip_size - gap).max(24.0);
    let lines = dialog::clamp_lines(dialog::wrap_text(&toast.text, inner_text_w, 12.5), 2);
    let single_line = lines.len() <= 1;
    let th = if single_line {
        36.0
    } else {
        (16.0 + lines.len() as f32 * 16.0).max(48.0)
    }
    .min(area.height.max(28.0));

    let base_top = if let Some(m) = compact_metrics {
        if input.browser.active_split_group().is_none() {
            (m.pill_rect.y + m.pill_rect.height + 10.0).max(area.y + 12.0)
        } else {
            area.y + 12.0
        }
    } else {
        area.y + 12.0
    };
    let max_top = (area.y + area.height - th - 4.0).max(area.y);
    let rest_y = base_top.min(max_top).round();
    let rest_x = (area.x + (area.width - tw) * 0.5).round();
    let rest_rc = r(rest_x, rest_y, tw, th);
    let slide_y = if input.overlay_opaque {
        0.0
    } else {
        -((1.0 - progress) * 6.0).round()
    };
    let rc = r(
        rest_rc.x,
        rest_rc.y + slide_y,
        rest_rc.width,
        rest_rc.height,
    );
    let fixed_envelope = r(
        rest_rc.x,
        (rest_rc.y - 6.0).max(0.0),
        rest_rc.width,
        rest_rc.height + 6.0,
    );

    let (chip_bg, chip_fg, border) = match toast.tone {
        ToastTone::Info => (
            pal.accent_soft,
            pal.text_primary,
            pal.accent.with_alpha(0.40),
        ),
        ToastTone::Success => (pal.success_soft, pal.success, pal.success.with_alpha(0.45)),
        ToastTone::Warning => (pal.badge_bg, pal.warning, pal.warning.with_alpha(0.55)),
        ToastTone::Error => (pal.danger_bg, pal.on_danger, pal.danger.with_alpha(0.55)),
    };
    let bg = pal.overlay_bg.with_alpha(pal.overlay_bg.a * progress);
    let bd = border.with_alpha(border.a * progress);
    let shadow = pal.shadow.with_alpha(pal.shadow.a * progress);
    p.push_quad(
        Quad::rounded(rc.x, rc.y, rc.width, rc.height, bg, 14.0)
            .with_border(bd, 1.0)
            .with_shadow(shadow, 24.0, 8.0),
    );
    let chip = r(
        rc.x + pad_x,
        rc.y + (rc.height - chip_size) * 0.5,
        chip_size,
        chip_size,
    );
    p.quad(chip, chip_bg.with_alpha(chip_bg.a * progress), Radius::FULL);
    p.centered(
        chip,
        toast.tone.symbol(),
        11.5,
        chip_fg.with_alpha(chip_fg.a * progress),
        FontWeight::Bold,
    );

    let tx = chip.x + chip_size + gap;
    let text_color = pal.text_primary.with_alpha(pal.text_primary.a * progress);
    if single_line {
        let shown = lines.first().map_or("", String::as_str);
        p.text_ex(
            r(tx, rc.y, inner_text_w, rc.height),
            shown,
            12.5,
            text_color,
            FontWeight::Medium,
            TextAlign::Left,
        );
    } else {
        let body = lines.join("\n");
        let text = TextSpan::new(
            tx,
            rc.y + 8.0,
            inner_text_w,
            (rc.height - 16.0).max(16.0),
            body,
            12.5,
            text_color,
        )
        .with_line_height(16.0)
        .with_weight(FontWeight::Medium)
        .with_align(TextAlign::Left)
        .multiline();
        p.list.push_text(text);
    }
    Some((rc, fixed_envelope))
}

const MENU_W: f32 = 248.0;
const MENU_ITEM_H: f32 = 30.0;

const MENU_PAD_Y: f32 = 6.0;
const CTX_SEP_H: f32 = 7.0;
const CTX_SPLIT_HEADING_H: f32 = 20.0;
const MENU_MARGIN: f32 = 8.0;

fn context_menu_height(menu: &ContextMenuState) -> f32 {
    let seps = menu
        .items
        .iter()
        .enumerate()
        .filter(|(i, it)| *i > 0 && it.separator_before)
        .count();
    let heading = if context_split_start(menu).is_some() {
        CTX_SPLIT_HEADING_H
    } else {
        0.0
    };
    2.0 * MENU_PAD_Y + menu.items.len() as f32 * MENU_ITEM_H + seps as f32 * CTX_SEP_H + heading
}

fn context_split_start(menu: &ContextMenuState) -> Option<usize> {
    menu.items
        .iter()
        .position(|item| matches!(item.action, UiAction::SplitTabWithActive { .. }))
}

fn menu_width(w: f32) -> f32 {
    MENU_W.min((w - 2.0 * MENU_MARGIN).max(120.0))
}

fn menu_height(natural_height: f32, h: f32) -> f32 {
    natural_height.min(if h > 2.0 * MENU_MARGIN {
        h - 2.0 * MENU_MARGIN
    } else {
        h
    })
}

fn menu_position(position: f32, size: f32, extent: f32) -> f32 {
    let upper = (extent - size - MENU_MARGIN).max(0.0);
    clamp_safe(position, MENU_MARGIN.min(upper), upper)
}

pub(crate) fn context_menu_rect(menu: &ContextMenuState, w: f32, h: f32) -> Rect {
    let mw = menu_width(w);
    let mh = menu_height(context_menu_height(menu), h);
    r(
        menu_position(menu.x, mw, w),
        menu_position(menu.y, mh, h),
        mw,
        mh,
    )
}

fn draw_context_menu(p: &mut Painter, menu: &ContextMenuState, panel: Rect) {
    let pal = p.pal;
    p.push_quad(
        Quad::rounded(
            panel.x,
            panel.y,
            panel.width,
            panel.height,
            pal.overlay_bg,
            12.0,
        )
        .with_border(pal.border_strong, 1.0)
        .with_shadow(pal.shadow, 24.0, 8.0),
    );
    p.hit(panel, UiAction::NoOp);
    let scale = panel.height / context_menu_height(menu);
    let mut y = panel.y + MENU_PAD_Y * scale;
    let font_size = 13.0_f32.min(MENU_ITEM_H * scale - 2.0);
    let split_start = context_split_start(menu);
    for (i, item) in menu.items.iter().enumerate() {
        if i > 0 && item.separator_before {
            let sep_h = CTX_SEP_H * scale;
            if sep_h >= 1.0 {
                p.separator_h(
                    panel.x + 12.0,
                    y + (sep_h / 2.0).floor(),
                    panel.width - 24.0,
                );
            }
            y += sep_h;
        }
        if split_start == Some(i) {
            let heading = r(
                panel.x + 16.0,
                y,
                panel.width - 32.0,
                CTX_SPLIT_HEADING_H * scale,
            );
            p.text_ex(
                heading,
                "Ouvrir en vue partagée",
                TypeScale::CAPTION.size,
                pal.text_secondary,
                FontWeight::SemiBold,
                TextAlign::Left,
            );
            y += heading.height;
        }
        let row = r(panel.x + 6.0, y, panel.width - 12.0, MENU_ITEM_H * scale);
        let enabled = !item.disabled;
        if enabled && p.is_hovered(&item.action) {
            p.quad(row, pal.overlay_selected, 7.0);
        }
        let color = match (enabled, item.action.is_deletion()) {
            (false, _) => pal.text_muted,
            (true, true) => pal.danger,
            (true, false) => pal.text_primary,
        };
        let sc_w = item
            .shortcut
            .as_ref()
            .map_or(0.0, |s| safe_text_width(s, 12.0) + 8.0);
        if font_size >= 8.0 {
            let mut indent = 10.0;
            if let UiAction::SplitTabWithActive { edge, .. } = item.action {
                let icon = r(
                    row.x + indent,
                    row.y + (row.height - 14.0) / 2.0,
                    16.0,
                    14.0,
                );
                split_ui::draw_edge_icon(p, icon, edge, enabled);
                indent += 22.0;
            }
            let label_w = (row.width - indent - 10.0 - sc_w).max(0.0);
            p.label(
                r(row.x + indent, row.y, label_w, row.height),
                &truncate(&item.label, (label_w / 7.0) as usize),
                font_size,
                color,
            );
            if let Some(sc) = &item.shortcut {
                p.text_ex(
                    r(row.x + row.width - 10.0 - sc_w, row.y, sc_w, row.height),
                    sc,
                    font_size.min(12.0),
                    pal.text_muted,
                    FontWeight::Regular,
                    TextAlign::Right,
                );
            }
        }
        if enabled && font_size >= 8.0 {
            p.hit(row, item.action.clone());
        }
        y += row.height;
    }
}

// ───────────────────────────── Onglets ─────────────────────────────

pub(crate) fn tab_icon(p: &mut Painter, tab: &TabMeta, rc: Rect) {
    tab_icon_alpha(p, tab, rc, 1.0);
}

pub(crate) fn tab_icon_alpha(p: &mut Painter, tab: &TabMeta, rc: Rect, alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    let has_favicon = tab.engine != EngineKind::Native && tab.favicon.is_some();
    let has_image = tab.engine == EngineKind::Native || has_favicon;
    if tab.engine == EngineKind::Native {
        p.image_alpha(rc, imagine_gpu::ImageId::Mascot, a);
    } else if has_favicon {
        p.image_alpha(rc, imagine_gpu::ImageId::Favicon(tab.id.0), a);
    } else {
        let m = if tab.monogram.is_empty() {
            "?"
        } else {
            tab.monogram.as_str()
        };
        p.monogram_alpha(rc, m, 9.5, a);
    }
    if tab.is_loading {
        let ring = r(rc.x - 2.5, rc.y - 2.5, rc.width + 5.0, rc.height + 5.0);
        let c = p.pal.accent_bright.with_alpha(p.pal.accent_bright.a * a);
        p.push_quad(
            Quad::rounded(
                ring.x,
                ring.y,
                ring.width,
                ring.height,
                Color::TRANSPARENT,
                ring.width / 2.0,
            )
            .with_border(c, 1.5)
            .after_images(has_image),
        );
    }
    // Pastille discrète : épinglé / hiberné.
    let dot = if tab.protection.pinned {
        Some(p.pal.accent_bright)
    } else if tab.lifecycle == Lifecycle::Hibernated {
        Some(p.pal.text_muted)
    } else {
        None
    };
    if let Some(c) = dot {
        let bg = p.pal.chrome_bg.with_alpha(p.pal.chrome_bg.a * a);
        let fg = c.with_alpha(c.a * a);
        let right = rc.x + rc.width;
        let bottom = rc.y + rc.height;
        p.push_quad(
            Quad::rounded(right - 6.0, bottom - 6.0, 8.0, 8.0, bg, 4.0).after_images(has_image),
        );
        p.push_quad(
            Quad::rounded(right - 5.0, bottom - 5.0, 6.0, 6.0, fg, 3.0).after_images(has_image),
        );
    }
}

pub(crate) fn tab_title(tab: &TabMeta) -> String {
    if !tab.title.is_empty() {
        return tab.title.clone();
    }
    let internal = tab.url.is_empty() || InternalPage::from_url(&tab.url).is_some();
    if internal {
        return if tab.is_loading {
            "Chargement…".to_string()
        } else {
            "Nouvel onglet".to_string()
        };
    }
    let host = short_host(&tab.url);
    if host.is_empty() {
        "Chargement…".to_string()
    } else {
        host
    }
}

pub(crate) fn draw_window_controls(p: &mut Painter, right: f32, top: f32, bw: f32, bh: f32) {
    let pal = p.pal;
    let x0 = right - 3.0 * bw;
    for (idx, glyph, action, is_close) in [
        (0.0, "—", UiAction::WindowMinimize, false),
        (1.0, "□", UiAction::WindowMaximize, false),
        (2.0, "×", UiAction::WindowClose, true),
    ] {
        let rc = r(x0 + idx * bw, top, bw, bh);
        let hovered = p.is_hovered(&action);
        let pressed = p.is_pressed(&action);
        let (bg, fg) = if is_close {
            if pressed {
                (pal.close_hover_bg.with_alpha(0.88), pal.on_close_hover)
            } else if hovered {
                (pal.close_hover_bg, pal.on_close_hover)
            } else {
                (Color::TRANSPARENT, pal.text_secondary)
            }
        } else if pressed {
            (pal.state_pressed, pal.text_primary)
        } else if hovered {
            (pal.state_hover, pal.text_primary)
        } else {
            (Color::TRANSPARENT, pal.text_secondary)
        };
        if bg.a > 0.0 {
            p.quad(rc, bg, 0.0);
        }
        p.centered(rc, glyph, 14.0, fg, FontWeight::Medium);
        p.hit(rc, action);
    }
}

fn visible_range(total: usize, active: usize, capacity: usize) -> Range<usize> {
    let count = total.min(capacity);
    let start = active.saturating_sub(count / 2).min(total - count);
    start..start + count
}

struct TabRun<'a> {
    indexes: Range<usize>,
    group: Option<&'a SplitGroup>,
}

fn tab_runs(browser: &BrowserState) -> Vec<TabRun<'_>> {
    let mut runs: Vec<TabRun<'_>> = Vec::new();
    for (index, tab) in browser.tabs.iter().enumerate() {
        let group = browser.split_group_for_tab(tab.id);
        let same_group = |run: &TabRun<'_>| {
            run.group
                .zip(group)
                .is_some_and(|(previous, current)| previous.id == current.id)
        };
        if let Some(run) = runs.last_mut().filter(|run| same_group(run)) {
            run.indexes.end = index + 1;
        } else {
            runs.push(TabRun {
                indexes: index..index + 1,
                group,
            });
        }
    }
    runs
}

fn active_tab_index(browser: &BrowserState) -> usize {
    browser
        .tabs
        .iter()
        .position(|tab| Some(tab.id) == browser.active_tab)
        .unwrap_or(0)
}

fn draw_tab_drop_indicator(
    p: &mut Painter,
    index: Option<usize>,
    first: usize,
    bar: Rect,
    tabs: &[(TabId, Rect)],
    vertical: bool,
) {
    let Some(index) = index else { return };
    let next = tabs.get(index.saturating_sub(first)).map(|(_, rect)| *rect);
    let last = tabs.last().map(|(_, rect)| *rect);
    let marker = if vertical {
        let y = next.map_or_else(|| last.map_or(bar.y, |tab| tab.y + tab.height), |tab| tab.y);
        r(
            bar.x,
            clamp_safe(y - 1.0, bar.y, bar.y + (bar.height - 2.0).max(0.0)),
            bar.width,
            2.0_f32.min(bar.height),
        )
    } else {
        let x = next.map_or_else(|| last.map_or(bar.x, |tab| tab.x + tab.width), |tab| tab.x);
        let height = 28.0_f32.min(bar.height);
        r(
            clamp_safe(x - 1.0, bar.x, bar.x + (bar.width - 2.0).max(0.0)),
            bar.y + (bar.height - height) / 2.0,
            2.0_f32.min(bar.width),
            height,
        )
    };
    p.quad(marker, p.pal.accent_bright, 0.0);
}

fn split_button_rect(left: f32, width: f32, y: f32, height: f32) -> Option<Rect> {
    let button_w = split_ui::SPLIT_BUTTON_W;
    (width >= button_w && height >= 24.0).then(|| {
        r(
            left + width - button_w,
            y + (height - 28.0) / 2.0,
            button_w,
            28.0_f32.min(height),
        )
    })
}

fn draw_horizontal_tabs(
    p: &mut Painter,
    input: &RenderInput<'_>,
    bar: Rect,
    alpha: f32,
    out: &mut FrameOutput,
) {
    if bar.height < 28.0 {
        return;
    }
    let plus = bar.width >= 40.0;
    let avail_tabs = bar.width - if plus { 32.0 } else { 0.0 };
    let capacity = ((avail_tabs / 32.0) as usize).max(usize::from(avail_tabs > 0.0));
    let browser = input.browser;
    let visible = visible_range(browser.tabs.len(), active_tab_index(browser), capacity);
    let runs = tab_runs(browser);
    // Étend la plage aux groupes qui rencontrent ses bords pour garder leurs segments reliés.
    let first = runs.partition_point(|run| run.indexes.end <= visible.start);
    let end = if visible.is_empty() {
        first
    } else {
        runs.partition_point(|run| run.indexes.start < visible.end)
    };
    let runs = &runs[first..end];
    let count: usize = runs.iter().map(|run| run.indexes.len()).sum();
    let tab_w = (avail_tabs / count.max(1) as f32).min(220.0);
    let y = bar.y + (bar.height - 28.0) / 2.0;
    let right = bar.x + bar.width;
    let mut x = bar.x;
    for run in runs {
        let tabs = &browser.tabs[run.indexes.clone()];
        let step = run
            .group
            .map_or(tab_w, |_| tab_w.min(170.0) * tabs.len() as f32);
        let rc = r(x, y, step - 4.0_f32.min(step / 4.0), 28.0);
        let hit_rc = r(x, bar.y, step.min(right - x), bar.height);
        if let Some(group) = run.group {
            split_ui::draw_group_tab(p, input, group, tabs, rc, hit_rc, alpha, out);
        } else if let Some(tab) = tabs.first() {
            let compact_tab = tab_w < 72.0;
            let show_close =
                !compact_tab || (tab_w >= 46.0 && count > 1 && browser.active_tab == Some(tab.id));
            draw_tab(p, input, tab, rc, hit_rc, compact_tab, show_close, alpha);
            out.tab_rects.push((tab.id, rc));
        }
        x += step;
    }
    if plus {
        let plus_rect = r(x + 2.0, y, 28.0, 28.0);
        if p.is_hovered(&UiAction::NewTab) {
            p.quad(plus_rect, p.pal.surface_hover.with_alpha(alpha), 8.0);
        }
        p.centered(
            plus_rect,
            "+",
            15.0,
            p.pal.text_secondary.with_alpha(alpha),
            FontWeight::Regular,
        );
        p.hit(
            r(x, bar.y, (right - x).clamp(0.0, 32.0), bar.height),
            UiAction::NewTab,
        );
    }
    if input.ui.split_drop_edge.is_none() {
        let first = runs.first().map_or(visible.start, |run| run.indexes.start);
        draw_tab_drop_indicator(
            p,
            input.ui.tab_drop_index,
            first,
            bar,
            &out.tab_rects,
            false,
        );
    }
}

/// Rangée d'onglets Classique dont le bord haut est à `top` (négatif pendant la révélation).
fn draw_tab_bar(
    p: &mut Painter,
    input: &RenderInput<'_>,
    w: f32,
    h: f32,
    top: f32,
    out: &mut FrameOutput,
) -> (Rect, Option<Rect>) {
    let pal = p.pal;
    let height = TAB_BAR_H.min(h);
    let chrome = r(0.0, top, w, height);
    p.quad(chrome, pal.chrome_bg, 0.0);
    p.hit(chrome, UiAction::StartWindowDrag);
    let (left, right) = match input.platform {
        PlatformChrome::MacOs => (MAC_TRAFFIC_LIGHTS_W, 8.0),
        PlatformChrome::Windows => (8.0, 3.0 * WIN_BTN_H),
    };
    let available = w - left - right - 4.0;
    let menu = if out.split_active {
        split_button_rect(left, available, top, height)
    } else {
        None
    };
    let controls_end = menu.map_or(w - right, |menu| menu.x);
    let button = split_button_rect(left, controls_end - left - 4.0, top, height);
    let tabs_end = button.map_or(controls_end, |button| button.x - 4.0);
    let bar = r(left.min(w), top, tabs_end - left, height);
    draw_horizontal_tabs(p, input, bar, 1.0, out);
    if let Some(button) = button {
        split_ui::draw_split_button(p, input, button, 1.0, out);
    }
    if let Some(menu) = menu {
        p.icon_button(menu, "⋯", pal.text_secondary, UiAction::ToggleMenu);
    }
    if input.platform == PlatformChrome::Windows {
        draw_window_controls(p, w, top, WIN_BTN_H.min(w / 3.0), height);
    }
    (bar, menu)
}

// ───────────────────────────── Barre d'outils ─────────────────────────────

fn nav_buttons(
    p: &mut Painter,
    input: &RenderInput<'_>,
    x: f32,
    y: f32,
    size: f32,
    step: f32,
    full: bool,
) {
    let pal = p.pal;
    let tab = input.browser.active_tab_meta();
    let back = tab.is_some_and(|t| t.can_go_back);
    let fwd = tab.is_some_and(|t| t.can_go_forward);
    let loading = tab.is_some_and(|t| t.is_loading);
    let dim = |on: bool| {
        if on {
            pal.text_secondary
        } else {
            pal.text_muted.with_alpha(DISABLED_ALPHA)
        }
    };
    let mk = |p: &mut Painter, i: f32, icon: QuadIcon, c: Color, a: UiAction, enabled: bool| {
        let rc = r(x + i * step, y, size, size);
        if enabled {
            if p.is_hovered(&a) {
                let fill = p.pal.surface_hover;
                p.quad(rc, fill, 7.0);
            }
            p.vector_icon(rc, icon, 15.0, 1.6, c);
            p.hit(rc, a);
        } else {
            p.vector_icon(rc, icon, 15.0, 1.6, c);
        }
    };
    mk(p, 0.0, QuadIcon::Back, dim(back), UiAction::GoBack, back);
    if full {
        mk(
            p,
            1.0,
            QuadIcon::Forward,
            dim(fwd),
            UiAction::GoForward,
            fwd,
        );
    }
    let reload = if full { 2.0 } else { 1.0 };
    if loading {
        mk(
            p,
            reload,
            QuadIcon::Stop,
            pal.text_secondary,
            UiAction::StopLoading,
            true,
        );
    } else {
        mk(
            p,
            reload,
            QuadIcon::Reload,
            pal.text_secondary,
            UiAction::Reload,
            true,
        );
    }
}

fn bookmark_star_rect(bar: Rect) -> Rect {
    r(
        bar.x + (bar.width - 32.0).max(0.0),
        bar.y + 3.0,
        26.0_f32.min(bar.width),
        bar.height - 6.0,
    )
}

fn is_web_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// Étoile « favori » : même action partout, estompée et inerte hors des pages web.
pub(crate) fn draw_bookmark_star(
    p: &mut Painter,
    input: &RenderInput<'_>,
    rc: Rect,
    alpha: f32,
    interactive: bool,
) {
    let pal = p.pal;
    let web = input
        .browser
        .active_tab_meta()
        .is_some_and(|t| is_web_url(&t.url));
    let (glyph, color) = if input.data.active_bookmarked {
        ("★", pal.accent_text)
    } else {
        ("☆", pal.text_muted)
    };
    if web && interactive {
        p.icon_button_alpha(rc, glyph, color, alpha, UiAction::OpenBookmarkPopover);
    } else {
        let alpha = if web { alpha } else { alpha * DISABLED_ALPHA };
        p.centered(
            rc,
            glyph,
            15.0,
            color.with_alpha(color.a * alpha),
            FontWeight::Regular,
        );
    }
}

fn draw_address_bar(p: &mut Painter, input: &RenderInput<'_>, bar: Rect) {
    if bar.width <= 0.0 {
        return;
    }
    let pal = p.pal;
    p.bordered(bar, pal.surface_alt, bar.height / 2.0, pal.border);
    p.hit(bar, UiAction::OpenOmnibox);
    if input.ui.omnibox_open && !input.ui.omnibox_from_newtab && input.inline_overlay {
        return;
    }
    let tab = input.browser.active_tab_meta();
    let is_web = tab.is_some_and(|t| is_web_url(&t.url));
    if is_web && bar.width >= 120.0 {
        let badge = r(bar.x + 6.0, bar.y + 3.0, 26.0, bar.height - 6.0);
        p.icon_button(badge, "↗", pal.text_muted, UiAction::DragCurrentUrl);
    } else if bar.width >= 32.0 {
        p.magnifier(
            bar.x + 14.0,
            bar.y + (bar.height - 15.0) / 2.0,
            pal.text_muted,
        );
    }

    let show_star = bar.width >= 96.0;
    let fill_button = match input.data.matching_passwords {
        [] => None,
        [password] => Some((
            "Remplir".to_string(),
            UiAction::AutofillPassword(password.id),
            62.0,
        )),
        accounts => Some((
            format!("Remplir ({})", accounts.len()),
            UiAction::TogglePasswordPicker,
            94.0,
        )),
    };
    let show_password_actions = is_web && bar.width >= 170.0;
    let show_key = fill_button.is_none()
        && input.browser.settings.sync_os_keychain
        && (bar.width >= 220.0 || uses_vertical_layout(input));
    let mut text_right = bar.x + bar.width - 6.0;
    if show_star {
        text_right -= 30.0;
    }
    if show_password_actions {
        if let Some((_, _, width)) = &fill_button {
            text_right -= width + 4.0;
        } else if show_key {
            text_right -= 38.0;
        }
    }
    let text_x = bar.x + 38.0;
    let tw = (text_right - text_x).max(0.0);
    if tw >= 7.5 {
        let placeholder = omnibox::address_placeholder(input);
        let (text, color) = match tab {
            Some(t) if t.url != InternalPage::NewTab.url() && !t.url.is_empty() => {
                (t.url.as_str(), pal.text_primary)
            }
            _ => (placeholder.as_str(), pal.text_muted),
        };
        p.label(
            r(text_x, bar.y, tw, bar.height),
            &truncate(text, (tw / 7.5) as usize),
            13.0,
            color,
        );
    }

    let star = bookmark_star_rect(bar);
    if show_star {
        draw_bookmark_star(p, input, star, 1.0, true);
    }
    if show_password_actions {
        if show_key {
            let key = r(star.x - 4.0 - 34.0, bar.y + 4.0, 34.0, 22.0);
            let action = UiAction::LookupOsKeychain;
            if p.is_hovered(&action) {
                p.quad(key, pal.surface_hover, 11.0);
            }
            p.push_quad(
                Quad::rounded(
                    key.x,
                    key.y,
                    key.width,
                    key.height,
                    Color::TRANSPARENT,
                    11.0,
                )
                .with_border(pal.border_strong, 1.0),
            );
            p.centered(
                key,
                "Clé",
                TypeScale::CAPTION.size,
                pal.text_muted,
                FontWeight::Medium,
            );
            p.hit(key, action);
        }
        if let Some((label, action, width)) = fill_button {
            let fill = r(star.x - 4.0 - width, bar.y + 4.0, width, 22.0);
            if p.is_hovered(&action) {
                p.quad(fill, pal.surface_hover, 11.0);
            }
            p.push_quad(
                Quad::rounded(
                    fill.x,
                    fill.y,
                    fill.width,
                    fill.height,
                    Color::TRANSPARENT,
                    11.0,
                )
                .with_border(pal.accent_bright, 1.0),
            );
            p.centered(
                fill,
                &label,
                TypeScale::CAPTION.size,
                pal.accent_text,
                FontWeight::Medium,
            );
            p.hit(fill, action);
        }
    }
}

fn draw_update_pill(p: &mut Painter, rc: Rect, status: &UpdateStatus) {
    let label = match status {
        UpdateStatus::Available(_) => "↑ Mettre à jour".into(),
        UpdateStatus::Downloading {
            progress_pct: Some(pct),
            ..
        } => format!("MàJ {pct} %"),
        UpdateStatus::Downloading {
            progress_pct: None, ..
        } => "MàJ…".into(),
        UpdateStatus::Installing { .. } => "Installation…".into(),
        _ => return,
    };
    let pal = p.pal;
    let action = UiAction::InstallUpdate;
    let clickable = matches!(status, UpdateStatus::Available(_));
    let fill = if clickable && p.is_hovered(&action) {
        pal.accent_bright
    } else {
        pal.accent
    };
    p.quad(rc, fill, rc.height / 2.0);
    p.centered(rc, &label, 12.0, pal.on_accent, FontWeight::SemiBold);
    if clickable {
        p.hit(rc, action);
    }
}

fn draw_pip_icon(p: &mut Painter, x: f32, y: f32, width: f32, height: f32, color: Color) {
    p.push_quad(
        Quad::rounded(x, y, width, height, Color::TRANSPARENT, 2.0).with_border(color, 1.0),
    );
    let inset = (height / 2.0).floor();
    p.quad(
        r(
            x + width - inset - 2.0,
            y + height - inset - 2.0,
            inset,
            inset,
        ),
        color,
        0.0,
    );
}

fn draw_autohide_tab_bar(
    p: &mut Painter,
    input: &RenderInput<'_>,
    w: f32,
    toolbar: ToolbarFrame,
    out: &mut FrameOutput,
) {
    let top = toolbar.top - TAB_BAR_H;
    let row = r(0.0, top, w, TAB_BAR_H);
    p.quad(row, p.pal.chrome_bg, 0.0);
    p.hit(row, UiAction::StartWindowDrag);
    let (left, end) = match input.platform {
        PlatformChrome::MacOs => (MAC_TRAFFIC_LIGHTS_W, w - 8.0),
        PlatformChrome::Windows => (8.0, toolbar.width),
    };
    let button = split_button_rect(left, end - left - 4.0, top, TAB_BAR_H);
    let tabs_end = button.map_or(end, |button| button.x - 4.0);
    let bar = r(left.min(w), top, tabs_end - left, TAB_BAR_H);
    draw_horizontal_tabs(p, input, bar, 1.0, out);
    if let Some(button) = button {
        split_ui::draw_split_button(p, input, button, 1.0, out);
    }
    p.separator_h(0.0, toolbar.top - 1.0, w);
    out.tab_bar_rect = bar;
}

fn draw_toolbar(
    p: &mut Painter,
    input: &RenderInput<'_>,
    full_w: f32,
    frame: ToolbarFrame,
) -> Rect {
    let pal = p.pal;
    let ToolbarFrame {
        top,
        width: w,
        autohide,
    } = frame;
    p.quad(r(0.0, top, full_w, TOOLBAR_H), pal.toolbar_bg, 0.0);
    p.separator_h(0.0, top + TOOLBAR_H - 1.0, full_w);
    if autohide {
        // Les espaces libres de la barre d'outils déplacent la fenêtre pendant toute l'animation.
        p.hit(r(0.0, top, full_w, TOOLBAR_H), UiAction::StartWindowDrag);
    }
    let nav_count = toolbar_nav_count(w);
    let show_home = input.browser.settings.show_home_button && w >= 440.0;
    let show_downloads = input.browser.settings.show_downloads_button && w >= 480.0;
    if nav_count > 0 {
        nav_buttons(p, input, 12.0, top + 8.0, 28.0, 32.0, nav_count == 3);
    }

    let tab = input.browser.active_tab_meta();
    let active_is_pip = tab.is_some_and(|t| input.ui.pip_tab == Some(t.id));
    let show_pip = w >= 460.0
        && tab.is_some_and(|t| t.engine == EngineKind::WebView)
        && (input.ui.active_tab_has_video || active_is_pip);
    let show_reader = shows_reader(tab) && w >= 560.0;
    let zoomed = tab.filter(|t| (t.zoom_factor - 1.0).abs() > 0.01 && w >= 560.0);
    if show_home {
        p.icon_button(
            r(108.0, top + 8.0, 28.0, 28.0),
            "⌂",
            pal.text_secondary,
            UiAction::GoHome,
        );
    }
    let update = &input.ui.update_status;
    let show_update = update.has_actionable_update() && w >= 500.0;
    let update_space = if show_update {
        UPDATE_W + UPDATE_GAP
    } else {
        0.0
    };
    let reserved_right = update_space + if show_pip { PIP_SPACE } else { 0.0 };
    let bar = address_bar_rect_ex(
        w,
        top,
        show_reader,
        zoomed.is_some(),
        show_home,
        show_downloads,
        reserved_right,
    );
    draw_address_bar(p, input, bar);

    // Contrôles ancrés au bord droit.
    let dots = toolbar_menu_rect(w, top);
    p.icon_button(dots, "⋯", pal.text_secondary, UiAction::ToggleMenu);
    let mut left_edge = dots.x - update_space;
    if show_update {
        draw_update_pill(p, r(left_edge, dots.y, UPDATE_W, UPDATE_H), update);
    } else if update.has_actionable_update() {
        p.quad(
            r(dots.x + dots.width - 7.0, dots.y, 7.0, 7.0),
            pal.accent,
            3.5,
        );
    }
    if show_downloads {
        let rc = r(left_edge - 32.0, dots.y, 28.0, dots.height);
        p.icon_button(
            rc,
            "↓",
            pal.text_secondary,
            UiAction::OpenInternalPage(InternalPage::Downloads),
        );
        left_edge = rc.x;
    }
    if let Some(t) = zoomed {
        let rc = r(
            left_edge - 8.0 - ZOOM_W,
            top + (TOOLBAR_H - 24.0) / 2.0,
            ZOOM_W,
            24.0,
        );
        let action = UiAction::ResetZoom;
        let fill = if p.is_hovered(&action) {
            pal.surface_hover
        } else {
            pal.badge_bg
        };
        p.bordered(rc, fill, 12.0, pal.border);
        p.centered(
            rc,
            &format!("{} %", (t.zoom_factor * 100.0).round()),
            TypeScale::CAPTION.size,
            pal.text_secondary,
            FontWeight::Medium,
        );
        p.hit(rc, action);
        left_edge = rc.x;
    }
    if show_reader {
        let rc = r(
            left_edge - 8.0 - READER_W,
            top + (TOOLBAR_H - 26.0) / 2.0,
            READER_W,
            26.0,
        );
        let action = UiAction::ToggleReaderMode;
        let fill = if p.is_hovered(&action) {
            pal.surface_hover
        } else {
            pal.surface_alt
        };
        p.bordered(rc, fill, 8.0, pal.border);
        let active = tab.is_some_and(|t| t.engine == EngineKind::Reader);
        let c = if active {
            pal.accent_text
        } else {
            pal.text_secondary
        };
        p.centered(rc, "Lecture", 12.0, c, FontWeight::Medium);
        p.hit(rc, action);
        left_edge = rc.x;
    }
    if show_pip {
        let action = UiAction::TogglePip;
        let rc = r(left_edge - PIP_SPACE, dots.y, 28.0, dots.height);
        if p.is_hovered(&action) {
            p.quad(rc, pal.surface_hover, 7.0);
        }
        let color = if active_is_pip {
            pal.accent_text
        } else {
            pal.text_secondary
        };
        draw_pip_icon(p, rc.x + 5.0, rc.y + 8.0, 18.0, 12.0, color);
        p.hit(rc, action);
    }

    // Barre de progression façon Safari.
    if tab.is_some() && input.ui.load_progress > 0.0 && input.ui.load_progress_alpha > 0.0 {
        let pw = full_w * input.ui.load_progress.clamp(0.05, 1.0);
        p.quad(
            r(0.0, top + TOOLBAR_H - PROGRESS_H, pw, PROGRESS_H),
            pal.accent_bright
                .with_alpha(pal.accent_bright.a * input.ui.load_progress_alpha),
            0.0,
        );
    }
    if w < full_w {
        // Les contrôles Windows restent ancrés au bord de la fenêtre pendant le déplacement.
        let height = TOOLBAR_H + (TAB_BAR_H - TOOLBAR_H) * top / TAB_BAR_H;
        draw_window_controls(p, full_w, 0.0, (full_w - w) / 3.0, height);
    }
    bar
}

// ───────────────────────────── Sidebar ─────────────────────────────

fn sidebar_address_rect() -> Rect {
    r(12.0, TAB_BAR_H + 8.0, SIDEBAR_W - 24.0, 32.0)
}

fn sidebar_menu_rect(h: f32) -> Rect {
    r(10.0, h - 38.0, 34.0, 32.0)
}

fn draw_sidebar(p: &mut Painter, input: &RenderInput<'_>, h: f32, out: &mut FrameOutput) -> Rect {
    let pal = p.pal;
    p.quad(r(0.0, 0.0, SIDEBAR_W, h), pal.chrome_bg, 0.0);
    p.hit(r(0.0, 0.0, SIDEBAR_W, TAB_BAR_H), UiAction::StartWindowDrag);
    let nav_x = if input.platform == PlatformChrome::MacOs {
        MAC_TRAFFIC_LIGHTS_W
    } else {
        8.0
    };
    nav_buttons(p, input, nav_x, 5.0, 28.0, 30.0, true);
    let split_right = match input.platform {
        PlatformChrome::MacOs => SIDEBAR_W - 10.0,
        PlatformChrome::Windows => SIDEBAR_W - 3.0 * WIN_BTN_V,
    };
    let button = r(
        split_right - split_ui::SPLIT_BUTTON_W,
        5.0,
        split_ui::SPLIT_BUTTON_W,
        28.0,
    );
    split_ui::draw_split_button(p, input, button, 1.0, out);

    // Champ de recherche pilule.
    draw_address_bar(p, input, sidebar_address_rect());

    // Raccourcis épinglés : grille de 4 tuiles.
    let gap = 8.0;
    let tile = (SIDEBAR_W - 24.0 - 3.0 * gap) / 4.0;
    for (i, s) in input.browser.shortcuts.iter().take(4).enumerate() {
        let rc = r(12.0 + i as f32 * (tile + gap), 90.0, tile, tile);
        let fill = if p.is_hovered(&UiAction::OpenUrl(s.url.clone())) {
            pal.surface_hover
        } else {
            pal.surface
        };
        p.bordered(rc, fill, 11.0, pal.border);
        p.centered(
            rc,
            &s.monogram,
            16.0,
            pal.text_primary,
            FontWeight::SemiBold,
        );
        p.hit(rc, UiAction::OpenUrl(s.url.clone()));
    }
    let bottom = h - 44.0;
    let update = &input.ui.update_status;
    let show_update = update.has_actionable_update();
    let tab_bottom = bottom
        - if show_update {
            UPDATE_H + 2.0 * UPDATE_GAP
        } else {
            0.0
        };
    let folder_top = 90.0 + tile + 12.0;
    // Sur une hauteur réduite, réserve une ligne d'onglet et une ligne « Nouvel onglet ».
    let folder_bottom = (tab_bottom - 120.0)
        .max(folder_top + 52.0)
        .min(tab_bottom - 84.0);
    let sep_y = draw_sidebar_folders(p, input, folder_top, folder_bottom);
    p.separator_h(12.0, sep_y, SIDEBAR_W - 24.0);

    // Liste d'onglets.
    let mut y = sep_y + 10.0;
    let tab_bar = r(10.0, y, SIDEBAR_W - 20.0, tab_bottom - y);
    let runs = tab_runs(input.browser);
    let active = active_tab_index(input.browser);
    let active_run = runs.partition_point(|run| run.indexes.end <= active);
    let visible = visible_range(
        runs.len(),
        active_run,
        ((tab_bar.height - 36.0) / 38.0) as usize,
    );
    let runs = &runs[visible];
    for run in runs {
        let rc = r(tab_bar.x, y, tab_bar.width, 34.0);
        let tabs = &input.browser.tabs[run.indexes.clone()];
        if let Some(group) = run.group {
            split_ui::draw_group_tab(p, input, group, tabs, rc, rc, 1.0, out);
        } else if let Some(tab) = tabs.first() {
            draw_tab(p, input, tab, rc, rc, false, true, 1.0);
            out.tab_rects.push((tab.id, rc));
        }
        y += 38.0;
    }
    let new_row = r(tab_bar.x, y, tab_bar.width, 34.0);
    if p.is_hovered(&UiAction::NewTab) {
        p.quad(new_row, pal.surface_hover, 8.0);
    }
    p.label(
        r(
            new_row.x + 12.0,
            new_row.y,
            new_row.width - 12.0,
            new_row.height,
        ),
        "+  Nouvel onglet",
        12.5,
        pal.text_secondary,
    );
    p.hit(new_row, UiAction::NewTab);
    if input.ui.split_drop_edge.is_none() {
        let first = runs.first().map_or(0, |run| run.indexes.start);
        draw_tab_drop_indicator(
            p,
            input.ui.tab_drop_index,
            first,
            tab_bar,
            &out.tab_rects,
            true,
        );
    }

    // Barre inférieure.
    if show_update {
        draw_update_pill(
            p,
            r(12.0, tab_bottom + UPDATE_GAP, UPDATE_W, UPDATE_H),
            update,
        );
    }
    p.separator_h(0.0, bottom, SIDEBAR_W);
    let dots = sidebar_menu_rect(h);
    let by = dots.y;
    p.icon_button(dots, "⋯", pal.text_secondary, UiAction::ToggleMenu);
    let tg = r(SIDEBAR_W - 10.0 - 34.0, by, 34.0, 32.0);
    if p.is_hovered(&UiAction::ToggleLayout) {
        p.quad(tg, pal.surface_hover, 7.0);
    }
    // Icône `[|]`.
    p.push_quad(
        Quad::rounded(
            tg.x + 7.0,
            tg.y + 8.0,
            20.0,
            16.0,
            imagine_gpu::Color::TRANSPARENT,
            4.0,
        )
        .with_border(pal.text_secondary, 1.5),
    );
    p.quad(
        r(tg.x + 13.0, tg.y + 8.0, 1.5, 16.0),
        pal.text_secondary,
        0.0,
    );
    p.hit(tg, UiAction::ToggleLayout);
    if input.platform == PlatformChrome::Windows {
        // Les boutons du panneau latéral commencent sous le bord de redimensionnement.
        let top = input.resize_inset.clamp(0.0, TAB_BAR_H);
        draw_window_controls(p, SIDEBAR_W, top, WIN_BTN_V, TAB_BAR_H - top);
    }
    tab_bar
}

fn draw_sidebar_folders(p: &mut Painter, input: &RenderInput<'_>, top: f32, bottom: f32) -> f32 {
    enum Entry<'a> {
        Folder(&'a BookmarkFolder),
        Bookmark(&'a Bookmark),
    }

    let children = |id| {
        input
            .data
            .bookmark_folders
            .iter()
            .filter(move |folder| folder.parent_id == Some(id))
    };
    let mut entries: Vec<_> = children(BOOKMARKS_BAR_FOLDER_ID)
        .rev()
        .map(|f| (0, Entry::Folder(f)))
        .collect();
    if entries.is_empty() || top + 52.0 > bottom {
        return top;
    }

    let pal = p.pal;
    p.text_ex(
        r(18.0, top, SIDEBAR_W - 36.0, 22.0),
        "Dossiers",
        TypeScale::CAPTION.size,
        pal.text_secondary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    let mut y = top + 24.0;
    let mut visited = HashSet::from([BOOKMARKS_BAR_FOLDER_ID, OTHER_BOOKMARKS_FOLDER_ID]);
    while let Some((depth, entry)) = entries.pop() {
        if y + 28.0 > bottom {
            break;
        }
        let row = r(10.0, y, SIDEBAR_W - 20.0, 28.0);
        let x = row.x + 8.0 + (depth as f32 * 18.0).min(108.0);
        let (title, action, weight) = match entry {
            Entry::Folder(folder) => {
                if !visited.insert(folder.id) {
                    continue;
                }
                let expanded = input.ui.expanded_sidebar_folders.contains(&folder.id);
                if expanded {
                    entries.extend(
                        menu::bookmarks_in(folder.id, input.data.bookmarks)
                            .rev()
                            .map(|b| (depth + 1, Entry::Bookmark(b))),
                    );
                    entries.extend(
                        children(folder.id)
                            .rev()
                            .map(|f| (depth + 1, Entry::Folder(f))),
                    );
                }
                let action = UiAction::ToggleSidebarFolder(folder.id);
                if p.is_hovered(&action) {
                    p.quad(row, pal.surface_hover, 7.0);
                }
                p.centered(
                    r(x, y, 12.0, row.height),
                    if expanded { "▾" } else { "▸" },
                    12.0,
                    pal.text_secondary,
                    FontWeight::Medium,
                );
                menu::folder_icon(p, r(x + 16.0, y, 16.0, row.height), pal.text_secondary);
                (folder.name.as_str(), action, FontWeight::SemiBold)
            }
            Entry::Bookmark(bookmark) => {
                let action = menu::bookmark_action(bookmark);
                if p.is_hovered(&action) {
                    p.quad(row, pal.surface_hover, 7.0);
                }
                p.monogram(
                    r(x + 16.0, y + 6.0, 16.0, 16.0),
                    &extract_monogram(&bookmark.url, &bookmark.title),
                    9.0,
                );
                (menu::bookmark_label(bookmark), action, FontWeight::Regular)
            }
        };
        let text_w = row.x + row.width - x - 44.0;
        p.text_ex(
            r(x + 38.0, y, text_w, row.height),
            &truncate(title, (text_w / 6.5) as usize),
            12.5,
            pal.text_primary,
            weight,
            TextAlign::Left,
        );
        p.hit(row, action);
        y += 30.0;
    }
    (y + 6.0).min(bottom)
}

// ───────────────────────────── Contenu ─────────────────────────────

fn draw_content(
    p: &mut Painter,
    input: &RenderInput<'_>,
    rc: Rect,
    vertical: bool,
    out: &mut FrameOutput,
) {
    let pal = p.pal;
    let tab = input.browser.active_tab_meta();
    let web_loading = tab.is_some_and(|t| t.engine == EngineKind::WebView && t.is_loading);
    if vertical {
        // Cadre arrondi autour de la zone de contenu (la WebView s'y superpose).
        p.bordered(rc, pal.content_bg, 10.0, pal.border);
    } else {
        p.quad(rc, pal.content_bg, 0.0);
    }
    if let Some(t) = tab {
        if web_loading {
            let host = short_host(&t.url);
            let msg = if host.is_empty() {
                "Chargement…".to_string()
            } else {
                format!("Chargement de la page {host}…")
            };
            p.centered(rc, &msg, 14.0, pal.text_muted, FontWeight::Medium);
        }
        if t.engine == EngineKind::WebView {
            pages::draw_page(p, input, t, rc, out);
        } else {
            let mut page_p = p.layer();
            pages::draw_page(&mut page_p, input, t, rc, out);
            let transition = input.ui.motion.page_transition.clamp(0.0, 1.0);
            if transition < 1.0 {
                let slide_y = ((1.0 - transition) * 4.0).round();
                page_p.multiply_alpha(transition);
                page_p.translate_visual(0.0, slide_y);
                pages::append_page_view(p, page_p, rc);
            } else {
                p.append(page_p);
            }
        }
        if vertical && input.ui.load_progress > 0.0 && input.ui.load_progress_alpha > 0.0 {
            let pw = (rc.width - 16.0) * input.ui.load_progress.clamp(0.05, 1.0);
            p.quad(
                r(rc.x + 8.0, rc.y, pw, 2.5),
                pal.accent_bright
                    .with_alpha(pal.accent_bright.a * input.ui.load_progress_alpha),
                1.25,
            );
        }
    }
}
