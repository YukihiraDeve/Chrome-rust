//! Boîtes de dialogue partagées : confirmation (effacement, installation) et formulaire court.
//!
//! Règles communes :
//! - même voile, même carte (rayon 14, ombre, titre 15 semi-gras) et même marge partout ;
//! - « Annuler » à gauche, l'action à droite, deux boutons de même largeur ;
//! - une action destructive porte la couleur `danger_bg`, jamais l'accent ;
//! - Échap et un clic hors de la carte annulent ; Entrée active le bouton cerclé, qui est
//!   « Annuler » à l'ouverture d'une confirmation ;
//! - si la fenêtre ne permet pas de lire le message, seule l'annulation est proposée.

use imagine_engine::Rect;
use imagine_gpu::{FontWeight, Quad, TextAlign};

use crate::components::{self, ButtonSize, ButtonVariant, ControlState};
use crate::draw::{char_em, counted, r, safe_text_width, truncate, Painter};
use crate::pages::{accent_button, small_button, text_field, FieldFocus};
use crate::state::{PendingConfirmation, UiAction};
use crate::tokens::{ControlH, Radius, Space, TypeScale};

/// Hauteur d'une ligne de texte secondaire.
pub(crate) const LINE_H: f32 = 16.0;
/// Hauteur d'une ligne de message.
const BODY_LINE_H: f32 = 18.0;
const TITLE_H: f32 = 28.0;
pub(crate) const BTN_H: f32 = ControlH::STANDARD;
const BTN_GAP: f32 = 8.0;
const BTN_MAX_W: f32 = 130.0;
const CARD_RADIUS: f32 = 14.0;
/// Largeur de la page sous laquelle aucune boîte de dialogue n'est lisible.
pub(crate) const MIN_W: f32 = 160.0;
const CONFIRM_W: f32 = 420.0;

// ───────────────────────────── Texte ─────────────────────────────

/// Texte entier s'il tient dans `w`, sinon coupé avec « … » (même estimation que le repli).
pub(crate) fn fit_text(text: &str, w: f32, size: f32) -> String {
    if safe_text_width(text, size) <= w {
        return text.to_string();
    }
    let mut left = w - safe_text_width("…", size);
    let mut out: String = text
        .chars()
        .take_while(|c| {
            left -= char_em(*c) * size;
            left >= 0.0
        })
        .collect();
    out.push('…');
    out
}

