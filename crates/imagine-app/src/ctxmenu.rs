//! Construction des menus contextuels (clic droit) : onglets, barre d'adresse, liens, pages et pages web.

use std::collections::HashSet;

use imagine_core::{
    BrowserState, EngineKind, InternalPage, LayoutMode, Lifecycle, SplitEdge, TabId,
};
use imagine_ui::{ContextMenuItem, UiAction};

fn key(letter: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{letter}")
    } else {
        format!("Ctrl+{letter}")
    }
}

/// Touche de suppression, telle qu'elle est gravée sur les claviers de la plateforme.
const DELETE_KEY: &str = if cfg!(target_os = "macos") {
    "⌫"
} else {
    "Suppr"
};

fn item(label: impl Into<String>, shortcut: Option<String>, action: UiAction) -> ContextMenuItem {
    ContextMenuItem {
        label: label.into(),
        shortcut,
        action,
        disabled: false,
        separator_before: false,
    }
}

fn sep(mut it: ContextMenuItem) -> ContextMenuItem {
    it.separator_before = true;
    it
}

fn disabled_if(mut it: ContextMenuItem, off: bool) -> ContextMenuItem {
    it.disabled = off;
    it
}

/// Percent-encode une requête pour une URL de recherche.
pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn google_search_url(query: &str) -> String {
    format!(
        "https://www.google.com/search?q={}",
        url_encode(query.trim())
    )
}

