//! Page interne `imagine://extensions` : gestionnaire des extensions installées,
//! catalogue intégré hors ligne « Imagine Store », consentement avant installation ou
//! mise à jour vérifiée et confirmation de suppression.
//!
//! Aucun contenu n'est tronqué quand il s'agit de droits : les lignes sont repliées puis
//! réparties sur plusieurs pages (liste, catalogue ou fenêtre de consentement) si la fenêtre est petite.

use imagine_core::catalog::{catalog_status, CatalogItem, CatalogItemStatus};
use imagine_core::extensions::ExtensionManifest;
use imagine_core::webextensions::WebExtension;
use imagine_engine::Rect;
use imagine_gpu::{Color, FontWeight, Quad, TextAlign};

use crate::customize::draw_switch;
use crate::draw::{r, truncate, Painter};
use crate::layout::RenderInput;
use crate::pages::{accent_button, small_button};
use crate::state::{ExtensionsView, UiAction, UiState};

/// Hauteur d'une ligne de droit.
const LINE_H: f32 = 16.0;
const RIGHT_SIZE: f32 = 11.5;
/// Retrait du texte d'un droit après sa puce.
const BULLET_W: f32 = 12.0;
const ROW_PAD: f32 = 10.0;
const ROW_GAP: f32 = 8.0;
const PAGER_H: f32 = 30.0;
const SWITCH_W: f32 = 40.0;
const SWITCH_H: f32 = 22.0;
const BTN_H: f32 = 28.0;
const MODAL_BTN_H: f32 = 34.0;
const MODAL_MAX_H: f32 = 480.0;
/// Largeur minimale du contenu pour une fenêtre modale complète.
const MIN_MODAL_W: f32 = 160.0;
const ADD_LABEL: &str = "+ Ajouter un fichier";
const WEB_LABEL: &str = "WebExtension MV3 expérimentale";

/// Données communes au consentement et aux cartes de la liste.
struct ExtensionView<'a> {
    id: &'a str,
    name: &'a str,
    version: &'a str,
    description: &'a str,
    web: bool,
    permissions: Vec<String>,
}

impl<'a> ExtensionView<'a> {
    fn imagine(m: &'a ExtensionManifest) -> Self {
        Self {
            id: &m.id,
            name: &m.name,
            version: &m.version,
            description: &m.description,
            web: false,
            permissions: m.permissions(),
        }
    }

    fn web(m: &'a WebExtension) -> Self {
        Self {
            id: &m.id,
            name: &m.name,
            version: &m.version,
            description: &m.description,
            web: true,
            permissions: m.permissions(),
        }
    }
}

/// Largeur estimée d'un texte (volontairement prudente : on replie plutôt que de couper).
fn text_w(s: &str, size: f32) -> f32 {
    s.chars().count() as f32 * size * 0.58
}

fn fit_text(text: &str, w: f32, size: f32) -> String {
    truncate(text, ((w / (size * 0.56)).floor() as usize).max(1))
}

/// Retire les caractères de contrôle d'un texte venant d'un fichier.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Replie `text` sur des lignes d'au plus `width` pixels, sans rien perdre : un mot trop
/// long (un domaine, par exemple) est coupé au caractère plutôt que tronqué.
fn wrap_text(text: &str, width: f32, size: f32) -> Vec<String> {
    let max = ((width / (size * 0.58)).floor() as usize).max(1);
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0usize;
    for word in text.split_whitespace() {
        let mut chars: Vec<char> = word.chars().collect();
        loop {
            let wl = chars.len();
            let sep = usize::from(cur_len > 0);
            if cur_len + sep + wl <= max {
                if sep == 1 {
                    cur.push(' ');
                }
                cur.extend(chars.iter());
                cur_len += sep + wl;
                break;
            }
            if cur_len > 0 {
                lines.push(std::mem::take(&mut cur));
                cur_len = 0;
                continue;
            }
            // Mot plus large qu'une ligne : coupe au caractère.
            let rest = chars.split_off(max);
            lines.push(chars.into_iter().collect());
            chars = rest;
        }
    }
    if cur_len > 0 {
        lines.push(cur);
    }
    lines
}