/// Retire les caractères de contrôle d'un texte venant d'un fichier ou d'un site.
pub(crate) fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Replie `text` sur des lignes d'au plus `width` pixels, sans rien perdre : un mot trop
/// long (un domaine, par exemple) est coupé au caractère plutôt que tronqué.
pub(crate) fn wrap_text(text: &str, width: f32, size: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for mut word in text.split_whitespace() {
        loop {
            let sep = if cur.is_empty() { "" } else { " " };
            let used = safe_text_width(&cur, size) + safe_text_width(sep, size);
            if used + safe_text_width(word, size) <= width {
                cur.push_str(sep);
                cur.push_str(word);
                break;
            }
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
                continue;
            }
            // Mot plus large qu'une ligne : coupe au caractère (au moins un par ligne).
            let mut taken = 0.0;
            let cut = word
                .char_indices()
                .find(|(i, c)| {
                    taken += char_em(*c) * size;
                    *i > 0 && taken > width
                })
                .map_or(word.len(), |(i, _)| i);
            lines.push(word[..cut].to_string());
            word = &word[cut..];
            if word.is_empty() {
                break;
            }
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// Limite à `max` lignes ; la dernière reçoit « … » si du texte est retiré (texte non critique).
pub(crate) fn clamp_lines(mut lines: Vec<String>, max: usize) -> Vec<String> {
    if max == 0 {
        return Vec::new();
    }
    if lines.len() > max {
        lines.truncate(max);
        let last = lines.pop().unwrap_or_default();
        let n = last.chars().count();
        lines.push(truncate(&format!("{last} …"), n + 2));
    }
    lines
}

// ───────────────────────────── Carte et boutons ─────────────────────────────

/// Marge intérieure d'une carte selon la largeur disponible.
pub(crate) fn padding(area: Rect) -> f32 {
    if area.width < 340.0 {
        12.0
    } else {
        20.0
    }
}

/// Voile sur `area` avec opacité modulée ; un clic en dehors de la carte déclenche `dismiss`.
pub(crate) fn scrim_alpha(p: &mut Painter, area: Rect, radius: f32, alpha: f32, dismiss: UiAction) {
    let fill = p.pal.scrim;
    p.quad(
        area,
        fill.with_alpha(fill.a * alpha.clamp(0.0, 1.0)),
        radius,
    );
    p.hit(area, dismiss);
}

/// Décalage vertical d'entrée d'une modale (+8 px → 0 px, arrondi au pixel physique et borné au viewport).
pub(crate) fn modal_slide_y(viewport: Rect, card: Rect, progress: f32) -> f32 {
    let t = progress.clamp(0.0, 1.0);
    let max_down = (viewport.y + viewport.height - card.y - card.height).max(0.0);
    ((1.0 - t) * 8.0).round().min(max_down)
}

pub(crate) fn card(p: &mut Painter, card: Rect) {
    let pal = p.pal;
    p.push_quad(
        Quad::rounded(
            card.x,
            card.y,
            card.width,
            card.height,
            pal.overlay_bg,
            CARD_RADIUS,
        )
        .with_border(pal.border_strong, 1.0)
        .with_shadow(pal.shadow, 24.0, 8.0),
    );
    p.hit(card, UiAction::NoOp);
}

/// Pose la carte centrée, au plus grande que `h` dans `rc`.
pub(crate) fn centered_card(rc: Rect, max_w: f32, h: f32) -> Rect {
    let w = max_w.min(rc.width - 16.0).max(120.0).min(rc.width);
    let h = h.min((rc.height - 16.0).max(60.0));
    r(
        rc.x + (rc.width - w) / 2.0,
        rc.y + ((rc.height - h) / 2.0).max(0.0),
        w,
        h,
    )
}

pub(crate) fn title(p: &mut Painter, rc: Rect, text: &str) {
    let color = p.pal.text_primary;
    p.text_ex(
        rc,
        &fit_text(text, rc.width, 15.0),
        15.0,
        color,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Accent,
    Danger,
}

/// Bouton plein qui valide une action destructive (délègue au composant unifié `Danger`).
pub(crate) fn danger_fill_button(p: &mut Painter, rc: Rect, label: &str, action: UiAction) {
    let size = if rc.height <= ControlH::COMPACT + 2.0 {
        ButtonSize::Compact
    } else {
        ButtonSize::Standard
    };
    let state = ControlState {
        hovered: p.is_hovered(&action),
        pressed: p.is_pressed(&action),
        focused: false,
        keyboard_focus_visible: false,
        disabled: false,
    };
    let aligned = r(
        rc.x,
        rc.y + (rc.height - size.height()) * 0.5,
        rc.width,
        size.height(),
    );
    components::button(
        p,
        aligned,
        label,
        ButtonVariant::Danger,
        size,
        state,
        Some(action),
    );
}

/// Cercle de focus clavier unifié (`components::focus_ring`), à l'extérieur du bouton.
fn focus_ring(p: &mut Painter, rc: Rect) {
    components::focus_ring(p, rc, Radius::SM, true);
}

/// Pied d'une boîte de dialogue. `confirm_focused` désigne le bouton visé par Entrée ;
/// `None` pour un formulaire, où Entrée valide toujours.
pub(crate) fn buttons(
    p: &mut Painter,
    card: Rect,
    pad: f32,
    cancel: UiAction,
    ok: (&str, UiAction),
    tone: Tone,
    confirm_focused: Option<bool>,
) {
    let bw = ((card.width - 2.0 * pad - BTN_GAP) / 2.0).clamp(40.0, BTN_MAX_W);
    let compact = bw < 96.0;
    let bh = if compact { ControlH::COMPACT } else { BTN_H };
    let by = card.y + card.height - pad - BTN_H + (BTN_H - bh) * 0.5;
    let ok_rect = r(card.x + card.width - pad - bw, by, bw, bh);
    let cancel_rect = r(ok_rect.x - BTN_GAP - bw, by, bw, bh);
    let label_pad = if compact { Space::SM } else { Space::MD }.min(bw * 0.25);
    let label_w = (bw - 2.0 * label_pad).max(8.0);
    let font_size = if compact {
        TypeScale::CHROME.size
    } else {
        TypeScale::BODY.size
    };
    small_button(
        p,
        cancel_rect,
        &fit_text("Annuler", label_w, font_size),
        cancel,
    );
    let ok_label = fit_text(ok.0, label_w, font_size);
    match tone {
        Tone::Accent => accent_button(p, ok_rect, &ok_label, ok.1),
        Tone::Danger => danger_fill_button(p, ok_rect, &ok_label, ok.1),
    }
    match confirm_focused {
        Some(true) => focus_ring(p, ok_rect),
        Some(false) => focus_ring(p, cancel_rect),
        None => {}
    }
}

/// Fenêtre trop petite pour une boîte lisible : message d'agrandissement et seule sortie sûre
/// (`cancel`). L'action elle-même n'est jamais exposée, afin qu'un consentement ou un effacement
/// ne soit pas validé sans que l'utilisateur puisse lire. Renvoie la carte.
pub(crate) fn too_small(p: &mut Painter, rc: Rect, message: &str, cancel: UiAction) -> Rect {
    let pal = p.pal;
    let pad = 8.0;
    let avail_h = (rc.height - 16.0).max(60.0);
    let btn_h = if avail_h < 140.0 {
        ControlH::COMPACT
    } else {
        BTN_H
    };
    let width = rc.width.clamp(40.0, 520.0);
    let iw = (width - 2.0 * pad).max(8.0);
    let max_lines = (((avail_h - 2.0 * pad - btn_h - 6.0) / LINE_H)
        .floor()
        .max(1.0)) as usize;
    let font_size = TypeScale::CAPTION.size;
    let lines = clamp_lines(wrap_text(message, iw, font_size), max_lines);
    let h = 2.0 * pad + lines.len() as f32 * LINE_H + 6.0 + btn_h;
    let frame = centered_card(rc, width, h);
    card(p, frame);
    for (i, line) in lines.iter().enumerate() {
        p.label(
            r(frame.x + pad, frame.y + pad + i as f32 * LINE_H, iw, LINE_H),
            line,
            font_size,
            pal.text_secondary,
        );
    }
    let bw = (frame.width - 2.0 * pad).clamp(24.0, BTN_MAX_W);
    let btn = r(
        frame.x + (frame.width - bw) / 2.0,
        frame.y + frame.height - pad - btn_h,
        bw,
        btn_h,
    );
    small_button(p, btn, "Annuler", cancel);
    frame
}

// ───────────────────────────── Confirmation ─────────────────────────────

pub(crate) struct Confirm<'a> {
    pub title: &'a str,
    pub body: &'a str,
    /// Erreur de la tentative précédente, le cas échéant.
    pub status: &'a [String],
    pub ok_label: &'a str,
    pub cancel: UiAction,
    pub ok: UiAction,
    pub confirm_focused: bool,
    pub too_small: &'a str,
}

/// Dessine une confirmation destructive centrée dans `area` (voile non compris) ; renvoie la carte.
pub(crate) fn draw_confirm(p: &mut Painter, area: Rect, confirm: Confirm<'_>) -> Rect {
    let pal = p.pal;
    let pad = padding(area);
    let width = CONFIRM_W.min(area.width - 16.0).max(120.0).min(area.width);
    let iw = (width - 2.0 * pad).max(8.0);
    let titles = wrap_text(confirm.title, iw, 15.0);
    let lines = wrap_text(confirm.body, iw, 12.5);
    let status_h = if confirm.status.is_empty() {
        0.0
    } else {
        confirm.status.len() as f32 * LINE_H + 6.0
    };
    let title_h = TITLE_H + titles.len().saturating_sub(1) as f32 * 20.0;
    let h = 2.0 * pad + title_h + lines.len() as f32 * BODY_LINE_H + 12.0 + status_h + BTN_H;
    if area.width < MIN_W || h > (area.height - 16.0).max(60.0) {
        return too_small(p, area, confirm.too_small, confirm.cancel);
    }
    let frame = centered_card(area, width, h);
    card(p, frame);
    let x = frame.x + pad;
    let mut y = frame.y + pad;
    for (i, line) in titles.iter().enumerate() {
        title(p, r(x, y + i as f32 * 20.0, iw, TITLE_H), line);
    }
    y += title_h;
    for line in &lines {
        p.label(r(x, y, iw, BODY_LINE_H), line, 12.5, pal.text_secondary);
        y += BODY_LINE_H;
    }
    for (i, line) in confirm.status.iter().enumerate() {
        p.label(
            r(x, y + 6.0 + i as f32 * LINE_H, iw, LINE_H),
            line,
            TypeScale::CAPTION.size,
            pal.danger,
        );
    }
    buttons(
        p,
        frame,
        pad,
        confirm.cancel,
        (confirm.ok_label, confirm.ok),
        Tone::Danger,
        Some(confirm.confirm_focused),
    );
    frame
}

impl PendingConfirmation {
    fn title(&self) -> String {
        match self {
            Self::ClearHistory => "Effacer tout l’historique ?".into(),
            Self::ClearBrowsingData => "Effacer les données de navigation ?".into(),
            Self::DeletePassword { .. } => "Supprimer ce mot de passe ?".into(),
            Self::DeleteBookmarks(ids) => {
                format!("Supprimer {} ?", counted(ids.len(), "favori", "favoris"))
            }
            Self::DeleteBookmarkFolder { .. } => "Supprimer ce dossier ?".into(),
        }
    }

    fn body(&self) -> String {
        match self {
            Self::ClearHistory => "Toutes les pages visitées et les recherches récentes seront \
                effacées. Cette action est irréversible."
                .into(),
            Self::ClearBrowsingData => "L’historique, les recherches récentes, les cookies et les \
                données des sites seront effacés ; vous serez déconnecté des sites. Vos favoris et \
                vos mots de passe sont conservés. Cette action est irréversible."
                .into(),
            Self::DeletePassword { site, username, .. } => {
                let site = truncate(&clean(site), 60);
                let username = truncate(&clean(username), 40);
                let account = if username.trim().is_empty() {
                    String::new()
                } else {
                    format!(" du compte « {username} »")
                };
                format!(
                    "Le mot de passe{account} pour {site} sera supprimé d’Imagine. Cette action \
                     est irréversible."
                )
            }
            Self::DeleteBookmarks(ids) if ids.len() == 1 => {
                "Le favori sélectionné sera supprimé. Cette action est irréversible.".into()
            }
            Self::DeleteBookmarks(_) => {
                "Les favoris sélectionnés seront supprimés. Cette action est irréversible.".into()
            }
            Self::DeleteBookmarkFolder {
                name,
                bookmarks,
                subfolders,
                ..
            } => {
                let name = truncate(&clean(name), 60);
                let mut content = Vec::new();
                if *bookmarks > 0 {
                    content.push(counted(*bookmarks, "favori", "favoris"));
                }
                if *subfolders > 0 {
                    content.push(counted(*subfolders, "sous-dossier", "sous-dossiers"));
                }
                format!(
                    "« {name} » sera supprimé avec son contenu : {}. Cette action est irréversible.",
                    content.join(" et ")
                )
            }
        }
    }

    fn confirm_label(&self) -> &'static str {
        match self {
            Self::ClearHistory | Self::ClearBrowsingData => "Effacer",
            _ => "Supprimer",
        }
    }
}

/// Dessine la confirmation en attente au centre de la fenêtre ; renvoie sa carte.
pub(crate) fn draw_pending(
    p: &mut Painter,
    viewport: Rect,
    pending: &PendingConfirmation,
    confirm_focused: bool,
) -> Rect {
    draw_confirm(
        p,
        viewport,
        Confirm {
            title: &pending.title(),
            body: &pending.body(),
            status: &[],
            ok_label: pending.confirm_label(),
            cancel: UiAction::CancelConfirmation,
            ok: UiAction::ConfirmPendingAction,
            confirm_focused,
            too_small: "Fenêtre trop petite : agrandissez-la pour lire et confirmer.",
        },
    )
}

// ───────────────────────────── Formulaire ─────────────────────────────

pub(crate) struct FormField<'a> {
    pub label: &'a str,
    pub placeholder: &'a str,
    /// Valeur affichée (déjà masquée pour un secret).
    pub value: &'a str,
    pub focus: FieldFocus,
    pub action: UiAction,
}