fn excerpt(s: &str, max: usize) -> String {
    let one_line: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max {
        one_line
    } else {
        let mut t: String = one_line.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

fn layout_label(b: &BrowserState) -> &'static str {
    match b.settings.layout {
        LayoutMode::Compact | LayoutMode::Horizontal => "Onglets verticaux",
        LayoutMode::Vertical => "Onglets horizontaux",
    }
}

fn pip_item(active: bool, action: UiAction) -> ContextMenuItem {
    let label = if active {
        "Fermer l’incrustation vidéo"
    } else {
        "Incrustation vidéo (PiP)"
    };
    item(label, None, action)
}

/// Menu d'un onglet.
pub fn tab_menu(
    b: &BrowserState,
    id: TabId,
    other_windows: &[(u32, String)],
    video_tabs: &HashSet<TabId>,
) -> Vec<ContextMenuItem> {
    let Some(t) = b.tab(id) else {
        return Vec::new();
    };
    let active = b.active_tab == Some(id);
    let mut v = vec![
        item("Nouvel onglet", Some(key("T")), UiAction::NewTab),
        item("Dupliquer l’onglet", None, UiAction::DuplicateTab(id)),
        item(
            if t.protection.pinned {
                "Désépingler"
            } else {
                "Épingler"
            },
            None,
            UiAction::TogglePinTab(id),
        ),
    ];
    // « Mode Lecture » agit sur l'onglet actif : désactivé pour les autres.
    let reader_label = if t.engine == EngineKind::Reader {
        "Quitter le Mode Lecture"
    } else {
        "Mode Lecture"
    };
    v.push(disabled_if(
        item(reader_label, None, UiAction::ToggleReaderMode),
        !active || t.engine == EngineKind::Native,
    ));
    if t.protection.pip
        || (t.engine == EngineKind::WebView
            && (video_tabs.contains(&id) || t.protection.audio_playing))
    {
        v.push(pip_item(t.protection.pip, UiAction::ToggleTabPip(id)));
    }
    if !active
        && t.engine == EngineKind::WebView
        && t.lifecycle != Lifecycle::Hibernated
        && !t.protection.pip
    {
        v.push(item("Mettre en veille", None, UiAction::HibernateTab(id)));
    }
    v.push(sep(item(
        "Déplacer vers une nouvelle fenêtre",
        None,
        UiAction::DetachTabToNewWindow(id),
    )));
    v.extend(other_windows.iter().map(|(key, title)| {
        item(
            format!("Déplacer vers : {}", excerpt(title, 26)),
            None,
            UiAction::MoveTabToWindow {
                tab: id,
                window_key: *key,
            },
        )
    }));
    if b.tabs.len() >= 2 {
        for (index, (label, edge)) in [
            ("À droite", SplitEdge::Right),
            ("À gauche", SplitEdge::Left),
            ("En dessous", SplitEdge::Bottom),
        ]
        .into_iter()
        .enumerate()
        {
            let entry = item(label, None, UiAction::SplitTabWithActive { tab: id, edge });
            v.push(if index == 0 { sep(entry) } else { entry });
        }
    }
    v.push(sep(item(
        "Fermer l’onglet",
        Some(key("W")),
        UiAction::CloseTab(id),
    )));
    v.push(item(
        "Fermer les autres onglets",
        None,
        UiAction::CloseOtherTabs(id),
    ));
    v
}

pub fn bookmark_item_menu(id: i64, url: &str) -> Vec<ContextMenuItem> {
    vec![
        item(
            "Ouvrir dans un nouvel onglet",
            None,
            UiAction::OpenUrlInNewTab(url.into()),
        ),
        item(
            "Ouvrir dans une nouvelle fenêtre",
            None,
            UiAction::OpenUrlInNewWindow(url.into()),
        ),
        item(
            "Modifier le favori…",
            None,
            UiAction::OpenEditBookmarkPopover(id),
        ),
        item("Copier l’adresse", None, UiAction::CopyText(url.into())),
        sep(item(
            "Supprimer le favori",
            None,
            UiAction::DeleteBookmark(id),
        )),
    ]
}

pub fn bookmark_folder_menu(id: i64, can_delete: bool) -> Vec<ContextMenuItem> {
    let mut items = vec![
        item("Ouvrir les favoris", None, UiAction::OpenFolderInTabs(id)),
        item(
            "Ouvrir dans une nouvelle fenêtre",
            None,
            UiAction::OpenFolderInNewWindow(id),
        ),
    ];
    if can_delete {
        items.push(sep(item(
            "Supprimer le dossier…",
            None,
            UiAction::DeleteBookmarkFolder(id),
        )));
    }
    items
}

/// Actions communes aux favoris sélectionnés dans le gestionnaire.
pub fn bookmarks_selection_menu(count: usize) -> Vec<ContextMenuItem> {
    if count == 0 {
        return Vec::new();
    }
    vec![
        item(
            "Ouvrir dans de nouveaux onglets",
            None,
            UiAction::OpenSelectedBookmarksInTabs,
        ),
        item(
            "Ouvrir dans une nouvelle fenêtre",
            None,
            UiAction::OpenSelectedBookmarksInNewWindow,
        ),
        item(
            "Ouvrir en navigation privée",
            None,
            UiAction::OpenSelectedBookmarksPrivate,
        ),
        sep(item(
            "Copier les adresses",
            Some(key("C")),
            UiAction::CopySelectedBookmarksUrls,
        )),
        item("Déplacer vers…", None, UiAction::ToggleMoveBookmarksMenu),
        sep(item(
            "Supprimer…",
            Some(DELETE_KEY.into()),
            UiAction::DeleteSelectedBookmarks,
        )),
    ]
}

/// Menu de la barre d'adresse.
pub fn omnibox_menu(b: &BrowserState) -> Vec<ContextMenuItem> {
    let url = b
        .active_tab_meta()
        .map(|t| t.url.clone())
        .unwrap_or_default();
    let no_url = url.is_empty() || InternalPage::from_url(&url) == Some(InternalPage::NewTab);
    vec![
        item("Coller", Some(key("V")), UiAction::PasteIntoOmnibox),
        item("Coller et ouvrir", None, UiAction::PasteAndGo),
        disabled_if(
            sep(item(
                "Copier l’adresse",
                Some(key("C")),
                UiAction::CopyText(url),
            )),
            no_url,
        ),
        item(
            "Ouvrir la barre d’adresse",
            Some(key("L")),
            UiAction::OpenOmnibox,
        ),
    ]
}

/// Menu d'un lien / raccourci (`OpenUrl`).
pub fn link_menu(b: &BrowserState, url: &str) -> Vec<ContextMenuItem> {
    let mut v = vec![
        item(
            "Ouvrir dans un nouvel onglet",
            None,
            UiAction::OpenUrlInNewTab(url.to_string()),
        ),
        item(
            "Ouvrir dans une nouvelle fenêtre",
            None,
            UiAction::OpenUrlInNewWindow(url.to_string()),
        ),
        item(
            "Copier l’adresse",
            None,
            UiAction::CopyText(url.to_string()),
        ),
    ];
    if let Some(s) = b.shortcuts.iter().find(|s| s.url == url) {
        v.push(sep(item(
            "Supprimer le raccourci",
            None,
            UiAction::RemoveShortcut(s.id.clone()),
        )));
    }
    v
}

/// Menu d'une zone quelconque de la fenêtre.
pub fn page_menu(b: &BrowserState) -> Vec<ContextMenuItem> {
    let tab = b.active_tab_meta();
    let back = tab.is_some_and(|t| t.can_go_back);
    let fwd = tab.is_some_and(|t| t.can_go_forward);
    vec![
        disabled_if(item("Précédent", Some(key("[")), UiAction::GoBack), !back),
        disabled_if(item("Suivant", Some(key("]")), UiAction::GoForward), !fwd),
        item("Recharger", Some(key("R")), UiAction::Reload),
        sep(item("Nouvel onglet", Some(key("T")), UiAction::NewTab)),
        item(layout_label(b), None, UiAction::ToggleLayout),
        item("Changer de thème", None, UiAction::CycleTheme),
        sep(item(
            "Importer (Chrome / Safari / Arc)",
            None,
            UiAction::OpenInternalPage(InternalPage::Import),
        )),
        item(
            "Moniteur Mémoire",
            None,
            UiAction::OpenInternalPage(InternalPage::Memory),
        ),
    ]
}

/// Menu d'une page web (clic droit dans la WebView).
#[derive(Default)]
pub struct WebMenuTarget<'a> {
    pub link_url: Option<&'a str>,
    pub selection: Option<&'a str>,
    pub image_url: Option<&'a str>,
    pub editable: bool,
    pub spelling: Option<&'a [String]>,
}

