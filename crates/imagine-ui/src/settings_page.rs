//! Navigation, réglages et recherche de la page imagine://settings.

#[cfg(test)]
#[path = "tests/classic_settings.rs"]
mod classic_settings;

use std::borrow::Cow;

use imagine_core::{
    InternalPage, LayoutMode, ResolvedTheme, SearchEngineId, ThemeMode, UpdateStatus,
};
use imagine_engine::Rect;
use imagine_gpu::{FontWeight, Quad, TextAlign};

use crate::components::{self, BadgeTone, ControlState};
use crate::customize::draw_opacity_slider;
use crate::draw::{approx_text_width, r, Painter};
use crate::layout::{FrameOutput, RenderInput};
use crate::menu::{bookmarks_bar_shortcut, compact_tabs_shortcut};
use crate::pages::{
    accent_button, append_page_view, bookmark_outline, fit_label, inset_x, page_painter,
    search_field, search_key, small_button, split_page, FieldFocus, PAGE_NAV_BREAKPOINT,
};
use crate::state::{SettingsSection, UiAction, UiState};
use crate::theme::ThemePalette;
use crate::tokens::{ControlH, MaxWidth, Radius, TypeScale};

use SettingsSection::{
    About, Appearance, Bookmarks, Downloads, General, Languages, Privacy, SearchEngine,
};

const SECTIONS: [(SettingsSection, &str, &str, &str); 8] = [
    (General, "Général", "Général", "☷"),
    (SearchEngine, "Moteur de recherche", "Recherche", "⌕"),
    (Appearance, "Apparence", "Apparence", "◐"),
    (Bookmarks, "Favoris", "Favoris", "♧"),
    (
        Privacy,
        "Confidentialité et sécurité",
        "Confidentialité",
        "♢",
    ),
    (Downloads, "Téléchargements", "Téléchargements", "↓"),
    (Languages, "Langues", "Langues", "◎"),
    (About, "À propos d’Imagine", "À propos", ""),
];
const ROW_H: f32 = 60.0;
const STACKED_ROW_H: f32 = 84.0;
const SLIDER_ROW_H: f32 = 96.0;
const GROUP_GAP: f32 = 22.0;

/// Borne pour les appelants qui ne possèdent que le rectangle. Le rendu borne
/// ensuite le défilement à la hauteur réelle de la section ou des résultats.
pub fn settings_scroll_limit(rc: Rect) -> f32 {
    (3_600.0 - rc.height).max(0.0)
}

pub(crate) fn draw(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, out: &mut FrameOutput) {
    if rc.width < 24.0 || rc.height < 20.0 {
        return;
    }
    let compact = rc.width < PAGE_NAV_BREAKPOINT;
    let columns = if (210.0..400.0).contains(&rc.width) {
        2
    } else {
        4
    };
    let nav_height = (76.0 + 26.0 * (SECTIONS.len() / columns) as f32).min(rc.height * 0.53);
    let (nav, view) = split_page(rc, nav_height);
    let mut sidebar = page_painter(p, input);
    draw_navigation(&mut sidebar, input, nav, compact, columns);
    append_settings_view(p, sidebar, nav);
    if view.height < 12.0 {
        return;
    }

    let mut content = page_painter(p, input);
    let mut col = inset_x(view, if compact { 16.0 } else { 46.0 });
    if col.width > MaxWidth::NARROW {
        col.x += (col.width - MaxWidth::NARROW) * 0.5;
        col.width = MaxWidth::NARROW;
    }
    let mut y = col.y + 30.0_f32.min(view.height * 0.16);
    let mut slider_tracks = Vec::new();
    let normalized = search_key(&input.ui.settings_search);
    let terms: Vec<_> = normalized.split_whitespace().collect();
    if terms.is_empty() {
        let section = input.ui.settings_section;
        let name = SECTIONS
            .iter()
            .find(|entry| entry.0 == section)
            .map_or("", |entry| entry.1);
        heading(&mut content, col, &mut y, name, subtitle(section));
        slider_tracks.extend(draw_section(
            &mut content,
            input,
            col,
            &mut y,
            section,
            name,
            &terms,
        ));
    } else {
        heading(&mut content, col, &mut y, "Résultats de recherche", "");
        let start = y;
        for (section, name, _, _) in SECTIONS {
            slider_tracks.extend(draw_section(
                &mut content,
                input,
                col,
                &mut y,
                section,
                name,
                &terms,
            ));
        }
        if y == start {
            content.text_ex(
                r(col.x, y, col.width, 26.0),
                "Aucun paramètre trouvé",
                14.5,
                p.pal.text_primary,
                FontWeight::SemiBold,
                TextAlign::Left,
            );
            y += 28.0;
            let hint =
                "Essayez un autre mot-clé ou sélectionnez une rubrique pour réafficher les réglages.";
            content.label(
                r(col.x, y, col.width, 22.0),
                &fit_label(hint, col.width, 12.5),
                12.5,
                p.pal.text_secondary,
            );
            y += 24.0;
        }
    }
    let limit = (y + 6.0 - view.y - view.height).max(0.0);
    let scroll = input.ui.page_scroll_y.clamp(0.0, limit);
    content.translate(0.0, -scroll);
    for mut track in slider_tracks {
        track.y -= scroll;
        let band_top = track.y - 11.0;
        let band_bottom = track.y + track.height + 11.0;
        if band_bottom > view.y && band_top < view.y + view.height {
            out.opacity_slider_rects.push(track);
        }
    }
    out.record_page_scroll(view, y + 6.0 - view.y, content.hits.iter().cloned());
    append_settings_view(p, content, view);
}