pub(crate) struct Form<'a> {
    pub title: &'a str,
    pub fields: Vec<FormField<'a>>,
    pub cancel: UiAction,
    pub submit: (&'a str, UiAction),
}

/// Densités d'un formulaire, de la plus confortable à la plus serrée.
struct Density {
    pad: f32,
    title_h: f32,
    /// Hauteur du libellé au-dessus du champ ; `0.0` : le libellé devient l'indication du champ.
    label_h: f32,
    field_h: f32,
    gap: f32,
}

const DENSITIES: [Density; 3] = [
    Density {
        pad: 20.0,
        title_h: 32.0,
        label_h: 20.0,
        field_h: 34.0,
        gap: 10.0,
    },
    Density {
        pad: 12.0,
        title_h: 28.0,
        label_h: 0.0,
        field_h: 32.0,
        gap: 8.0,
    },
    Density {
        pad: 8.0,
        title_h: 24.0,
        label_h: 0.0,
        field_h: 26.0,
        gap: 4.0,
    },
];

/// Dessine le voile et le formulaire dans la couche overlay, au-dessus de la page `area`.
pub(crate) fn draw_form(p: &mut Painter, area: Rect, form: Form<'_>, dialog_progress: f32) {
    let progress = dialog_progress.clamp(0.0, 1.0);
    let mut layer = p.layer();
    scrim_alpha(&mut layer, area, 0.0, progress, form.cancel.clone());
    let after_scrim = layer.hits.len();
    if area.width < 40.0 || area.height < 60.0 {
        // Même le message d'agrandissement ne tient pas : un clic ou Échap annule.
        p.append_modal_overlay(layer, after_scrim);
        return;
    }
    let n = form.fields.len() as f32;
    let height =
        |d: &Density| 2.0 * d.pad + d.title_h + n * (d.label_h + d.field_h + d.gap) + 6.0 + BTN_H;
    let density = DENSITIES
        .iter()
        .find(|d| height(d) <= area.height - 8.0)
        .filter(|_| area.width >= MIN_W);
    let mut card_layer = layer.layer();
    let frame = match density {
        None => too_small(
            &mut card_layer,
            area,
            "Fenêtre trop petite : agrandissez-la pour remplir ce formulaire.",
            form.cancel,
        ),
        Some(d) => {
            let h = height(d);
            let w = CONFIRM_W.min(area.width - 16.0);
            let frame = r(
                area.x + (area.width - w) / 2.0,
                area.y + (area.height - h) / 2.0,
                w,
                h,
            );
            card(&mut card_layer, frame);
            let (x, iw) = (frame.x + d.pad, w - 2.0 * d.pad);
            let mut y = frame.y + d.pad;
            title(&mut card_layer, r(x, y - 4.0, iw, d.title_h), form.title);
            y += d.title_h;
            for field in form.fields {
                let mut placeholder = field.placeholder;
                if d.label_h > 0.0 {
                    let color = card_layer.pal.text_secondary;
                    card_layer.label(
                        r(x, y, iw, d.label_h),
                        &fit_text(field.label, iw, TypeScale::CAPTION.size),
                        TypeScale::CAPTION.size,
                        color,
                    );
                    y += d.label_h;
                } else {
                    placeholder = field.label;
                }
                text_field(
                    &mut card_layer,
                    r(x, y, iw, d.field_h),
                    field.value,
                    placeholder,
                    field.focus,
                    field.action,
                );
                y += d.field_h + d.gap;
            }
            buttons(
                &mut card_layer,
                frame,
                d.pad,
                form.cancel,
                form.submit,
                Tone::Accent,
                None,
            );
            frame
        }
    };
    card_layer.multiply_alpha(progress);
    card_layer.translate_visual(0.0, modal_slide_y(area, frame, progress));
    layer.append(card_layer);
    p.append_modal_overlay(layer, after_scrim);
}