/// Limite à `max` lignes ; la dernière reçoit « … » si du texte est retiré (texte non critique).
fn clamp_lines(mut lines: Vec<String>, max: usize) -> Vec<String> {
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

/// Droits d'un manifeste, repliés : `(première ligne du droit, texte)`.
fn rights_lines(permissions: &[String], width: f32) -> Vec<(bool, String)> {
    if permissions.is_empty() {
        return vec![(true, "Aucun droit particulier".to_string())];
    }
    let mut out = Vec::new();
    for right in permissions {
        let wrapped = wrap_text(&clean(right), (width - BULLET_W).max(8.0), RIGHT_SIZE);
        if wrapped.is_empty() {
            out.push((true, String::new()));
        }
        for (i, line) in wrapped.into_iter().enumerate() {
            out.push((i == 0, line));
        }
    }
    out
}

/// Découpe `lines` en pages de `cap` lignes au plus, sans couper un droit en deux
/// tant qu'il tient sur une page.
fn page_ranges(lines: &[(bool, String)], cap: usize) -> Vec<(usize, usize)> {
    let cap = cap.max(1);
    let mut out = Vec::new();
    let mut start = 0;
    while start < lines.len() {
        let mut end = (start + cap).min(lines.len());
        if end < lines.len() && !lines[end].0 {
            let mut s = end;
            while s > start && !lines[s].0 {
                s -= 1;
            }
            if s > start {
                end = s;
            }
        }
        out.push((start, end));
        start = end;
    }
    if out.is_empty() {
        out.push((0, 0));
    }
    out
}

fn draw_rights(p: &mut Painter, lines: &[(bool, String)], x: f32, mut y: f32, width: f32) -> f32 {
    let pal = p.pal;
    for (first, line) in lines {
        if *first {
            p.label(r(x, y, BULLET_W, LINE_H), "•", RIGHT_SIZE, pal.text_muted);
        }
        p.label(
            r(x + BULLET_W, y, (width - BULLET_W).max(0.0), LINE_H),
            line,
            RIGHT_SIZE,
            pal.text_primary,
        );
        y += LINE_H;
    }
    y
}

/// Colonne centrale de la page.
fn column(rc: Rect, max_w: f32) -> Rect {
    let side = if rc.width >= 320.0 { 24.0 } else { 8.0 };
    let w = max_w.min(rc.width - 2.0 * side).max(100.0).min(rc.width);
    let top = if rc.height < 160.0 {
        6.0
    } else if rc.height < 360.0 {
        10.0
    } else {
        28.0
    };
    r(
        rc.x + (rc.width - w) / 2.0,
        rc.y + top,
        w,
        (rc.height - top).max(0.0),
    )
}

fn danger_button(p: &mut Painter, rc: Rect, label: &str, action: UiAction) {
    let pal = p.pal;
    let fill = if p.is_hovered(&action) {
        pal.surface_hover
    } else {
        pal.surface_alt
    };
    p.bordered(rc, fill, 8.0, pal.border);
    p.centered(rc, label, 12.0, pal.danger, FontWeight::Medium);
    p.hit(rc, action);
}

/// Bouton d'une pagination ; désactivé (sans zone de clic) quand `action` vaut `None`.
fn pager_button(p: &mut Painter, rc: Rect, label: &str, action: Option<UiAction>) {
    match action {
        Some(action) => small_button(p, rc, label, action),
        None => {
            let pal = p.pal;
            p.bordered(rc, pal.surface, 8.0, pal.border);
            p.centered(rc, label, 12.0, pal.text_muted, FontWeight::Regular);
        }
    }
}

/// Barre « ‹ Précédent · Page n/N · Suivant › ».
fn pager(
    p: &mut Painter,
    rc: Rect,
    page: usize,
    pages: usize,
    total: Option<usize>,
    make: fn(usize) -> UiAction,
) {
    let pal = p.pal;
    let compact = rc.width < 260.0;
    let bw = if compact { 36.0 } else { 92.0 };
    let (prev_l, next_l) = if compact {
        ("‹", "›")
    } else {
        ("‹ Précédent", "Suivant ›")
    };
    let prev = r(rc.x, rc.y, bw, rc.height);
    let next = r(rc.x + rc.width - bw, rc.y, bw, rc.height);
    pager_button(p, prev, prev_l, (page > 0).then(|| make(page - 1)));
    pager_button(p, next, next_l, (page + 1 < pages).then(|| make(page + 1)));
    let mid = r(
        rc.x + bw + 6.0,
        rc.y,
        (rc.width - 2.0 * bw - 12.0).max(0.0),
        rc.height,
    );
    let label = match total {
        Some(n) if mid.width >= 200.0 => format!("Page {}/{} · {n} extensions", page + 1, pages),
        _ => format!("Page {}/{}", page + 1, pages),
    };
    p.text_ex(
        mid,
        &label,
        12.0,
        pal.text_secondary,
        FontWeight::Medium,
        TextAlign::Center,
    );
}

/// Carte de texte (statut ou explication) ; renvoie la hauteur occupée.
fn text_card(p: &mut Painter, rc: Rect, title: Option<&str>, lines: &[String], size: f32) -> f32 {
    let pal = p.pal;
    let title_h = if title.is_some() { 24.0 } else { 0.0 };
    let h = 2.0 * 10.0 + title_h + lines.len() as f32 * LINE_H;
    let card = r(rc.x, rc.y, rc.width, h);
    p.bordered(card, pal.surface, 10.0, pal.border);
    let mut y = card.y + 10.0;
    if let Some(t) = title {
        p.text_ex(
            r(card.x + 12.0, y, card.width - 24.0, 24.0),
            t,
            13.5,
            pal.text_primary,
            FontWeight::SemiBold,
            TextAlign::Left,
        );
        y += 24.0;
    }
    for line in lines {
        p.label(
            r(card.x + 12.0, y, card.width - 24.0, LINE_H),
            line,
            size,
            pal.text_secondary,
        );
        y += LINE_H;
    }
    h
}

// ───────────────────────────── Liste & Catalogue ─────────────────────────────

/// Fragment d'une extension affiché sur une page de la liste ou du catalogue.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Segment {
    index: usize,
    from: usize,
    to: usize,
    first: bool,
}

#[derive(Debug, Clone, Copy)]
struct PaginateItem {
    first_fixed_h: f32,
    cont_fixed_h: f32,
    n_lines: usize,
}

/// Hauteur d'un fragment d'extension installée hors lignes de droits.
fn installed_fixed_h(first: bool, has_desc: bool, has_update: bool, narrow: bool) -> f32 {
    let head = if narrow { 22.0 + 4.0 + BTN_H } else { BTN_H };
    let desc = if first && has_desc { 18.0 } else { 0.0 };
    let upd = if first && has_update {
        BTN_H + 6.0
    } else {
        0.0
    };
    ROW_PAD + head + desc + upd + 20.0 + ROW_PAD
}

/// Hauteur d'un fragment d'entrée du catalogue hors lignes de droits.
fn catalog_fixed_h(first: bool, has_desc: bool, narrow: bool) -> f32 {
    let head = if narrow { 22.0 + 4.0 + BTN_H } else { BTN_H };
    let meta = if first { 16.0 } else { 0.0 };
    let desc = if first && has_desc { 16.0 } else { 0.0 };
    ROW_PAD + head + meta + desc + 18.0 + ROW_PAD
}

/// Répartit les éléments en pages de hauteur `avail`, en scindant au besoin les droits
/// d'une extension trop longue pour qu'aucun ne soit perdu.
fn paginate(items: &[PaginateItem], avail: f32) -> Vec<Vec<Segment>> {
    let mut pages: Vec<Vec<Segment>> = vec![Vec::new()];
    let mut used = 0.0_f32;
    for (index, item) in items.iter().enumerate() {
        let (mut from, mut first) = (0, true);
        loop {
            let remaining = item.n_lines - from;
            let fixed = if first {
                item.first_fixed_h
            } else {
                item.cont_fixed_h
            };
            let page_empty = pages.last().is_some_and(Vec::is_empty);
            let gap = if page_empty { 0.0 } else { ROW_GAP };
            let free = avail - used - gap;
            let fit = if free >= fixed + LINE_H {
                ((free - fixed) / LINE_H).floor() as usize
            } else {
                0
            };
            let whole_on_fresh_page = fixed + remaining as f32 * LINE_H <= avail;
            let take = if fit >= remaining {
                remaining
            } else if page_empty {
                fit.max(1)
            } else if whole_on_fresh_page {
                0
            } else {
                fit
            };
            if take == 0 {
                pages.push(Vec::new());
                used = 0.0;
                continue;
            }
            let page = pages.last_mut().expect("au moins une page");
            page.push(Segment {
                index,
                from,
                to: from + take,
                first,
            });
            used += gap + fixed + take as f32 * LINE_H;
            from += take;
            first = false;
            if from >= item.n_lines {
                break;
            }
            pages.push(Vec::new());
            used = 0.0;
        }
    }
    pages
}