fn append_settings_view(p: &mut Painter, mut content: Painter, view: Rect) {
    // Les images ne sont pas redimensionnées aux bords de la zone de défilement.
    p.list.images.extend(
        std::mem::take(&mut content.list.images)
            .into_iter()
            .filter(|image| {
                image.x >= view.x
                    && image.x + image.w <= view.x + view.width
                    && image.y >= view.y
                    && image.y + image.h <= view.y + view.height
            }),
    );
    append_page_view(p, content, view);
}

fn draw_navigation(
    p: &mut Painter,
    input: &RenderInput<'_>,
    nav: Rect,
    compact: bool,
    columns: usize,
) {
    let pal = p.pal;
    let inner = inset_x(nav, 11.0);
    let title_h = if compact {
        28.0_f32.min(nav.height * 0.24)
    } else {
        39.0
    };
    let search_h = if compact {
        32.0_f32.min(nav.height * 0.28)
    } else {
        34.0
    };
    let top = nav.y + if compact { 3.0 } else { 9.0 };
    let title = inset_x(r(inner.x, top, inner.width, title_h), 9.0);
    p.text_ex(
        title,
        "Paramètres",
        17.0,
        pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    let search = r(inner.x, top + title_h + 3.0, inner.width, search_h);
    search_field(
        p,
        search,
        &input.ui.settings_search,
        "Rechercher un paramètre",
        FieldFocus::new(input.ui.settings_search_focused, input.ui),
        "",
    );
    p.hit(search, UiAction::FocusSettingsSearch);

    let start = search.y + search.height + if compact { 4.0 } else { 12.0 };
    let per_row = if compact { columns } else { 1 };
    let step = ((nav.y + nav.height - start - 2.0) / (SECTIONS.len() / per_row) as f32)
        .clamp(0.0, if compact { 26.0 } else { 35.5 });
    let cell_w = inner.width / per_row as f32;
    for (i, (section, name, short, icon)) in SECTIONS.into_iter().enumerate() {
        let row = r(
            inner.x + (i % per_row) as f32 * cell_w,
            start + (i / per_row) as f32 * step,
            cell_w - 1.0,
            step - 2.0,
        );
        let action = UiAction::OpenSettingsSection(section);
        let selected =
            input.ui.settings_search.trim().is_empty() && section == input.ui.settings_section;
        if selected || p.is_hovered(&action) {
            p.quad(row, pal.surface_hover, 8.0);
        }
        let icon_color = if selected {
            pal.accent_text
        } else {
            pal.text_secondary
        };
        if compact && cell_w < 72.0 {
            section_icon(p, row, section, icon, icon_color);
        } else {
            let icon_w = if compact { 22.0 } else { 34.0 };
            section_icon(
                p,
                r(row.x, row.y, icon_w, row.height),
                section,
                icon,
                icon_color,
            );
            let label = if compact { short } else { name };
            let text = r(row.x + icon_w, row.y, row.width - icon_w - 3.0, row.height);
            let size = TypeScale::CAPTION.size;
            let fitted = if compact {
                fit_label(label, text.width, size)
            } else {
                label.to_string()
            };
            p.text_ex(
                text,
                &fitted,
                size,
                pal.text_primary,
                if selected {
                    FontWeight::SemiBold
                } else {
                    FontWeight::Regular
                },
                TextAlign::Left,
            );
        }
        p.hit(row, action);
    }
    if compact {
        p.separator_h(nav.x, nav.y + nav.height - 1.0, nav.width);
    } else {
        p.quad(
            r(nav.x + nav.width - 1.0, nav.y, 1.0, nav.height),
            pal.border,
            0.0,
        );
    }
}

fn section_icon(
    p: &mut Painter,
    rc: Rect,
    section: SettingsSection,
    glyph: &str,
    color: imagine_gpu::Color,
) {
    if rc.width >= 16.0 && rc.height >= 15.0 {
        match section {
            SearchEngine => p.magnifier(
                rc.x + (rc.width - 15.0) / 2.0,
                rc.y + (rc.height - 15.0) / 2.0,
                color,
            ),
            Bookmarks => bookmark_outline(p, rc, color),
            About if rc.height >= 16.0 => p.image(
                r(
                    rc.x + (rc.width - 16.0) / 2.0,
                    rc.y + (rc.height - 16.0) / 2.0,
                    16.0,
                    16.0,
                ),
                imagine_gpu::ImageId::Mascot,
            ),
            _ => p.centered(rc, glyph, 15.0, color, FontWeight::Medium),
        }
    }
}

fn subtitle(section: SettingsSection) -> &'static str {
    match section {
        Appearance => {
            "Personnalisez l’aspect d’Imagine. Les changements s’appliquent immédiatement."
        }
        SearchEngine => {
            "Choisissez le moteur utilisé dans la barre d’adresse et sur la page Nouvel onglet."
        }
        Privacy => "Contrôlez les données qu’Imagine conserve et ce que les sites peuvent faire.",
        _ => "",
    }
}