pub fn web_menu(
    b: &BrowserState,
    bookmarked: bool,
    active_tab_has_video: bool,
    target: WebMenuTarget<'_>,
) -> Vec<ContextMenuItem> {
    let mut v: Vec<ContextMenuItem> = Vec::new();
    let push_group = |v: &mut Vec<ContextMenuItem>, group: Vec<ContextMenuItem>| {
        let mut group = group.into_iter();
        if let Some(first) = group.next() {
            v.push(if v.is_empty() { first } else { sep(first) });
            v.extend(group);
        }
    };
    if let Some(words) = target.spelling.filter(|_| target.editable) {
        if words.is_empty() {
            v.push(disabled_if(
                item("Aucune suggestion d’orthographe", None, UiAction::NoOp),
                true,
            ));
        } else {
            v.extend(
                words
                    .iter()
                    .map(|word| item(word, None, UiAction::ReplaceMisspelledWord(word.clone()))),
            );
        }
    }
    if let Some(l) = target.link_url.filter(|l| !l.is_empty()) {
        push_group(
            &mut v,
            vec![
                item(
                    "Ouvrir le lien dans un nouvel onglet",
                    None,
                    UiAction::OpenUrlInNewTab(l.to_string()),
                ),
                item(
                    "Ouvrir dans une nouvelle fenêtre",
                    None,
                    UiAction::OpenUrlInNewWindow(l.to_string()),
                ),
                item(
                    "Copier l’adresse du lien",
                    None,
                    UiAction::CopyText(l.to_string()),
                ),
            ],
        );
    }
    if let Some(s) = target.selection.filter(|s| !s.trim().is_empty()) {
        push_group(
            &mut v,
            vec![
                item("Copier", Some(key("C")), UiAction::CopyText(s.to_string())),
                item(
                    format!("Rechercher « {} » sur Google", excerpt(s, 24)),
                    None,
                    UiAction::SearchGoogleInNewTab(s.to_string()),
                ),
            ],
        );
    }
    if let Some(i) = target.image_url.filter(|i| !i.is_empty()) {
        push_group(
            &mut v,
            vec![
                item(
                    "Ouvrir l’image dans un nouvel onglet",
                    None,
                    UiAction::OpenUrlInNewTab(i.to_string()),
                ),
                item(
                    "Copier l’adresse de l’image",
                    None,
                    UiAction::CopyText(i.to_string()),
                ),
            ],
        );
    }
    if target.editable {
        push_group(
            &mut v,
            vec![item("Coller", Some(key("V")), UiAction::PasteIntoPage)],
        );
    }
    let tab = b.active_tab_meta();
    let url = tab.map(|t| t.url.clone()).unwrap_or_default();
    push_group(
        &mut v,
        vec![
            disabled_if(
                item("Précédent", Some(key("[")), UiAction::GoBack),
                !tab.is_some_and(|t| t.can_go_back),
            ),
            disabled_if(
                item("Suivant", Some(key("]")), UiAction::GoForward),
                !tab.is_some_and(|t| t.can_go_forward),
            ),
            item("Recharger", Some(key("R")), UiAction::Reload),
        ],
    );
    let mut page_tools = vec![
        item(
            if bookmarked {
                "Retirer des favoris"
            } else {
                "Ajouter aux favoris"
            },
            Some(key("D")),
            UiAction::ToggleBookmark,
        ),
        item("Mode Lecture", None, UiAction::ToggleReaderMode),
        item("Copier l’adresse", None, UiAction::CopyText(url)),
    ];
    if let Some(t) = tab.filter(|t| t.engine == EngineKind::WebView) {
        if t.protection.pip || active_tab_has_video || t.protection.audio_playing {
            page_tools.insert(2, pip_item(t.protection.pip, UiAction::TogglePip));
        }
    }
    push_group(&mut v, page_tools);
    v.push(sep(item(
        "Inspecter l’élément",
        Some("F12".into()),
        UiAction::OpenDevTools,
    )));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actions(v: &[ContextMenuItem]) -> Vec<UiAction> {
        v.iter().map(|i| i.action.clone()).collect()
    }

    #[test]
    fn google_url_is_encoded() {
        assert_eq!(
            google_search_url("rust ownership"),
            "https://www.google.com/search?q=rust+ownership"
        );
        assert_eq!(
            google_search_url("a&b=é"),
            "https://www.google.com/search?q=a%26b%3D%C3%A9"
        );
    }

    #[test]
    fn tab_menu_contents() {
        let mut b = BrowserState::new_with_defaults(0);
        let a = b.open_url_in_new_tab("https://a.com", 1);
        let c = b.open_url_in_new_tab("https://c.com", 2);
        let m = tab_menu(&b, a, &[], &HashSet::new());
        let acts = actions(&m);
        for x in [
            UiAction::DuplicateTab(a),
            UiAction::TogglePinTab(a),
            UiAction::CloseTab(a),
            UiAction::CloseOtherTabs(a),
            UiAction::HibernateTab(a),
        ] {
            assert!(acts.contains(&x), "{x:?}");
        }
        assert!(
            m.iter()
                .find(|i| i.action == UiAction::ToggleReaderMode)
                .unwrap()
                .disabled
        );
        let m = tab_menu(&b, c, &[], &HashSet::new());
        assert!(!actions(&m).contains(&UiAction::HibernateTab(c)));
        assert!(
            !m.iter()
                .find(|i| i.action == UiAction::ToggleReaderMode)
                .unwrap()
                .disabled
        );
        assert!(tab_menu(&b, TabId(999), &[], &HashSet::new()).is_empty());
    }

    #[test]
    fn split_menu_offers_the_three_edges_only_with_multiple_tabs() {
        let mut browser = BrowserState::with_id_base(1, 0);
        let active = browser.active_tab.unwrap();
        let edges = |browser: &BrowserState| {
            tab_menu(browser, active, &[], &HashSet::new())
                .into_iter()
                .filter(|item| matches!(item.action, UiAction::SplitTabWithActive { .. }))
                .collect::<Vec<_>>()
        };
        assert!(edges(&browser).is_empty());
        browser.open_new_tab(1);
        let entries = edges(&browser);
        assert_eq!(entries.len(), 3);
        for (index, (item, (label, edge))) in entries
            .iter()
            .zip([
                ("À droite", SplitEdge::Right),
                ("À gauche", SplitEdge::Left),
                ("En dessous", SplitEdge::Bottom),
            ])
            .enumerate()
        {
            assert_eq!(item.label, label);
            assert_eq!(
                item.action,
                UiAction::SplitTabWithActive { tab: active, edge }
            );
            assert_eq!(item.separator_before, index == 0);
        }
    }

    #[test]
    fn tab_menu_offers_a_new_window_and_each_existing_target() {
        let b = BrowserState::new_with_defaults(0);
        let tab = b.active_tab.unwrap();
        let m = tab_menu(
            &b,
            tab,
            &[
                (2, "Courte".into()),
                (3, "abcdefghijklmnopqrstuvwxyzé".into()),
            ],
            &HashSet::new(),
        );
        let moves: Vec<_> = m
            .iter()
            .filter(|i| i.label.starts_with("Déplacer"))
            .collect();
        assert_eq!(moves.len(), 3);
        assert_eq!(moves[0].action, UiAction::DetachTabToNewWindow(tab));
        assert_eq!(moves[1].label, "Déplacer vers : Courte");
        assert_eq!(
            moves[1].action,
            UiAction::MoveTabToWindow { tab, window_key: 2 }
        );
        assert_eq!(moves[2].label, "Déplacer vers : abcdefghijklmnopqrstuvwxy…");
        assert_eq!(
            moves[2].action,
            UiAction::MoveTabToWindow { tab, window_key: 3 }
        );
    }

    #[test]
    fn link_menu_offers_shortcut_removal_only_for_known() {
        let b = BrowserState::new_with_defaults(0);
        let known = b.shortcuts.first().map(|s| (s.url.clone(), s.id.clone()));
        if let Some((url, id)) = known {
            assert!(actions(&link_menu(&b, &url)).contains(&UiAction::RemoveShortcut(id)));
        }
        let m = link_menu(&b, "https://inconnu.example/");
        assert_eq!(m.len(), 3);
        assert!(actions(&m).contains(&UiAction::OpenUrlInNewWindow(
            "https://inconnu.example/".into()
        )));
        assert!(!actions(&m)
            .iter()
            .any(|a| matches!(a, UiAction::RemoveShortcut(_))));
    }

    #[test]
    fn web_menu_groups_and_states() {
        let mut b = BrowserState::new_with_defaults(0);
        b.open_url_in_new_tab("https://a.com/p", 1);
        let long = "un très long texte sélectionné qui dépasse largement";
        let m = web_menu(
            &b,
            true,
            false,
            WebMenuTarget {
                link_url: Some("https://l.com"),
                selection: Some(long),
                image_url: Some("https://i.com/x.png"),
                editable: true,
                spelling: None,
            },
        );
        let acts = actions(&m);
        assert!(acts.contains(&UiAction::OpenUrlInNewTab("https://l.com".into())));
        assert!(acts.contains(&UiAction::OpenUrlInNewWindow("https://l.com".into())));
        assert!(acts.contains(&UiAction::SearchGoogleInNewTab(long.into())));
        assert!(acts.contains(&UiAction::PasteIntoPage));
        assert!(acts.contains(&UiAction::CopyText("https://a.com/p".into())));
        assert!(!m[0].separator_before);
        assert!(
            m.iter()
                .find(|i| i.action == UiAction::GoBack)
                .unwrap()
                .disabled
        );
        assert!(m.iter().any(|i| i.label == "Retirer des favoris"));
        let g = m
            .iter()
            .find(|i| matches!(i.action, UiAction::SearchGoogleInNewTab(_)))
            .unwrap();
        assert!(g.label.starts_with("Rechercher « ") && g.label.chars().count() <= 52);
        // Les outils restent accessibles sans lien ni sélection.
        let m = web_menu(&b, false, false, WebMenuTarget::default());
        assert!(!actions(&m).contains(&UiAction::PasteIntoPage));
        assert!(!actions(&m)
            .iter()
            .any(|a| matches!(a, UiAction::OpenUrlInNewWindow(_))));
        assert!(m.iter().any(|i| i.label == "Ajouter aux favoris"));
        let inspect = m.last().unwrap();
        assert_eq!(inspect.action, UiAction::OpenDevTools);
        assert_eq!(inspect.label, "Inspecter l’élément");
        assert_eq!(inspect.shortcut.as_deref(), Some("F12"));
        assert!(inspect.separator_before);
    }

    #[test]
    fn web_menu_starts_with_spelling_suggestions() {
        let browser = BrowserState::new_with_defaults(0);
        let words = ["bonjour".to_owned(), "bonsoir".to_owned()];
        let menu = web_menu(
            &browser,
            false,
            false,
            WebMenuTarget {
                editable: true,
                spelling: Some(&words),
                ..Default::default()
            },
        );
        assert_eq!(
            menu[0].action,
            UiAction::ReplaceMisspelledWord("bonjour".into())
        );
        assert_eq!(
            menu[1].action,
            UiAction::ReplaceMisspelledWord("bonsoir".into())
        );
        assert!(!menu[0].disabled && !menu[0].separator_before && !menu[1].separator_before);
        assert_eq!(menu[2].action, UiAction::PasteIntoPage);
        assert!(menu[2].separator_before);

        let menu = web_menu(
            &browser,
            false,
            false,
            WebMenuTarget {
                editable: true,
                spelling: Some(&[]),
                ..Default::default()
            },
        );
        assert_eq!(menu[0].label, "Aucune suggestion d’orthographe");
        assert!(menu[0].disabled && menu[1].separator_before);
    }

    #[test]
    fn pip_items_follow_video_audio_and_pip_state() {
        let mut b = BrowserState::new_with_defaults(0);
        let native = b.active_tab.unwrap();
        let tab = b.open_url_in_new_tab("https://example.com", 1);
        let video = HashSet::from([tab, native]);
        let empty = HashSet::new();
        let tab_label = |b: &BrowserState, id, video: &HashSet<TabId>| {
            tab_menu(b, id, &[], video)
                .into_iter()
                .find(|it| it.action == UiAction::ToggleTabPip(id))
                .map(|it| it.label)
        };
        let web_label = |b: &BrowserState, video| {
            web_menu(b, false, video, WebMenuTarget::default())
                .into_iter()
                .find(|it| it.action == UiAction::TogglePip)
                .map(|it| it.label)
        };

        assert_eq!(tab_label(&b, native, &video), None);
        assert_eq!(tab_label(&b, tab, &empty), None);
        assert_eq!(web_label(&b, false), None);
        assert_eq!(
            tab_label(&b, tab, &video).as_deref(),
            Some("Incrustation vidéo (PiP)")
        );
        assert_eq!(
            web_label(&b, true).as_deref(),
            Some("Incrustation vidéo (PiP)")
        );
        b.tabs.last_mut().unwrap().protection.audio_playing = true;
        assert_eq!(
            tab_label(&b, tab, &empty).as_deref(),
            Some("Incrustation vidéo (PiP)")
        );
        assert_eq!(
            web_label(&b, false).as_deref(),
            Some("Incrustation vidéo (PiP)")
        );
        b.tabs.last_mut().unwrap().protection = imagine_core::TabProtection {
            pip: true,
            ..Default::default()
        };
        assert_eq!(
            web_label(&b, false).as_deref(),
            Some("Fermer l’incrustation vidéo")
        );
        b.activate_tab(native, 2);
        assert_eq!(
            tab_label(&b, tab, &empty).as_deref(),
            Some("Fermer l’incrustation vidéo")
        );
        assert!(!actions(&tab_menu(&b, tab, &[], &empty)).contains(&UiAction::HibernateTab(tab)));
    }

    #[test]
    fn individual_bookmark_and_folder_menus_expose_editing_and_deletion() {
        let url = "https://example.org";
        let items = bookmark_item_menu(14, url);
        let actions: Vec<_> = items.iter().map(|item| item.action.clone()).collect();
        assert_eq!(
            actions,
            [
                UiAction::OpenUrlInNewTab(url.into()),
                UiAction::OpenUrlInNewWindow(url.into()),
                UiAction::OpenEditBookmarkPopover(14),
                UiAction::CopyText(url.into()),
                UiAction::DeleteBookmark(14),
            ]
        );
        assert!(items[4].separator_before);
        assert_eq!(bookmark_folder_menu(3, false).len(), 2);
        let folder = bookmark_folder_menu(3, true);
        assert_eq!(folder[2].action, UiAction::DeleteBookmarkFolder(3));
        assert!(folder[2].separator_before);
    }

    #[test]
    fn grouped_bookmark_actions_and_separators_match_the_manager() {
        assert!(bookmarks_selection_menu(0).is_empty());
        let menu = bookmarks_selection_menu(3);
        assert_eq!(
            actions(&menu),
            [
                UiAction::OpenSelectedBookmarksInTabs,
                UiAction::OpenSelectedBookmarksInNewWindow,
                UiAction::OpenSelectedBookmarksPrivate,
                UiAction::CopySelectedBookmarksUrls,
                UiAction::ToggleMoveBookmarksMenu,
                UiAction::DeleteSelectedBookmarks,
            ]
        );
        assert_eq!(
            menu.iter()
                .map(|item| item.separator_before)
                .collect::<Vec<_>>(),
            [false, false, false, true, false, true]
        );
        assert!(menu.iter().all(|item| !item.disabled));
        assert_eq!(menu[3].shortcut.as_deref(), Some(key("C").as_str()));
        assert_eq!(menu[5].shortcut.as_deref(), Some(DELETE_KEY));
    }

    #[test]
    fn page_and_omnibox_menus() {
        let b = BrowserState::new_with_defaults(0);
        assert!(actions(&page_menu(&b)).contains(&UiAction::OpenInternalPage(InternalPage::Import)));
        let o = omnibox_menu(&b);
        assert!(o.iter().any(|i| i.action == UiAction::PasteAndGo));
        assert!(
            o.iter()
                .find(|i| matches!(i.action, UiAction::CopyText(_)))
                .unwrap()
                .disabled
        );
    }
}