#[allow(clippy::too_many_arguments)]
fn draw_segment(
    p: &mut Painter,
    card: Rect,
    m: &ExtensionView<'_>,
    enabled: bool,
    update_ver: Option<&str>,
    rights: &[(bool, String)],
    seg: Segment,
    narrow: bool,
) {
    let pal = p.pal;
    p.bordered(card, pal.surface, 10.0, pal.border);
    let inner_x = card.x + 12.0;
    let inner_w = (card.width - 24.0).max(0.0);
    let mut name = format!("{} · {}", clean(m.name), clean(m.version));
    if !seg.first {
        name.push_str(" (suite)");
    }
    let remove = UiAction::RequestRemoveExtension(m.id.to_owned());
    let toggle = UiAction::ToggleExtension(m.id.to_owned());
    let state = if enabled { "Activée" } else { "Désactivée" };
    let mut y = card.y + ROW_PAD;
    if narrow {
        p.text_ex(
            r(inner_x, y, inner_w, 22.0),
            &fit_text(&name, inner_w, 13.0),
            13.0,
            pal.text_primary,
            FontWeight::SemiBold,
            TextAlign::Left,
        );
        y += 26.0;
        let sw = r(inner_x, y + (BTN_H - SWITCH_H) / 2.0, SWITCH_W, SWITCH_H);
        draw_switch(p, sw, enabled, true);
        p.hit(sw, toggle);
        let btn_w = 84.0_f32.min((inner_w - SWITCH_W - 8.0).max(28.0));
        let btn = r(card.x + card.width - 12.0 - btn_w, y, btn_w, BTN_H);
        let label_w = (btn.x - 8.0 - (sw.x + SWITCH_W + 8.0)).max(0.0);
        if label_w >= text_w(state, 12.0) {
            p.label(
                r(sw.x + SWITCH_W + 8.0, y, label_w, BTN_H),
                state,
                12.0,
                pal.text_secondary,
            );
        }
        danger_button(
            p,
            btn,
            if btn_w >= 80.0 { "Supprimer" } else { "✕" },
            remove,
        );
    } else {
        let btn = r(card.x + card.width - 12.0 - 84.0, y, 84.0, BTN_H);
        let sw = r(
            btn.x - 10.0 - SWITCH_W,
            y + (BTN_H - SWITCH_H) / 2.0,
            SWITCH_W,
            SWITCH_H,
        );
        let label = r(sw.x - 8.0 - 76.0, y, 76.0, BTN_H);
        p.text_ex(
            label,
            state,
            12.0,
            pal.text_secondary,
            FontWeight::Regular,
            TextAlign::Right,
        );
        let name_w = (label.x - 8.0 - inner_x).max(0.0);
        p.text_ex(
            r(inner_x, y, name_w, BTN_H),
            &fit_text(&name, name_w, 13.0),
            13.0,
            pal.text_primary,
            FontWeight::SemiBold,
            TextAlign::Left,
        );
        draw_switch(p, sw, enabled, true);
        p.hit(sw, toggle);
        danger_button(p, btn, "Supprimer", remove);
    }
    y += BTN_H;
    if seg.first && !m.description.trim().is_empty() {
        p.label(
            r(inner_x, y, inner_w, 18.0),
            &fit_text(&clean(m.description), inner_w, 12.0),
            12.0,
            pal.text_muted,
        );
        y += 18.0;
    }
    if seg.first {
        if let Some(new_ver) = update_ver {
            y += 3.0;
            let upd_w = (text_w("Mettre à jour", 12.5) + 20.0).min(inner_w);
            let upd_btn = r(card.x + card.width - 12.0 - upd_w, y, upd_w, BTN_H);
            let note_w = (upd_btn.x - 8.0 - inner_x).max(0.0);
            if note_w >= 70.0 {
                let note = format!("Mise à jour vérifiée disponible ({})", clean(new_ver));
                p.label(
                    r(inner_x, y, note_w, BTN_H),
                    &fit_text(&note, note_w, 12.0),
                    12.0,
                    pal.text_secondary,
                );
            }
            accent_button(
                p,
                upd_btn,
                &fit_text("Mettre à jour", (upd_w - 10.0).max(8.0), 12.5),
                UiAction::InstallCatalogExtension(m.id.to_owned()),
            );
            y += BTN_H + 3.0;
        }
    }
    let title = if m.web && inner_w >= 365.0 {
        "WebExtension MV3 expérimentale · Droits accordés"
    } else if m.web && inner_w >= 210.0 {
        WEB_LABEL
    } else if m.web {
        "MV3 expérimentale"
    } else {
        "Imagine · Droits accordés"
    };
    p.text_ex(
        r(inner_x, y, inner_w, 20.0),
        title,
        12.0,
        pal.text_secondary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    y += 20.0;
    draw_rights(p, &rights[seg.from..seg.to], inner_x, y, inner_w);
}

fn draw_catalog_segment(
    p: &mut Painter,
    card: Rect,
    item: &CatalogItem,
    status: CatalogItemStatus,
    rights: &[(bool, String)],
    seg: Segment,
    narrow: bool,
) {
    let pal = p.pal;
    p.bordered(card, pal.surface, 10.0, pal.border);
    let inner_x = card.x + 12.0;
    let inner_w = (card.width - 24.0).max(0.0);
    let m = &item.manifest;
    let mut name = format!("{} · {}", clean(&m.name), clean(&m.version));
    if !seg.first {
        name.push_str(" (suite)");
    }

    let conflict = matches!(status, CatalogItemStatus::LocalConflict { .. });
    let (btn_label, btn_w, action, installed_note) = match status {
        CatalogItemStatus::Available => (
            "Installer",
            94.0_f32.min(inner_w),
            Some(UiAction::InstallCatalogExtension(m.id.clone())),
            None,
        ),
        CatalogItemStatus::UpdateAvailable { installed_version } => (
            "Mettre à jour",
            110.0_f32.min(inner_w),
            Some(UiAction::InstallCatalogExtension(m.id.clone())),
            Some(format!("Installée : {}", clean(&installed_version))),
        ),
        CatalogItemStatus::Installed => ("Installée", 88.0_f32.min(inner_w), None, None),
        // Homonyme importé localement : aucune action, jamais présenté comme vérifié.
        CatalogItemStatus::LocalConflict { installed_version } => (
            "Conflit local",
            110.0_f32.min(inner_w),
            None,
            Some(format!("Import local : {}", clean(&installed_version))),
        ),
    };

    let draw_action = |p: &mut Painter, rc: Rect, label: &str, act: Option<UiAction>| {
        let fitted = fit_text(label, (rc.width - 10.0).max(8.0), 12.0);
        match act {
            Some(a) => accent_button(p, rc, &fitted, a),
            None => {
                p.bordered(rc, pal.badge_bg, 8.0, pal.border);
                p.centered(rc, &fitted, 12.0, pal.text_secondary, FontWeight::Medium);
            }
        }
    };

    let mut y = card.y + ROW_PAD;
    if narrow {
        p.text_ex(
            r(inner_x, y, inner_w, 22.0),
            &fit_text(&name, inner_w, 13.0),
            13.0,
            pal.text_primary,
            FontWeight::SemiBold,
            TextAlign::Left,
        );
        y += 26.0;
        let action_rc = r(card.x + card.width - 12.0 - btn_w, y, btn_w, BTN_H);
        if let Some(note) = &installed_note {
            let note_w = (action_rc.x - 8.0 - inner_x).max(0.0);
            if note_w >= 24.0 {
                p.label(
                    r(inner_x, y, note_w, BTN_H),
                    &fit_text(note, note_w, 11.5),
                    11.5,
                    pal.text_secondary,
                );
            }
        }
        draw_action(p, action_rc, btn_label, action);
    } else {
        let action_rc = r(card.x + card.width - 12.0 - btn_w, y, btn_w, BTN_H);
        let mut right_edge = action_rc.x;
        if let Some(note) = &installed_note {
            let note_w = (text_w(note, 11.5) + 8.0).min((right_edge - inner_x - 80.0).max(0.0));
            if note_w >= 40.0 {
                let note_rc = r(right_edge - 8.0 - note_w, y, note_w, BTN_H);
                p.text_ex(
                    note_rc,
                    &fit_text(note, note_w, 11.5),
                    11.5,
                    pal.text_secondary,
                    FontWeight::Regular,
                    TextAlign::Right,
                );
                right_edge = note_rc.x;
            }
        }
        let name_w = (right_edge - 8.0 - inner_x).max(0.0);
        p.text_ex(
            r(inner_x, y, name_w, BTN_H),
            &fit_text(&name, name_w, 13.0),
            13.0,
            pal.text_primary,
            FontWeight::SemiBold,
            TextAlign::Left,
        );
        draw_action(p, action_rc, btn_label, action);
    }
    y += BTN_H;

    if seg.first {
        let cat = item.category.label();
        let publisher = clean(&item.publisher);
        let (full_tail, short_tail) = if conflict {
            // L'installation en place est locale : jamais présentée comme vérifiée.
            (
                " · Non installée : un import local porte le même identifiant",
                " · Non installée : import local",
            )
        } else {
            (" · Vérifiée · hors ligne", " · Vérifiée")
        };
        let full_meta = format!("{cat} · {publisher}{full_tail}");
        let compact_pub = format!("{cat} · {}{full_tail}", truncate(&publisher, 16));
        let short_meta = format!("{cat} · {publisher}{short_tail}");
        let meta = if inner_w >= text_w(&full_meta, 11.5) {
            full_meta
        } else if inner_w >= text_w(&compact_pub, 11.5) {
            compact_pub
        } else if inner_w >= text_w(&short_meta, 11.5) {
            short_meta
        } else {
            fit_text(&short_meta, inner_w, 11.5)
        };
        p.label(
            r(inner_x, y, inner_w, 16.0),
            &meta,
            11.5,
            pal.text_secondary,
        );
        y += 16.0;

        if !m.description.trim().is_empty() {
            p.label(
                r(inner_x, y, inner_w, 16.0),
                &fit_text(&clean(&m.description), inner_w, 12.0),
                12.0,
                pal.text_muted,
            );
            y += 16.0;
        }
    }

    let rights_heading = if inner_w >= 260.0 {
        "Imagine Store · Droits demandés"
    } else {
        "Droits demandés"
    };
    p.text_ex(
        r(inner_x, y, inner_w, 18.0),
        rights_heading,
        12.0,
        pal.text_secondary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    y += 18.0;
    draw_rights(p, &rights[seg.from..seg.to], inner_x, y, inner_w);
}

fn draw_view_tab(p: &mut Painter, rc: Rect, label: &str, active: bool, action: UiAction) {
    if active {
        let pal = p.pal;
        let fill = if p.is_hovered(&action) {
            pal.surface_hover
        } else {
            pal.accent_soft
        };
        p.bordered(rc, fill, 8.0, pal.accent);
        p.centered(rc, label, 12.0, pal.text_primary, FontWeight::SemiBold);
        p.hit(rc, action);
    } else {
        small_button(p, rc, label, action);
    }
}

fn draw_view_tabs(p: &mut Painter, ui: &UiState, rc: Rect) {
    const GAP: f32 = 8.0;
    let tab_w = ((rc.width - GAP) / 2.0).clamp(20.0, 220.0);
    let avail_w = (tab_w - 16.0).max(0.0);
    let installed_n = ui.extensions.len() + ui.webextensions.len();
    let catalog_n = ui.extension_catalog.len();
    let updates_n = ui
        .extension_catalog
        .iter()
        .filter(|c| {
            matches!(
                catalog_status(c, &ui.extensions),
                CatalogItemStatus::UpdateAvailable { .. }
            )
        })
        .count();

    let inst_full = format!("Installées ({installed_n})");
    let inst_label = if avail_w >= text_w(&inst_full, 12.0) {
        inst_full
    } else if avail_w >= text_w("Installées", 12.0) {
        "Installées".to_string()
    } else {
        fit_text("Installées", avail_w, 12.0)
    };

    let cat_with_upd = format!("Catalogue ({catalog_n} · {updates_n} maj)");
    let cat_with_cnt = format!("Catalogue ({catalog_n})");
    let cat_label = if updates_n > 0 && avail_w >= text_w(&cat_with_upd, 12.0) {
        cat_with_upd
    } else if avail_w >= text_w(&cat_with_cnt, 12.0) {
        cat_with_cnt
    } else if avail_w >= text_w("Catalogue", 12.0) {
        "Catalogue".to_string()
    } else {
        fit_text("Catalogue", avail_w, 12.0)
    };

    draw_view_tab(
        p,
        r(rc.x, rc.y, tab_w, rc.height),
        &inst_label,
        ui.extensions_view == ExtensionsView::Installed,
        UiAction::SetExtensionsView(ExtensionsView::Installed),
    );
    draw_view_tab(
        p,
        r(rc.x + tab_w + GAP, rc.y, tab_w, rc.height),
        &cat_label,
        ui.extensions_view == ExtensionsView::Catalog,
        UiAction::SetExtensionsView(ExtensionsView::Catalog),
    );
}

pub(crate) fn draw(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    let pal = p.pal;
    let ui = input.ui;
    let col = column(rc, 760.0);
    let wide = col.width >= 440.0;
    let very_short = rc.height < 160.0;
    let short = rc.height < 360.0;
    let bottom = rc.y + rc.height - 10.0;

    // ── En-tête ──
    let compact_title = short || col.width < 320.0;
    let title_h = if very_short {
        24.0
    } else if short {
        30.0
    } else {
        34.0
    };
    let title_size = if compact_title { 18.0 } else { 22.0 };
    let add_w = (text_w(ADD_LABEL, 12.5) + 12.0).min(col.width);
    // Le bouton se place à droite du titre dès qu'il y a la place : gagne une ligne en petite fenêtre.
    let inline_add = col.width - add_w - 8.0 >= text_w("Extensions", title_size);
    let title_w = if inline_add && !ui.extension_private {
        col.width - add_w - 8.0
    } else {
        col.width
    };
    p.text_ex(
        r(col.x, col.y, title_w, title_h),
        "Extensions",
        title_size,
        pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    let mut y = col.y + title_h;
    if !short && !ui.extension_private {
        let sub = match ui.extensions_view {
            ExtensionsView::Installed if col.width >= 360.0 => {
                "Choisissez un fichier .imagine-ext ou le manifest.json d’une WebExtension MV3 expérimentale."
            }
            ExtensionsView::Installed => "Choisissez un fichier .imagine-ext ou manifest.json.",
            ExtensionsView::Catalog if col.width >= 360.0 => {
                "Catalogue Imagine Store intégré hors ligne : chaque paquet est vérifié par empreinte SHA-256."
            }
            ExtensionsView::Catalog => "Catalogue Imagine Store vérifié hors ligne (SHA-256).",
        };
        for line in clamp_lines(wrap_text(sub, col.width, 12.5), 2) {
            p.label(r(col.x, y, col.width, 20.0), &line, 12.5, pal.text_muted);
            y += 18.0;
        }
        y += 2.0;
    }
    if !ui.extension_private {
        let add = if inline_add {
            r(
                col.x + col.width - add_w,
                col.y + (title_h - 30.0).max(0.0) / 2.0,
                add_w,
                30.0,
            )
        } else {
            let gap = if very_short { 2.0 } else { 4.0 };
            let bh = if very_short {
                28.0
            } else if short {
                30.0
            } else {
                32.0
            };
            let a = r(col.x, y + gap, col.width, bh);
            y = a.y + a.height;
            a
        };
        if add.y + add.height <= rc.y + rc.height {
            accent_button(p, add, ADD_LABEL, UiAction::AddExtension);
        }
        y += 8.0;
        if y + BTN_H <= rc.y + rc.height {
            draw_view_tabs(p, ui, r(col.x, y, col.width, BTN_H));
        }
        y += BTN_H + 8.0;
    } else {
        y += 12.0;
    }

    // ── Statut ──
    if let Some(status) = ui
        .extension_status
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let lines = clamp_lines(wrap_text(&clean(status), col.width - 24.0, 12.0), 3);
        let h = text_card(p, r(col.x, y, col.width, 0.0), None, &lines, 12.0);
        y += h + 10.0;
    }

    // ── Navigation privée ──
    if ui.extension_private {
        let body = "Aucune extension n'est chargée dans une fenêtre privée, et rien ne peut y être installé, activé, désactivé ni supprimé. Ouvrez une fenêtre normale pour gérer vos extensions.";
        let lines = wrap_text(body, col.width - 24.0, 12.0);
        text_card(
            p,
            r(col.x, y, col.width, 0.0),
            Some("Indisponible en navigation privée"),
            &lines,
            12.0,
        );
        return;
    }

    // ── Vue active ──
    match ui.extensions_view {
        ExtensionsView::Installed => {
            if ui.extensions.is_empty() && ui.webextensions.is_empty() {
                let body = "Les extensions Imagine personnalisent le navigateur. Les WebExtensions expérimentales peuvent exécuter du code sur des origines HTTPS exactes. Vérifiez les droits demandés avant l’installation.";
                let mut lines = wrap_text(body, col.width - 24.0, 12.0);
                if !ui.extension_catalog.is_empty() {
                    let rem = (rc.y + rc.height - 6.0) - y;
                    let max_body = ((rem - 44.0 - 8.0 - BTN_H) / LINE_H).floor();
                    if max_body >= 1.0 && (max_body as usize) < lines.len() {
                        lines = clamp_lines(lines, max_body as usize);
                    }
                    let h = text_card(
                        p,
                        r(col.x, y, col.width, 0.0),
                        Some("Aucune extension installée"),
                        &lines,
                        12.0,
                    );
                    let btn_y = y + h + 8.0;
                    if btn_y + BTN_H <= rc.y + rc.height {
                        let bw = (text_w("Parcourir le catalogue", 12.5) + 24.0).min(col.width);
                        accent_button(
                            p,
                            r(col.x, btn_y, bw, BTN_H),
                            &fit_text("Parcourir le catalogue", (bw - 10.0).max(8.0), 12.5),
                            UiAction::SetExtensionsView(ExtensionsView::Catalog),
                        );
                    }
                } else {
                    text_card(
                        p,
                        r(col.x, y, col.width, 0.0),
                        Some("Aucune extension installée"),
                        &lines,
                        12.0,
                    );
                }
            } else {
                draw_list(p, input, col, y, bottom, wide);
            }
        }
        ExtensionsView::Catalog => {
            if ui.extension_catalog.is_empty() {
                let body = "Aucune extension du catalogue intégré Imagine Store n’est disponible. Vous pouvez toujours installer un paquet local via « + Ajouter un fichier ».";
                let lines = wrap_text(body, col.width - 24.0, 12.0);
                text_card(
                    p,
                    r(col.x, y, col.width, 0.0),
                    Some("Catalogue indisponible"),
                    &lines,
                    12.0,
                );
            } else {
                draw_catalog(p, input, col, y, bottom, wide);
            }
        }
    }

    // ── Fenêtres modales ──
    // Même priorité que ConfirmInstall dans l’application.
    let pending = ui
        .webextension_pending
        .as_ref()
        .map(ExtensionView::web)
        .or_else(|| ui.extension_pending.as_ref().map(ExtensionView::imagine));
    let remove_id = ui.extension_pending_remove.as_deref();
    if pending.is_some() || remove_id.is_some() {
        let mut modal = Painter::new(Color::TRANSPARENT, pal, ui.hovered_action.clone());
        let scrim = Color::from_hex_alpha(
            0x000000,
            if input.theme == imagine_core::ResolvedTheme::Dark {
                0.40
            } else {
                0.18
            },
        );
        modal.quad(rc, scrim, 0.0);
        modal.hit(rc, UiAction::NoOp);
        if let Some(m) = pending {
            draw_consent(&mut modal, input, rc, m);
        } else if let Some(id) = remove_id {
            draw_remove_confirm(&mut modal, input, rc, id);
        }
        p.append_as_overlay(modal);
    }
}

fn draw_list(
    p: &mut Painter,
    input: &RenderInput<'_>,
    col: Rect,
    top: f32,
    bottom: f32,
    wide: bool,
) {
    let ui = input.ui;
    let narrow = !wide;
    let inner_w = (col.width - 24.0).max(8.0);
    let extensions: Vec<_> = ui
        .extensions
        .iter()
        .map(|e| (ExtensionView::imagine(&e.manifest), e.enabled))
        .chain(
            ui.webextensions
                .iter()
                .map(|e| (ExtensionView::web(e), e.enabled)),
        )
        .collect();
    let updates: Vec<Option<&str>> = extensions
        .iter()
        .map(|(e, _)| {
            if e.web {
                return None;
            }
            ui.extension_catalog
                .iter()
                .find(|c| c.manifest.id == e.id)
                .and_then(|c| match catalog_status(c, &ui.extensions) {
                    CatalogItemStatus::UpdateAvailable { .. } => Some(c.manifest.version.as_str()),
                    _ => None,
                })
        })
        .collect();
    let rights: Vec<_> = extensions
        .iter()
        .map(|(e, _)| rights_lines(&e.permissions, inner_w))
        .collect();
    let items: Vec<_> = extensions
        .iter()
        .zip(&updates)
        .zip(&rights)
        .map(|(((e, _), upd), lines)| {
            let has_desc = !e.description.trim().is_empty();
            let has_update = upd.is_some();
            PaginateItem {
                first_fixed_h: installed_fixed_h(true, has_desc, has_update, narrow),
                cont_fixed_h: installed_fixed_h(false, has_desc, has_update, narrow),
                n_lines: lines.len(),
            }
        })
        .collect();
    let mut avail = (bottom - top).max(0.0);
    let mut pages = paginate(&items, avail);
    if pages.len() > 1 {
        avail = (avail - PAGER_H - ROW_GAP).max(0.0);
        pages = paginate(&items, avail);
    }
    // Zone trop basse pour une carte lisible (avec son pager) : on n'expose aucun contrôle
    // qui serait dessiné hors de l'écran ou par-dessus un autre, et on demande d'agrandir.
    let need = items
        .iter()
        .map(|it| it.first_fixed_h)
        .fold(0.0_f32, f32::max)
        + LINE_H;
    // Tolérance : la marge basse de 10 px de la page reste libre, le contenu ne sort pas de `rc`.
    if avail + 10.0 < need {
        let lines = wrap_text(
            "Agrandissez la fenêtre pour consulter et gérer vos extensions.",
            col.width - 24.0,
            12.0,
        );
        text_card(
            p,
            r(col.x, top, col.width, 0.0),
            Some("Fenêtre trop petite"),
            &lines,
            12.0,
        );
        return;
    }
    let page = ui.extensions_page.min(pages.len() - 1);
    let mut y = top;
    for seg in &pages[page] {
        let (ext, enabled) = &extensions[seg.index];
        let it = items[seg.index];
        let fixed = if seg.first {
            it.first_fixed_h
        } else {
            it.cont_fixed_h
        };
        let h = fixed + (seg.to - seg.from) as f32 * LINE_H;
        draw_segment(
            p,
            r(col.x, y, col.width, h),
            ext,
            *enabled,
            updates[seg.index],
            &rights[seg.index],
            *seg,
            narrow,
        );
        y += h + ROW_GAP;
    }
    if pages.len() > 1 {
        let bar = r(col.x, (bottom - PAGER_H).max(y), col.width, PAGER_H);
        pager(
            p,
            bar,
            page,
            pages.len(),
            Some(extensions.len()),
            UiAction::ExtensionsPage,
        );
    }
}

fn draw_catalog(
    p: &mut Painter,
    input: &RenderInput<'_>,
    col: Rect,
    top: f32,
    bottom: f32,
    wide: bool,
) {
    let ui = input.ui;
    let narrow = !wide;
    let inner_w = (col.width - 24.0).max(8.0);
    let rights: Vec<_> = ui
        .extension_catalog
        .iter()
        .map(|c| rights_lines(&c.manifest.permissions(), inner_w))
        .collect();
    let items: Vec<_> = ui
        .extension_catalog
        .iter()
        .zip(&rights)
        .map(|(c, lines)| {
            let has_desc = !c.manifest.description.trim().is_empty();
            PaginateItem {
                first_fixed_h: catalog_fixed_h(true, has_desc, narrow),
                cont_fixed_h: catalog_fixed_h(false, has_desc, narrow),
                n_lines: lines.len(),
            }
        })
        .collect();
    let mut avail = (bottom - top).max(0.0);
    let mut pages = paginate(&items, avail);
    if pages.len() > 1 {
        avail = (avail - PAGER_H - ROW_GAP).max(0.0);
        pages = paginate(&items, avail);
    }
    let need = items
        .iter()
        .map(|it| it.first_fixed_h)
        .fold(0.0_f32, f32::max)
        + LINE_H;
    if avail + 10.0 < need {
        let lines = wrap_text(
            "Agrandissez la fenêtre pour consulter et installer les extensions du catalogue.",
            col.width - 24.0,
            12.0,
        );
        text_card(
            p,
            r(col.x, top, col.width, 0.0),
            Some("Fenêtre trop petite"),
            &lines,
            12.0,
        );
        return;
    }
    let page = ui.extensions_page.min(pages.len() - 1);
    let mut y = top;
    for seg in &pages[page] {
        let item = &ui.extension_catalog[seg.index];
        let it = items[seg.index];
        let fixed = if seg.first {
            it.first_fixed_h
        } else {
            it.cont_fixed_h
        };
        let h = fixed + (seg.to - seg.from) as f32 * LINE_H;
        draw_catalog_segment(
            p,
            r(col.x, y, col.width, h),
            item,
            catalog_status(item, &ui.extensions),
            &rights[seg.index],
            *seg,
            narrow,
        );
        y += h + ROW_GAP;
    }
    if pages.len() > 1 {
        let bar = r(col.x, (bottom - PAGER_H).max(y), col.width, PAGER_H);
        pager(
            p,
            bar,
            page,
            pages.len(),
            Some(ui.extension_catalog.len()),
            UiAction::ExtensionsPage,
        );
    }
}

// ───────────────────────────── Fenêtres modales ─────────────────────────────

fn modal_card(p: &mut Painter, card: Rect) {
    let pal = p.pal;
    p.push_quad(
        Quad::rounded(
            card.x,
            card.y,
            card.width,
            card.height,
            pal.overlay_bg,
            14.0,
        )
        .with_border(pal.border_strong, 1.0)
        .with_shadow(pal.shadow, 24.0, 8.0),
    );
    p.hit(card, UiAction::NoOp);
}

/// Pose la carte centrée, au plus grande que `h` dans `rc`.
fn centered_card(rc: Rect, max_w: f32, h: f32) -> Rect {
    let w = max_w.min(rc.width - 16.0).max(120.0).min(rc.width);
    let h = h.min((rc.height - 16.0).max(60.0));
    r(
        rc.x + (rc.width - w) / 2.0,
        rc.y + ((rc.height - h) / 2.0).max(4.0),
        w,
        h,
    )
}

/// Fenêtre trop petite pour une fenêtre modale lisible : message d'agrandissement et seule
/// sortie sûre (`cancel`). Aucune action qui modifie les extensions n'est exposée, afin qu'un
/// consentement ou une suppression ne soit jamais validé sans que l'utilisateur puisse lire.
fn draw_too_small(p: &mut Painter, rc: Rect, message: &str, cancel: UiAction) {
    let pal = p.pal;
    let pad = 8.0;
    let avail_h = (rc.height - 16.0).max(60.0);
    let btn_h = if avail_h < 140.0 { 28.0 } else { MODAL_BTN_H };
    let width = rc.width.clamp(40.0, 520.0);
    let iw = (width - 2.0 * pad).max(8.0);
    let max_lines = (((avail_h - 2.0 * pad - btn_h - 6.0) / LINE_H)
        .floor()
        .max(1.0)) as usize;
    let lines = clamp_lines(wrap_text(message, iw, 11.5), max_lines);
    let h = 2.0 * pad + lines.len() as f32 * LINE_H + 6.0 + btn_h;
    let card = centered_card(rc, width, h);
    modal_card(p, card);
    for (i, line) in lines.iter().enumerate() {
        p.label(
            r(card.x + pad, card.y + pad + i as f32 * LINE_H, iw, LINE_H),
            line,
            11.5,
            pal.text_secondary,
        );
    }
    let bw = (card.width - 2.0 * pad).clamp(24.0, 130.0);
    let btn = r(
        card.x + (card.width - bw) / 2.0,
        card.y + card.height - pad - btn_h,
        bw,
        btn_h,
    );
    p.bordered(
        btn,
        if p.is_hovered(&cancel) {
            pal.surface_hover
        } else {
            pal.surface_alt
        },
        9.0,
        pal.border,
    );
    p.centered(btn, "Annuler", 13.0, pal.text_secondary, FontWeight::Medium);
    p.hit(btn, cancel);
}

fn draw_status_lines(p: &mut Painter, input: &RenderInput<'_>, x: f32, y: f32, w: f32) -> f32 {
    let Some(status) = input
        .ui
        .extension_status
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    else {
        return 0.0;
    };
    let lines = status_lines(Some(status), w);
    let pal = p.pal;
    for (i, line) in lines.iter().enumerate() {
        p.label(
            r(x, y + i as f32 * LINE_H, w, LINE_H),
            line,
            11.5,
            pal.danger,
        );
    }
    lines.len() as f32 * LINE_H + 6.0
}

fn status_lines(status: Option<&str>, w: f32) -> Vec<String> {
    status
        .filter(|s| !s.trim().is_empty())
        .map(|s| clamp_lines(wrap_text(&clean(s), w, 11.5), 2))
        .unwrap_or_default()
}

fn modal_buttons(
    p: &mut Painter,
    card: Rect,
    pad: f32,
    cancel: (&str, UiAction),
    ok: (&str, UiAction),
    danger: bool,
) {
    let pal = p.pal;
    let bw = ((card.width - 2.0 * pad - 8.0) / 2.0).clamp(40.0, 130.0);
    let by = card.y + card.height - pad - MODAL_BTN_H;
    let ok_rect = r(card.x + card.width - pad - bw, by, bw, MODAL_BTN_H);
    let cancel_rect = r(ok_rect.x - 8.0 - bw, by, bw, MODAL_BTN_H);
    let label_w = (bw - 10.0).max(8.0);
    let cancel_label = fit_text(cancel.0, label_w, 12.5);
    let ok_label = fit_text(ok.0, label_w, 12.5);
    p.bordered(
        cancel_rect,
        if p.is_hovered(&cancel.1) {
            pal.surface_hover
        } else {
            pal.surface_alt
        },
        9.0,
        pal.border,
    );
    p.centered(
        cancel_rect,
        &cancel_label,
        12.5,
        pal.text_secondary,
        FontWeight::Medium,
    );
    p.hit(cancel_rect, cancel.1);
    if danger {
        p.quad(ok_rect, pal.danger, 9.0);
        p.centered(
            ok_rect,
            &ok_label,
            12.5,
            pal.on_accent,
            FontWeight::SemiBold,
        );
        p.hit(ok_rect, ok.1);
    } else {
        accent_button(p, ok_rect, &ok_label, ok.1);
    }
}

fn draw_consent(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, m: ExtensionView<'_>) {
    let pal = p.pal;
    let ui = input.ui;
    let pad = if rc.width < 340.0 { 12.0 } else { 20.0 };
    let avail_h = (rc.height - 16.0).max(60.0);
    let max_h = MODAL_MAX_H.min(avail_h);
    let width = 520.0_f32.min(rc.width - 16.0).max(120.0).min(rc.width);
    let iw = (width - 2.0 * pad).max(8.0);

    let (title, meta, ok_label) = if m.web {
        let label = if iw >= text_w(WEB_LABEL, 11.5) {
            WEB_LABEL
        } else {
            "MV3 expérimentale"
        };
        (
            format!("Installer « {} » ?", clean(m.name)),
            format!(
                "{label} · Version {} · {}",
                clean(m.version),
                truncate(m.id, 13)
            ),
            "Installer",
        )
    } else if let Some(cat) = ui.extension_pending_catalog.as_ref() {
        let sha = truncate(&clean(&cat.sha256), 12);
        if let Some(old_ver) = cat.updating_from.as_deref() {
            (
                format!("Mettre à jour « {} » ?", clean(m.name)),
                format!(
                    "Catalogue Imagine vérifié · {} → {} · SHA-256 {}",
                    clean(old_ver),
                    clean(m.version),
                    sha
                ),
                "Mettre à jour",
            )
        } else {
            (
                format!("Installer « {} » ?", clean(m.name)),
                format!(
                    "Catalogue Imagine vérifié · Version {} · SHA-256 {}",
                    clean(m.version),
                    sha
                ),
                "Installer",
            )
        }
    } else {
        (
            format!("Installer « {} » ?", clean(m.name)),
            format!("Version {} · identifiant {}", clean(m.version), clean(m.id)),
            "Installer",
        )
    };
    let meta_lines = clamp_lines(
        wrap_text(&meta, iw, 11.5),
        if max_h < 300.0 { 1 } else { 2 },
    );
    let desc_cap = (((max_h - 230.0) / LINE_H).floor().clamp(0.0, 3.0)) as usize;
    let desc_lines = if m.description.trim().is_empty() {
        Vec::new()
    } else {
        clamp_lines(wrap_text(&clean(m.description), iw, 12.0), desc_cap)
    };
    let status = status_lines(ui.extension_status.as_deref(), iw);
    let status_h = if status.is_empty() {
        0.0
    } else {
        status.len() as f32 * LINE_H + 6.0
    };

    let head_h = 26.0
        + meta_lines.len() as f32 * LINE_H
        + 6.0
        + if desc_lines.is_empty() {
            0.0
        } else {
            desc_lines.len() as f32 * LINE_H + 6.0
        }
        + 22.0;
    let foot_h = status_h + MODAL_BTN_H + 12.0;
    let fixed = 2.0 * pad + head_h + foot_h;

    let lines = rights_lines(&m.permissions, iw);
    let all_fit = fixed + lines.len() as f32 * LINE_H <= max_h;
    if rc.width < MIN_MODAL_W || (!all_fit && fixed + PAGER_H + 8.0 + LINE_H > max_h) {
        draw_too_small(
            p,
            rc,
            "Fenêtre trop petite : agrandissez-la pour examiner les droits avant d'installer.",
            UiAction::CancelExtensionInstall,
        );
        return;
    }
    let (ranges, card_h) = if all_fit {
        (vec![(0, lines.len())], fixed + lines.len() as f32 * LINE_H)
    } else {
        let cap = (((max_h - fixed - PAGER_H - 8.0) / LINE_H).floor().max(1.0)) as usize;
        (page_ranges(&lines, cap), max_h)
    };
    let page = ui.extension_consent_page.min(ranges.len() - 1);
    let (from, to) = ranges[page];

    let card = centered_card(rc, width, card_h);
    modal_card(p, card);
    let mut y = card.y + pad;
    p.text_ex(
        r(card.x + pad, y, iw, 26.0),
        &truncate(&title, ((iw / (15.0 * 0.56)).floor() as usize).max(1)),
        15.0,
        pal.text_primary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    y += 26.0;
    for line in &meta_lines {
        p.label(r(card.x + pad, y, iw, LINE_H), line, 11.5, pal.text_muted);
        y += LINE_H;
    }
    y += 6.0;
    if !desc_lines.is_empty() {
        for line in &desc_lines {
            p.label(
                r(card.x + pad, y, iw, LINE_H),
                line,
                12.0,
                pal.text_secondary,
            );
            y += LINE_H;
        }
        y += 6.0;
    }
    let heading = if m.web && iw >= 310.0 {
        "Droits demandés · Origines HTTPS exactes".to_string()
    } else if m.web && iw >= 160.0 {
        "Origines HTTPS exactes".to_string()
    } else if m.web {
        "Droits demandés".to_string()
    } else if ranges.len() > 1 {
        format!("Droits demandés ({}/{})", page + 1, ranges.len())
    } else {
        "Droits demandés".to_string()
    };
    p.text_ex(
        r(card.x + pad, y, iw, 22.0),
        &heading,
        12.5,
        pal.text_primary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    y += 22.0;
    draw_rights(p, &lines[from..to], card.x + pad, y, iw);
    if ranges.len() > 1 {
        let bar = r(
            card.x + pad,
            card.y + card.height - pad - MODAL_BTN_H - status_h - 8.0 - PAGER_H,
            iw,
            PAGER_H,
        );
        pager(
            p,
            bar,
            page,
            ranges.len(),
            None,
            UiAction::ExtensionConsentPage,
        );
    }
    if status_h > 0.0 {
        draw_status_lines(
            p,
            input,
            card.x + pad,
            card.y + card.height - pad - MODAL_BTN_H - status_h,
            iw,
        );
    }
    modal_buttons(
        p,
        card,
        pad,
        ("Annuler", UiAction::CancelExtensionInstall),
        (ok_label, UiAction::ConfirmExtensionInstall),
        false,
    );
}

fn draw_remove_confirm(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, id: &str) {
    let pal = p.pal;
    let pad = if rc.width < 340.0 { 12.0 } else { 20.0 };
    let width = 420.0_f32.min(rc.width - 16.0).max(120.0).min(rc.width);
    let iw = (width - 2.0 * pad).max(8.0);
    let label = if let Some(e) = input.ui.webextensions.iter().find(|e| e.id == id) {
        format!(
            "{WEB_LABEL} · {} (version {}, {})",
            clean(&e.name),
            clean(&e.version),
            truncate(id, 13)
        )
    } else if let Some(e) = input.ui.extensions.iter().find(|e| e.manifest.id == id) {
        format!(
            "{} (version {})",
            clean(&e.manifest.name),
            clean(&e.manifest.version)
        )
    } else {
        clean(id)
    };
    let body = format!("« {label} » sera supprimée définitivement, avec ses réglages. Cette action est irréversible.");
    let lines = wrap_text(&body, iw, 12.5);
    let status = status_lines(input.ui.extension_status.as_deref(), iw);
    let status_h = if status.is_empty() {
        0.0
    } else {
        status.len() as f32 * LINE_H + 6.0
    };
    let h = 2.0 * pad + 28.0 + lines.len() as f32 * 18.0 + 12.0 + status_h + MODAL_BTN_H;
    if rc.width < MIN_MODAL_W || h > (rc.height - 16.0).max(60.0) {
        draw_too_small(
            p,
            rc,
            "Fenêtre trop petite : agrandissez-la pour confirmer la suppression.",
            UiAction::CancelRemoveExtension,
        );
        return;
    }
    let card = centered_card(rc, width, h);
    modal_card(p, card);
    let mut y = card.y + pad;
    p.text_ex(
        r(card.x + pad, y, iw, 28.0),
        "Supprimer cette extension ?",
        15.0,
        pal.text_primary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    y += 28.0;
    for line in &lines {
        p.label(r(card.x + pad, y, iw, 18.0), line, 12.5, pal.text_secondary);
        y += 18.0;
    }
    if status_h > 0.0 {
        draw_status_lines(p, input, card.x + pad, y + 6.0, iw);
    }
    modal_buttons(
        p,
        card,
        pad,
        ("Annuler", UiAction::CancelRemoveExtension),
        ("Supprimer", UiAction::ConfirmRemoveExtension),
        true,
    );
}