fn heading(p: &mut Painter, col: Rect, y: &mut f32, title: &str, detail: &str) {
    let pal = p.pal;
    p.text_ex(
        r(col.x, *y, col.width, 34.0),
        title,
        23.0,
        pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    *y += 34.0;
    if !detail.is_empty() {
        let line_h = 17.0;
        let lines = (approx_text_width(detail, 12.5) / col.width)
            .ceil()
            .clamp(1.0, 5.0);
        p.list.push_text(
            imagine_gpu::TextSpan::new(
                col.x,
                *y + 1.0,
                col.width,
                lines * line_h,
                detail,
                12.5,
                pal.text_secondary,
            )
            .with_line_height(line_h)
            .multiline(),
        );
        *y += lines * line_h;
    }
    *y += 23.0;
}

enum Control<'a> {
    Switch(bool, UiAction),
    SwitchEnabled(bool, bool, UiAction),
    OpacitySlider(u8),
    Choice(Cow<'a, str>, UiAction),
    Button(&'static str, UiAction),
    Buttons([(&'static str, UiAction); 2]),
    Stepper(usize),
    Value(&'a str),
}

struct Setting<'a> {
    title: &'static str,
    detail: Cow<'a, str>,
    control: Control<'a>,
}

impl<'a> Setting<'a> {
    fn new(title: &'static str, detail: impl Into<Cow<'a, str>>, control: Control<'a>) -> Self {
        Self {
            title,
            detail: detail.into(),
            control,
        }
    }

    fn matches(&self, terms: &[&str], section: &str) -> bool {
        if terms.is_empty() {
            return true;
        }
        let value = match &self.control {
            Control::Choice(value, _) => value.as_ref(),
            Control::Button(label, _) | Control::Value(label) => label,
            _ => "",
        };
        matches(
            terms,
            section,
            self.title,
            &format!("{} {value}", self.detail),
        )
    }
}

enum Group<'a> {
    Rows(Vec<Setting<'a>>),
    Themes,
    Layouts,
    Engines,
    About,
}

fn groups<'a>(input: &RenderInput<'a>, section: SettingsSection) -> Vec<Group<'a>> {
    use Control::{Button, Buttons, Choice, Stepper, Switch, Value};
    use UiAction::OpenInternalPage;
    let s = &input.browser.settings;
    let row = Setting::new;
    // Le formatage dynamique partage les mêmes lignes et règles de recherche.
    let bookmarks_bar = || {
        Setting::new(
            "Barre de favoris",
            format!("Raccourci : {}", bookmarks_bar_shortcut(input.platform)),
            Choice(
                s.bookmarks_bar_mode.label().into(),
                UiAction::ToggleBookmarksBar,
            ),
        )
    };
    let chrome_translucency = || {
        row(
            "Transparence de la barre",
            "Effet verre léger sur la barre de navigation",
            Switch(s.chrome_translucent, UiAction::ToggleChromeTranslucency),
        )
    };
    let memory = || Button("Ouvrir", OpenInternalPage(InternalPage::Memory));
    match section {
        General => vec![Group::Rows(vec![
            row(
                "Navigateur par défaut",
                "Ouvrir les liens des autres applications avec Imagine",
                Button("Définir par défaut", UiAction::RequestDefaultBrowser),
            ),
            row(
                "Ouvrir au démarrage de l’ordinateur",
                "Imagine se lance avec votre session",
                Switch(s.launch_at_login, UiAction::ToggleLaunchAtLogin),
            ),
            row(
                "Au démarrage",
                "Choisissez ce qu’Imagine ouvre au lancement",
                Choice(
                    s.startup_behavior.label().into(),
                    UiAction::CycleStartupBehavior,
                ),
            ),
            row(
                "Mode Éco",
                "Limite à 1 seule WebView active pour réduire la RAM",
                Switch(
                    s.memory_policy.max_live_webviews <= 1,
                    UiAction::ToggleEcoMode,
                ),
            ),
            row(
                "WebViews vivantes (max)",
                "Onglets web gardés prêts en mémoire",
                Stepper(s.memory_policy.max_live_webviews),
            ),
            row(
                "Moniteur Mémoire",
                "Inspecter la mémoire par onglet et libérer la RAM",
                memory(),
            ),
            row(
                "Personnaliser Imagine",
                "",
                Button("Personnaliser", UiAction::OpenCustomize),
            ),
            row(
                "Assistant de première utilisation",
                "",
                Button("Revoir l’assistant de bienvenue", UiAction::OpenOnboarding),
            ),
        ])],
        SearchEngine => {
            let engines = SearchEngineId::ALL;
            let index = engines
                .iter()
                .position(|&engine| engine == s.search_engine)
                .unwrap_or_default();
            let next = engines[(index + 1) % engines.len()];
            vec![
                Group::Rows(vec![
                    row(
                        "Moteur par défaut",
                        "Pour les recherches de la barre d’adresse",
                        Choice(
                            s.search_engine.label().into(),
                            UiAction::SetSearchEngine(next),
                        ),
                    ),
                    row(
                        "Suggestions de recherche",
                        "Affiche des propositions pendant la saisie",
                        Switch(
                            s.google_suggestions_enabled,
                            UiAction::ToggleGoogleSuggestions,
                        ),
                    ),
                    row(
                        "Compléter les adresses",
                        "Propose la fin des adresses déjà visitées",
                        Switch(s.autocomplete_urls, UiAction::ToggleAutocompleteUrls),
                    ),
                ]),
                Group::Engines,
            ]
        }
        Appearance => {
            let tabs = if s.layout == LayoutMode::Horizontal {
                row(
                    "Masquer automatiquement les onglets",
                    "Approchez le bord haut de la fenêtre pour les afficher",
                    Switch(s.classic_tabs_autohide, UiAction::ToggleClassicTabsAutohide),
                )
            } else {
                Setting::new(
                    "Toujours afficher les onglets",
                    if s.layout == LayoutMode::Compact {
                        format!("Raccourci : {}", compact_tabs_shortcut(input.platform))
                    } else {
                        "Disponible en disposition Compacte".to_string()
                    },
                    Control::SwitchEnabled(
                        s.compact_tabs_pinned,
                        s.layout == LayoutMode::Compact,
                        UiAction::ToggleCompactTabsPinned,
                    ),
                )
            };
            let mut rows = vec![tabs, bookmarks_bar(), chrome_translucency()];
            if s.chrome_translucent {
                rows.push(row(
                    "Intensité de transparence",
                    "Transparence Opacité Verre Liquid Glass",
                    Control::OpacitySlider(s.chrome_opacity),
                ));
            }
            rows.extend([
                row(
                    "Taille de la police",
                    "S’applique aux pages qui ne la fixent pas",
                    Choice(s.font_size.label().into(), UiAction::CycleFontSize),
                ),
                row(
                    "Zoom par défaut",
                    "Chaque site peut garder son propre zoom",
                    Choice(
                        format!("{} %", s.default_zoom).into(),
                        UiAction::CycleDefaultZoom,
                    ),
                ),
                Setting::new(
                    "Couleur d’accent et barre d’outils",
                    format!("Accent actuel : {}", s.accent.label()),
                    Button("Personnaliser", UiAction::OpenCustomize),
                ),
            ]);
            vec![Group::Themes, Group::Layouts, Group::Rows(rows)]
        }
        Bookmarks => vec![Group::Rows(vec![
            bookmarks_bar(),
            chrome_translucency(),
            row(
                "Gestionnaire de favoris",
                "Organisez vos favoris et vos dossiers",
                Button("Ouvrir", OpenInternalPage(InternalPage::Bookmarks)),
            ),
            row(
                "Importer ou exporter",
                "",
                Button("Ouvrir", OpenInternalPage(InternalPage::Import)),
            ),
        ])],
        Privacy => vec![
            Group::Rows(vec![
                row(
                    "Effacer les données de navigation",
                    "Historique, cookies, images et fichiers en cache",
                    Button("Effacer…", UiAction::ClearBrowsingData),
                ),
                row(
                    "Cookies tiers",
                    "Empêche les sites de vous suivre d’un site à l’autre",
                    Choice(
                        if s.block_third_party_cookies {
                            "Bloqués"
                        } else {
                            "Autorisés"
                        }
                        .into(),
                        UiAction::ToggleThirdPartyCookies,
                    ),
                ),
                row(
                    "Navigation sécurisée",
                    "Avertit avant d’ouvrir un site dangereux",
                    Choice(s.safe_browsing.label().into(), UiAction::CycleSafeBrowsing),
                ),
                row(
                    "Bloqueur de traqueurs",
                    "Bloque les domaines publicitaires et les traqueurs réseau",
                    Switch(s.adblock_enabled, UiAction::ToggleAdblock),
                ),
                row(
                    "Toujours utiliser HTTPS",
                    "Prévient avant de charger un site non sécurisé",
                    Switch(s.always_https, UiAction::ToggleAlwaysHttps),
                ),
                row(
                    "Envoyer « Ne pas suivre »",
                    "Demande aux sites de ne pas suivre votre navigation",
                    Switch(s.do_not_track, UiAction::ToggleDoNotTrack),
                ),
            ]),
            Group::Rows(vec![
                row(
                    "Autorisations des sites",
                    "Position, caméra, micro, notifications",
                    Value(""),
                ),
                row(
                    "Mots de passe et clés d’accès",
                    "Gérés par le coffre et le trousseau du système",
                    Button("›", OpenInternalPage(InternalPage::Passwords)),
                ),
                row(
                    "Google Password Manager",
                    "Exportez-y un CSV, puis importez-le ici",
                    Buttons([
                        ("Ouvrir Google", UiAction::OpenGooglePasswordManager),
                        ("Importer CSV…", UiAction::ImportPasswordsCsv),
                    ]),
                ),
            ]),
        ],
        Downloads => vec![Group::Rows(vec![
            row(
                "Bouton Téléchargements dans la barre d’outils",
                "",
                Switch(s.show_downloads_button, UiAction::ToggleDownloadsButton),
            ),
            row(
                "Ouvrir les téléchargements",
                "",
                Button("Ouvrir", OpenInternalPage(InternalPage::Downloads)),
            ),
        ])],
        Languages => vec![Group::Rows(vec![row(
            "Langue d’interface",
            "",
            Value(&s.language),
        )])],
        About => vec![Group::About],
    }
}

fn matches(terms: &[&str], section: &str, title: &str, detail: &str) -> bool {
    if terms.is_empty() {
        return true;
    }
    let text = search_key(&format!("{section} {title} {detail}"));
    terms.iter().all(|term| text.contains(term))
}

fn draw_section(
    p: &mut Painter,
    input: &RenderInput<'_>,
    col: Rect,
    y: &mut f32,
    section: SettingsSection,
    name: &str,
    terms: &[&str],
) -> Vec<Rect> {
    let mut slider_tracks = Vec::new();
    let mut section_heading = !terms.is_empty();
    for mut group in groups(input, section) {
        let visible = match &mut group {
            Group::Rows(rows) => {
                rows.retain(|row| row.matches(terms, name));
                !rows.is_empty()
            }
            Group::Themes => matches(terms, name, "Thème", "Système Clair Sombre"),
            Group::Layouts => matches(
                terms,
                name,
                "Disposition des onglets",
                "Compacte Flottante Classique Horizontale Verticale",
            ),
            Group::Engines => SearchEngineId::ALL
                .into_iter()
                .any(|engine| engine_matches(engine, name, terms)),
            Group::About => matches(
                terms,
                name,
                "Imagine",
                "Version Navigateur Rust Moniteur Mémoire Rechercher une mise à jour",
            ),
        };
        if !visible {
            continue;
        }
        if section_heading {
            group_title(p, col, y, name, 15.0);
            section_heading = false;
        }
        match group {
            Group::Rows(rows) => draw_rows(p, input, col, y, &rows, &mut slider_tracks),
            Group::Themes => draw_previews(p, input, col, y, true),
            Group::Layouts => draw_previews(p, input, col, y, false),
            Group::Engines => draw_engines(p, input, col, y, name, terms),
            Group::About => draw_about(p, col, y, &input.ui.update_status),
        }
        *y += GROUP_GAP;
    }
    slider_tracks
}

fn group_title(p: &mut Painter, col: Rect, y: &mut f32, title: &str, size: f32) {
    p.text_ex(
        r(col.x, *y, col.width, 25.0),
        title,
        size,
        p.pal.text_primary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    *y += 28.0;
}

fn row_height_for(setting: &Setting<'_>, col_width: f32) -> f32 {
    if matches!(setting.control, Control::OpacitySlider(_)) {
        SLIDER_ROW_H
    } else if col_width < 365.0 {
        STACKED_ROW_H
    } else {
        ROW_H
    }
}

fn draw_rows(
    p: &mut Painter,
    input: &RenderInput<'_>,
    col: Rect,
    y: &mut f32,
    rows: &[Setting<'_>],
    slider_tracks: &mut Vec<Rect>,
) {
    let pal = p.pal;
    let total_h: f32 = rows.iter().map(|s| row_height_for(s, col.width)).sum();
    p.bordered(
        r(col.x, *y, col.width, total_h),
        pal.content_bg,
        Radius::LG,
        pal.border,
    );
    for (i, setting) in rows.iter().enumerate() {
        let row_h = row_height_for(setting, col.width);
        if i > 0 {
            p.separator_h(col.x + 1.0, *y, col.width - 2.0);
        }
        if let Control::OpacitySlider(opacity) = setting.control {
            let card = inset_x(r(col.x, *y + 7.0, col.width, SLIDER_ROW_H - 14.0), 16.0);
            slider_tracks.push(draw_opacity_slider(p, card, opacity, true));
        } else {
            draw_row(p, input.ui, r(col.x, *y, col.width, row_h), setting);
        }
        *y += row_h;
    }
}

fn draw_row(p: &mut Painter, ui: &UiState, rc: Rect, setting: &Setting<'_>) {
    let pal = p.pal;
    let row = inset_x(rc, 19.0);
    let compact = rc.height == STACKED_ROW_H;
    let wanted = match &setting.control {
        Control::Switch(..) | Control::SwitchEnabled(..) | Control::OpacitySlider(_) => {
            ControlH::SWITCH_W
        }
        Control::Choice(value, _) => (approx_text_width(value, 12.0) + 35.0).max(184.0),
        Control::Button("›", _) => 30.0,
        Control::Button(label, _) => approx_text_width(label, 12.0) + 29.0,
        Control::Buttons(_) => 222.0,
        Control::Stepper(_) => 100.0,
        Control::Value(value) => approx_text_width(value, 12.0) + 8.0,
    };
    let control_w = wanted.min(if compact { row.width } else { row.width * 0.47 });
    let text_w = if compact {
        row.width
    } else {
        row.width - control_w - 10.0
    };
    let title_y = row.y
        + if compact {
            5.0
        } else if setting.detail.is_empty() {
            19.0
        } else {
            9.0
        };
    let enabled = match &setting.control {
        Control::SwitchEnabled(_, enabled, _) => *enabled,
        _ => true,
    };
    let title = r(row.x, title_y, text_w, 22.0);
    p.text_ex(
        title,
        &fit_label(setting.title, title.width, 13.0),
        13.0,
        if enabled {
            pal.text_primary
        } else {
            pal.text_muted
        },
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    let detail = r(title.x, title.y + 19.0, title.width, 20.0);
    p.label(
        detail,
        &fit_label(&setting.detail, detail.width, TypeScale::CAPTION.size),
        TypeScale::CAPTION.size,
        if enabled {
            pal.text_secondary
        } else {
            pal.text_muted
        },
    );

    let control = r(
        row.x + row.width - control_w,
        row.y + if compact { 47.0 } else { 13.0 },
        control_w,
        34.0,
    );
    match &setting.control {
        Control::Switch(on, action) => {
            if control.width >= ControlH::SWITCH_W {
                let switch_t = ui.motion.toggle_value(action.anim_tag(), *on);
                let state = ControlState::from_ui(ui, action, false, false);
                components::toggle_switch(p, control, switch_t, state, None);
            }
            p.hit(control, action.clone());
        }
        Control::SwitchEnabled(on, enabled, action) => {
            if control.width >= ControlH::SWITCH_W {
                let switch_t = ui.motion.toggle_value(action.anim_tag(), *on);
                let state = ControlState::from_ui(ui, action, false, !*enabled);
                components::toggle_switch(p, control, switch_t, state, None);
            }
            if *enabled {
                p.hit(control, action.clone());
            }
        }
        Control::OpacitySlider(_) => {}
        Control::Choice(value, action) => {
            let fill = if p.is_pressed(action) {
                pal.state_pressed
            } else if p.is_hovered(action) {
                pal.state_hover
            } else {
                pal.surface
            };
            p.bordered(control, fill, Radius::SM, pal.border_control);
            let label = r(
                control.x + 12.0,
                control.y,
                control.width - 38.0,
                control.height,
            );
            p.label(
                label,
                &fit_label(value, label.width, 12.0),
                12.0,
                pal.text_primary,
            );
            if control.width >= 25.0 {
                p.centered(
                    r(
                        control.x + control.width - 26.0,
                        control.y,
                        23.0,
                        control.height,
                    ),
                    "⌄",
                    14.0,
                    pal.text_secondary,
                    FontWeight::Regular,
                );
            }
            p.hit(control, action.clone());
        }
        Control::Button("›", action) => {
            p.icon_button(control, "›", pal.text_secondary, action.clone())
        }
        Control::Button(text, action) => small_button(
            p,
            control,
            &fit_label(text, control.width - 8.0, 12.0),
            action.clone(),
        ),
        Control::Buttons(buttons) => {
            let width = (control.width - 6.0).max(0.0) / 2.0;
            for (i, (text, action)) in buttons.iter().enumerate() {
                let button = r(
                    control.x + i as f32 * (width + 6.0),
                    control.y,
                    width,
                    control.height,
                );
                small_button(
                    p,
                    button,
                    &fit_label(text, width - 8.0, 12.0),
                    action.clone(),
                );
            }
        }
        Control::Stepper(count) => {
            let width = 30.0_f32.min(control.width / 3.0);
            small_button(
                p,
                r(control.x, control.y, width, control.height),
                "−",
                UiAction::AdjustMaxLiveWebviews(-1),
            );
            p.centered(
                r(
                    control.x + width,
                    control.y,
                    control.width - width * 2.0,
                    control.height,
                ),
                &count.to_string(),
                13.0,
                pal.text_primary,
                FontWeight::Medium,
            );
            small_button(
                p,
                r(
                    control.x + control.width - width,
                    control.y,
                    width,
                    control.height,
                ),
                "+",
                UiAction::AdjustMaxLiveWebviews(1),
            );
        }
        Control::Value(value) => p.text_ex(
            control,
            &fit_label(value, control.width, 12.0),
            12.0,
            pal.text_secondary,
            FontWeight::Regular,
            TextAlign::Right,
        ),
    }
}

enum Preview {
    Theme(ThemeMode),
    Layout(LayoutMode),
}

fn draw_previews(p: &mut Painter, input: &RenderInput<'_>, col: Rect, y: &mut f32, themes: bool) {
    let pal = p.pal;
    let items = if themes {
        group_title(p, col, y, "Thème", 12.5);
        vec![
            ("Système", Preview::Theme(ThemeMode::System)),
            ("Clair", Preview::Theme(ThemeMode::Light)),
            ("Sombre", Preview::Theme(ThemeMode::Dark)),
        ]
    } else {
        group_title(p, col, y, "Disposition des onglets", 12.5);
        LayoutMode::ALL
            .into_iter()
            .map(|mode| (mode.label(), Preview::Layout(mode)))
            .collect()
    };
    let gap = 12.0_f32.min(col.width / 12.0);
    let width = (col.width - 2.0 * gap) / 3.0;
    let height = if col.width < 260.0 { 74.0 } else { 100.0 };
    for (i, (label, preview)) in items.into_iter().enumerate() {
        let (action, selected) = match preview {
            Preview::Theme(theme) => (
                UiAction::SetTheme(theme),
                input.browser.settings.theme == theme,
            ),
            Preview::Layout(layout) => (
                UiAction::SetLayout(layout),
                input.browser.settings.layout == layout,
            ),
        };
        let card = r(col.x + i as f32 * (width + gap), *y, width, height);
        let fill = if p.is_hovered(&action) {
            pal.surface_hover
        } else {
            pal.content_bg
        };
        let border = if selected { pal.accent } else { pal.border };
        p.push_quad(
            Quad::rounded(card.x, card.y, card.width, card.height, fill, 10.0)
                .with_border(border, if selected { 2.0 } else { 1.0 }),
        );
        let inner = inset_x(card, 9.0);
        let mini = r(inner.x, inner.y + 9.0, inner.width, card.height - 41.0);
        match preview {
            Preview::Theme(ThemeMode::System) => {
                let half = mini.width / 2.0;
                preview_window(
                    p,
                    r(mini.x, mini.y, half, mini.height),
                    ResolvedTheme::Light,
                    LayoutMode::Horizontal,
                );
                preview_window(
                    p,
                    r(mini.x + half, mini.y, half, mini.height),
                    ResolvedTheme::Dark,
                    LayoutMode::Horizontal,
                );
            }
            Preview::Theme(theme) => preview_window(
                p,
                mini,
                if theme == ThemeMode::Light {
                    ResolvedTheme::Light
                } else {
                    ResolvedTheme::Dark
                },
                LayoutMode::Horizontal,
            ),
            Preview::Layout(mode) => preview_window(p, mini, input.theme, mode),
        }
        let check_w = if selected && inner.width >= 35.0 {
            15.0
        } else {
            0.0
        };
        let label_rect = r(
            inner.x,
            mini.y + mini.height + 3.0,
            inner.width - check_w,
            25.0,
        );
        p.label(
            label_rect,
            &fit_label(label, label_rect.width, 12.0),
            12.0,
            pal.text_primary,
        );
        if check_w > 0.0 {
            p.centered(
                r(inner.x + inner.width - check_w, label_rect.y, check_w, 25.0),
                "✓",
                14.0,
                pal.accent_text,
                FontWeight::Bold,
            );
        }
        p.hit(card, action);
    }
    *y += height;
}

fn preview_window(p: &mut Painter, rc: Rect, theme: ResolvedTheme, layout: LayoutMode) {
    let pal = ThemePalette::for_theme(theme);
    let edge = if p.pal.content_bg == pal.content_bg {
        pal.surface_alt
    } else {
        pal.chrome_bg
    };
    p.quad(rc, edge, 6.0);
    match layout {
        LayoutMode::Compact => {
            let content = r(
                rc.x + 3.0,
                rc.y + 3.0,
                (rc.width - 6.0).max(0.0),
                (rc.height - 6.0).max(0.0),
            );
            p.quad(content, pal.content_bg, 4.0);
            let max_pill_w = (rc.width - 12.0).max(0.0);
            let pill_w = (rc.width * 0.50)
                .max(14.0_f32.min(max_pill_w))
                .min(max_pill_w);
            let pill_h = 7.0_f32.min(rc.height * 0.25);
            if pill_w >= 4.0 && pill_h >= 2.0 {
                let px = rc.x + (rc.width - pill_w) * 0.5;
                let py = rc.y + 6.0_f32.min((rc.height - pill_h).max(0.0));
                p.bordered(
                    r(px, py, pill_w, pill_h),
                    pal.surface,
                    pill_h * 0.5,
                    pal.border_strong,
                );
                if rc.width >= 48.0 {
                    let dot = 5.0_f32.min(pill_h);
                    let dy = py + (pill_h - dot) * 0.5;
                    p.quad(
                        r(px - dot - 3.0, dy, dot, dot),
                        pal.border_strong,
                        dot * 0.5,
                    );
                    p.quad(
                        r(px + pill_w + 3.0, dy, dot, dot),
                        pal.border_strong,
                        dot * 0.5,
                    );
                }
            }
        }
        LayoutMode::Horizontal => {
            let chrome = r(rc.x, rc.y, rc.width, 12.0_f32.min(rc.height));
            p.quad(chrome, pal.border_strong, 5.0);
            let content = r(
                rc.x + 5.0,
                rc.y + chrome.height + 4.0,
                rc.width - 10.0,
                rc.height - chrome.height - 9.0,
            );
            p.quad(content, pal.content_bg, 3.0);
        }
        LayoutMode::Vertical => {
            let chrome = r(rc.x, rc.y, 20.0_f32.min(rc.width / 4.0), rc.height);
            p.quad(chrome, pal.border_strong, 5.0);
            let content = r(
                rc.x + chrome.width + 5.0,
                rc.y + 5.0,
                rc.width - chrome.width - 10.0,
                rc.height - 10.0,
            );
            p.quad(content, pal.content_bg, 3.0);
        }
    }
}

fn engine_matches(engine: SearchEngineId, section: &str, terms: &[&str]) -> bool {
    matches(
        terms,
        section,
        "Moteurs disponibles",
        &format!("{} {}", engine.label(), engine.domain()),
    )
}

fn draw_engines(
    p: &mut Painter,
    input: &RenderInput<'_>,
    col: Rect,
    y: &mut f32,
    section: &str,
    terms: &[&str],
) {
    let pal = p.pal;
    let engines: Vec<_> = SearchEngineId::ALL
        .into_iter()
        .filter(|&engine| engine_matches(engine, section, terms))
        .collect();
    if engines.is_empty() {
        return;
    }
    group_title(p, col, y, "Moteurs disponibles", 14.0);
    let current = input.browser.settings.search_engine;
    let row_h = 52.0;
    p.bordered(
        r(col.x, *y, col.width, row_h * engines.len() as f32),
        pal.content_bg,
        11.0,
        pal.border,
    );
    for (i, engine) in engines.into_iter().enumerate() {
        let row = r(col.x + 1.0, *y, col.width - 2.0, row_h);
        let action = UiAction::SetSearchEngine(engine);
        let active = engine == current;
        if i > 0 {
            p.separator_h(row.x, row.y, row.width);
        }
        if p.is_hovered(&action) {
            p.quad(
                r(row.x, row.y + 1.0, row.width, row.height - 1.0),
                pal.surface_hover,
                8.0,
            );
        }
        let inner = inset_x(row, 19.0);
        if inner.width >= 28.0 {
            let radio = r(inner.x, inner.y + 19.0, 14.0, 14.0);
            let color = if active { pal.accent } else { pal.text_muted };
            p.bordered(radio, pal.content_bg, 7.0, color);
            if active {
                p.quad(r(radio.x + 3.0, radio.y + 3.0, 8.0, 8.0), pal.accent, 4.0);
            }
        }
        let mono_w = if inner.width >= 140.0 { 41.0 } else { 0.0 };
        if mono_w > 0.0 {
            p.monogram(
                r(inner.x + 27.0, inner.y + 13.0, 26.0, 26.0),
                engine.monogram(),
                12.0,
            );
        }
        let show_badge = active && inner.width >= 230.0;
        let label = r(
            inner.x + 23.0 + mono_w,
            inner.y + 9.0,
            inner.width - 23.0 - mono_w - if show_badge { 90.0 } else { 0.0 },
            19.0,
        );
        p.text_ex(
            label,
            engine.label(),
            13.0,
            pal.text_primary,
            FontWeight::SemiBold,
            TextAlign::Left,
        );
        p.label(
            r(label.x, label.y + 15.0, label.width, 18.0),
            engine.domain(),
            TypeScale::CAPTION.size,
            pal.text_secondary,
        );
        if show_badge {
            let badge = r(inner.x + inner.width - 82.0, inner.y + 16.0, 82.0, 20.0);
            components::badge(p, badge, "Par défaut", BadgeTone::Info);
        }
        p.hit(row, action);
        *y += row_h;
    }
}

fn draw_about(p: &mut Painter, col: Rect, y: &mut f32, update: &UpdateStatus) {
    let pal = p.pal;
    let card = inset_x(
        r(col.x, *y, col.width, 0.0),
        if col.width < 260.0 { 4.0 } else { 16.0 },
    );
    let check = (
        "Rechercher une mise à jour",
        Some(UiAction::CheckForUpdates),
    );
    let (status, (label, action)) = match update {
        UpdateStatus::Idle => ("Aucune mise à jour signalée.".into(), check),
        UpdateStatus::UpToDate => ("Imagine est à jour.".into(), check),
        UpdateStatus::Checking => ("Recherche de mise à jour…".into(), ("Recherche…", None)),
        UpdateStatus::Available(update) => (
            format!("Mise à jour v{} disponible", update.version).into(),
            ("Mettre à jour", Some(UiAction::InstallUpdate)),
        ),
        UpdateStatus::Downloading {
            version,
            progress_pct,
        } => {
            let mut status = format!("Téléchargement de v{version}…");
            if let Some(pct) = progress_pct {
                status.push_str(&format!(" {pct} %"));
            }
            (status.into(), ("Téléchargement…", None))
        }
        UpdateStatus::Installing { version } => (
            format!("Installation de v{version} et redémarrage…").into(),
            ("Installation…", None),
        ),
        UpdateStatus::Error(error) => (Cow::Borrowed(error.as_str()), check),
    };
    let mut lines = vec![String::new()];
    for word in status.split_whitespace() {
        let line = lines.last_mut().expect("ligne de statut");
        if line.is_empty() {
            line.push_str(word);
        } else if approx_text_width(line, 12.0) + approx_text_width(word, 12.0) + 7.0 <= card.width
        {
            line.push(' ');
            line.push_str(word);
        } else {
            lines.push(word.to_owned());
        }
    }

    let status_y = card.y + 62.0;
    let buttons_y = status_y + 20.0 * lines.len() as f32 + 8.0;
    let compact_btns = col.width < 260.0;
    let btn_h = if compact_btns {
        ControlH::COMPACT
    } else {
        ControlH::STANDARD
    };
    let memory_w = 156.0_f32.min(card.width);
    let update_w =
        (crate::draw::safe_text_width(label, TypeScale::BODY.size) + 28.0).min(card.width);
    let same_row = memory_w + 8.0 + update_w <= card.width;
    let memory_button = r(card.x, buttons_y, memory_w, btn_h);
    let update_button = if same_row {
        r(card.x + memory_w + 8.0, buttons_y, update_w, btn_h)
    } else {
        r(card.x, buttons_y + btn_h + 8.0, update_w, btn_h)
    };
    let card_h = update_button.y + update_button.height + 12.0 - card.y;

    p.bordered(
        r(col.x, *y, col.width, card_h),
        pal.content_bg,
        11.0,
        pal.border,
    );
    let logo_w = 48.0_f32.min(card.width);
    p.image(
        r(card.x, card.y + 12.0, logo_w, logo_w),
        imagine_gpu::ImageId::Mascot,
    );
    let text = r(
        card.x + logo_w + 12.0,
        card.y + 10.0,
        card.width - logo_w - 12.0,
        24.0,
    );
    p.text_ex(
        text,
        "Imagine",
        17.0,
        pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    p.label(
        r(text.x, text.y + 22.0, text.width, 21.0),
        concat!(
            "Version ",
            env!("CARGO_PKG_VERSION"),
            " — Navigateur natif Rust (GPU + WebView + Mode Lecture)"
        ),
        12.0,
        pal.text_secondary,
    );
    for (i, line) in lines.iter().enumerate() {
        p.label(
            r(card.x, status_y + 20.0 * i as f32, card.width, 20.0),
            &fit_label(line, card.width, 12.0),
            12.0,
            pal.text_secondary,
        );
    }
    small_button(
        p,
        memory_button,
        "Moniteur Mémoire",
        UiAction::OpenInternalPage(InternalPage::Memory),
    );
    match action {
        Some(UiAction::InstallUpdate) => {
            accent_button(p, update_button, label, UiAction::InstallUpdate);
        }
        Some(action) => small_button(p, update_button, label, action),
        None => {
            p.bordered(update_button, pal.surface_alt, 8.0, pal.border);
            p.centered(
                update_button,
                label,
                12.0,
                pal.text_muted,
                FontWeight::Medium,
            );
        }
    }
    *y += card_h;
}

#[cfg(test)]
mod mission_c_tests {
    use imagine_core::{BrowserState, InternalPage, LayoutMode, MemoryPressure, ResolvedTheme};
    use imagine_platform::MemorySnapshot;

    use crate::layout::{build_frame, PageData, RenderInput};
    use crate::state::{PlatformChrome, SettingsSection, UiAction, UiState};

    #[test]
    fn failed_settings_search_shows_guidance_and_keeps_sections_accessible_at_480x400() {
        let mut b = BrowserState::new_with_defaults(0);
        b.settings.layout = LayoutMode::Horizontal;
        b.settings.classic_tabs_autohide = false;
        b.navigate_active(InternalPage::Settings.url(), 1);
        let ui = UiState {
            settings_search: "introuvable".into(),
            settings_search_focused: true,
            ..UiState::default()
        };
        for (w, h) in [(480.0, 400.0), (1280.0, 800.0)] {
            let f = build_frame(&RenderInput {
                browser: &b,
                ui: &ui,
                theme: ResolvedTheme::Light,
                chrome_translucent_effective: false,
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
            });
            assert!(f
                .main_list
                .texts
                .iter()
                .any(|t| t.text == "Aucun paramètre trouvé"));
            assert!(
                f.main_list
                    .texts
                    .iter()
                    .any(|t| t.text.contains("mot-clé") || t.text.contains("rubrique")),
                "indication absente à {w}x{h}"
            );
            for action in [
                UiAction::FocusSettingsSearch,
                UiAction::OpenSettingsSection(SettingsSection::General),
                UiAction::OpenSettingsSection(SettingsSection::Privacy),
            ] {
                let hit = f
                    .hit_boxes
                    .iter()
                    .find(|hb| hb.action == action)
                    .unwrap_or_else(|| panic!("{action:?} absent à {w}x{h}"));
                let cx = hit.rect.x + hit.rect.width * 0.5;
                let cy = hit.rect.y + hit.rect.height * 0.5;
                assert_eq!(f.hit_test_main(cx, cy), Some(action));
            }
        }
    }
}
