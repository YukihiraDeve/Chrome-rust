//! Mapping pur des touches vers des commandes (testable sans fenêtre).

use winit::keyboard::{Key, ModifiersState, NamedKey};

/// Modificateur « primaire » : Cmd sur macOS, Ctrl ailleurs.
pub fn primary_modifier() -> ModifiersState {
    if cfg!(target_os = "macos") {
        ModifiersState::SUPER
    } else {
        ModifiersState::CONTROL
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutCmd {
    OpenOmnibox,
    NewTab,
    CloseTab,
    Reload,
    Back,
    Forward,
    ToggleLayout,
    ToggleReader,
    OpenMemory,
    ToggleBookmark,
    OpenHistory,
    OpenBookmarks,
    OpenDownloads,
    FindInPage,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    /// Index 0-based de l'onglet à activer.
    ActivateTab(usize),
    Escape,
    ReopenClosedTab,
    NextTab,
    PrevTab,
    LastTab,
    FindNext,
    FindPrev,
    OpenSettings,
    OpenPasswords,
    Quit,
}

pub fn map_shortcut(key: &Key, mods: ModifiersState) -> Option<ShortcutCmd> {
    map_shortcut_for(key, mods, primary_modifier())
}

pub fn map_shortcut_for(key: &Key, mods: ModifiersState, primary: ModifiersState) -> Option<ShortcutCmd> {
    if matches!(key, Key::Named(NamedKey::Escape)) {
        return Some(ShortcutCmd::Escape);
    }
    let shift = mods.shift_key();
    let super_primary = primary == ModifiersState::SUPER;
    // Ctrl+Tab / Ctrl+Shift+Tab (macOS et Windows).
    if matches!(key, Key::Named(NamedKey::Tab)) && mods.control_key() && !mods.super_key() && !mods.alt_key() {
        return Some(if shift { ShortcutCmd::PrevTab } else { ShortcutCmd::NextTab });
    }
    if matches!(key, Key::Named(NamedKey::F5)) {
        return Some(ShortcutCmd::Reload);
    }
    if matches!(key, Key::Named(NamedKey::F6)) {
        return Some(ShortcutCmd::OpenOmnibox);
    }
    // Ctrl+F accepté aussi sur macOS.
    if let Key::Character(c) = key {
        if mods.control_key() && !mods.super_key() && !mods.alt_key() && !shift && c.eq_ignore_ascii_case("f") {
            return Some(ShortcutCmd::FindInPage);
        }
    }
    if super_primary && mods.contains(primary) && mods.alt_key() {
        match key {
            Key::Named(NamedKey::ArrowRight) => return Some(ShortcutCmd::NextTab),
            Key::Named(NamedKey::ArrowLeft) => return Some(ShortcutCmd::PrevTab),
            _ => {}
        }
    }
    if mods.alt_key() && !mods.contains(primary) {
        return match key {
            Key::Named(NamedKey::ArrowLeft) => Some(ShortcutCmd::Back),
            Key::Named(NamedKey::ArrowRight) => Some(ShortcutCmd::Forward),
            _ => None,
        };
    }
    if !mods.contains(primary) {
        return None;
    }
    if super_primary && !mods.alt_key() && !shift {
        match key {
            Key::Named(NamedKey::ArrowLeft) => return Some(ShortcutCmd::Back),
            Key::Named(NamedKey::ArrowRight) => return Some(ShortcutCmd::Forward),
            _ => {}
        }
    }
    if mods.alt_key() {
        // Préserve AltGr (Ctrl+Alt) sous Windows.
        return None;
    }
    let Key::Character(s) = key else {
        return None;
    };
    let c = s.to_lowercase();
    match (c.as_str(), shift) {
        ("l" | "k", false) => Some(ShortcutCmd::OpenOmnibox),
        ("t", false) => Some(ShortcutCmd::NewTab),
        ("t", true) => Some(ShortcutCmd::ReopenClosedTab),
        ("g", false) => Some(ShortcutCmd::FindNext),
        ("g", true) => Some(ShortcutCmd::FindPrev),
        (",", false) => Some(ShortcutCmd::OpenSettings),
        ("p", true) => Some(ShortcutCmd::OpenPasswords),
        ("q", false) if super_primary => Some(ShortcutCmd::Quit),
        ("9", false) => Some(ShortcutCmd::LastTab),
        ("w", false) => Some(ShortcutCmd::CloseTab),
        ("r", false) => Some(ShortcutCmd::Reload),
        ("r", true) => Some(ShortcutCmd::ToggleReader),
        ("[", false) => Some(ShortcutCmd::Back),
        ("]", false) => Some(ShortcutCmd::Forward),
        ("b", false) | ("s", true) => Some(ShortcutCmd::ToggleLayout),
        ("m", true) => Some(ShortcutCmd::OpenMemory),
        ("d", false) => Some(ShortcutCmd::ToggleBookmark),
        ("y", false) => Some(ShortcutCmd::OpenHistory),
        ("h", false) if primary == ModifiersState::CONTROL => Some(ShortcutCmd::OpenHistory),
        ("b", true) => Some(ShortcutCmd::OpenBookmarks),
        ("j", true) => Some(ShortcutCmd::OpenDownloads),
        ("f", false) => Some(ShortcutCmd::FindInPage),
        ("+" | "=", _) => Some(ShortcutCmd::ZoomIn),
        ("-", _) => Some(ShortcutCmd::ZoomOut),
        ("0", false) => Some(ShortcutCmd::ZoomReset),
        (d, false) if d.len() == 1 => {
            let n = d.chars().next()?.to_digit(10)?;
            (1..=8).contains(&n).then(|| ShortcutCmd::ActivateTab(n as usize - 1))
        }
        _ => None,
    }
}

/// Commande d'édition de texte (Omnibox ou formulaire de raccourci).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditCmd {
    Submit,
    /// `Shift + Entrée` (occurrence précédente dans la recherche dans la page).
    ShiftSubmit,
    Up,
    Down,
    Complete,
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Insert(String),
    Paste,
    Copy,
    SelectAll,
    Cut,
    DeleteWordBackward,
}

/// Convertit un raccourci remonté par une WebView (nom JS + modificateurs).
pub fn map_webview_shortcut(key: &str, meta: bool, ctrl: bool, shift: bool, alt: bool) -> Option<ShortcutCmd> {
    map_webview_shortcut_for(key, meta, ctrl, shift, alt, primary_modifier())
}

pub fn map_webview_shortcut_for(
    key: &str,
    meta: bool,
    ctrl: bool,
    shift: bool,
    alt: bool,
    primary: ModifiersState,
) -> Option<ShortcutCmd> {
    let k = match key {
        "Escape" => Key::Named(NamedKey::Escape),
        "Tab" => Key::Named(NamedKey::Tab),
        "ArrowLeft" => Key::Named(NamedKey::ArrowLeft),
        "ArrowRight" => Key::Named(NamedKey::ArrowRight),
        "F5" => Key::Named(NamedKey::F5),
        "F6" => Key::Named(NamedKey::F6),
        s if s.chars().count() == 1 => Key::Character(s.into()),
        _ => return None,
    };
    let mut mods = ModifiersState::empty();
    mods.set(ModifiersState::SUPER, meta);
    mods.set(ModifiersState::CONTROL, ctrl);
    mods.set(ModifiersState::SHIFT, shift);
    mods.set(ModifiersState::ALT, alt);
    map_shortcut_for(&k, mods, primary)
}

pub fn map_edit(key: &Key, text: Option<&str>, mods: ModifiersState) -> Option<EditCmd> {
    if matches!(key, Key::Named(NamedKey::Backspace)) {
        let word = if cfg!(target_os = "macos") { mods.alt_key() } else { mods.control_key() };
        if word {
            return Some(EditCmd::DeleteWordBackward);
        }
    }
    if let Key::Named(n) = key {
        let cmd = match n {
            NamedKey::Enter if mods.shift_key() => Some(EditCmd::ShiftSubmit),
            NamedKey::Enter => Some(EditCmd::Submit),
            NamedKey::ArrowUp => Some(EditCmd::Up),
            NamedKey::ArrowDown => Some(EditCmd::Down),
            NamedKey::ArrowLeft => Some(EditCmd::Left),
            NamedKey::ArrowRight => Some(EditCmd::Right),
            NamedKey::Tab => Some(EditCmd::Complete),
            NamedKey::Backspace => Some(EditCmd::Backspace),
            NamedKey::Delete => Some(EditCmd::Delete),
            NamedKey::Home => Some(EditCmd::Home),
            NamedKey::End => Some(EditCmd::End),
            _ => None,
        };
        if cmd.is_some() {
            return cmd;
        }
    }
    if mods.contains(primary_modifier()) && !mods.shift_key() {
        if let Key::Character(c) = key {
            if c.eq_ignore_ascii_case("v") {
                return Some(EditCmd::Paste);
            }
            if c.eq_ignore_ascii_case("c") {
                return Some(EditCmd::Copy);
            }
            if c.eq_ignore_ascii_case("a") {
                return Some(EditCmd::SelectAll);
            }
            if c.eq_ignore_ascii_case("x") {
                return Some(EditCmd::Cut);
            }
        }
    }
    if mods.control_key() || mods.super_key() {
        return None;
    }
    let t = text?;
    (!t.is_empty() && !t.chars().any(char::is_control)).then(|| EditCmd::Insert(t.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(s: &str) -> Key {
        Key::Character(s.into())
    }

    const CMD: ModifiersState = ModifiersState::SUPER;
    const CTRL: ModifiersState = ModifiersState::CONTROL;

    #[test]
    fn omnibox_and_tabs() {
        assert_eq!(map_shortcut_for(&ch("l"), CMD, CMD), Some(ShortcutCmd::OpenOmnibox));
        assert_eq!(map_shortcut_for(&ch("k"), CMD, CMD), Some(ShortcutCmd::OpenOmnibox));
        assert_eq!(map_shortcut_for(&ch("t"), CMD, CMD), Some(ShortcutCmd::NewTab));
        assert_eq!(map_shortcut_for(&ch("w"), CMD, CMD), Some(ShortcutCmd::CloseTab));
        assert_eq!(map_shortcut_for(&ch("r"), CMD, CMD), Some(ShortcutCmd::Reload));
    }

    #[test]
    fn primary_modifier_is_required() {
        assert_eq!(map_shortcut_for(&ch("l"), CTRL, CMD), None);
        assert_eq!(map_shortcut_for(&ch("l"), ModifiersState::empty(), CTRL), None);
        assert_eq!(map_shortcut_for(&ch("l"), CTRL, CTRL), Some(ShortcutCmd::OpenOmnibox));
    }

    #[test]
    fn shift_variants_and_layout() {
        let cs = CMD | ModifiersState::SHIFT;
        assert_eq!(map_shortcut_for(&ch("R"), cs, CMD), Some(ShortcutCmd::ToggleReader));
        assert_eq!(map_shortcut_for(&ch("M"), cs, CMD), Some(ShortcutCmd::OpenMemory));
        assert_eq!(map_shortcut_for(&ch("S"), cs, CMD), Some(ShortcutCmd::ToggleLayout));
        assert_eq!(map_shortcut_for(&ch("b"), CMD, CMD), Some(ShortcutCmd::ToggleLayout));
    }

    #[test]
    fn history_navigation() {
        assert_eq!(map_shortcut_for(&ch("["), CMD, CMD), Some(ShortcutCmd::Back));
        assert_eq!(map_shortcut_for(&ch("]"), CMD, CMD), Some(ShortcutCmd::Forward));
        let alt = ModifiersState::ALT;
        assert_eq!(map_shortcut_for(&Key::Named(NamedKey::ArrowLeft), alt, CMD), Some(ShortcutCmd::Back));
        assert_eq!(map_shortcut_for(&Key::Named(NamedKey::ArrowRight), alt, CMD), Some(ShortcutCmd::Forward));
    }

    #[test]
    fn digits_and_escape() {
        assert_eq!(map_shortcut_for(&ch("1"), CMD, CMD), Some(ShortcutCmd::ActivateTab(0)));
        assert_eq!(map_shortcut_for(&ch("8"), CMD, CMD), Some(ShortcutCmd::ActivateTab(7)));
        assert_eq!(map_shortcut_for(&ch("9"), CMD, CMD), Some(ShortcutCmd::LastTab));
        assert_eq!(map_shortcut_for(&ch("0"), CMD, CMD), Some(ShortcutCmd::ZoomReset));
        assert_eq!(
            map_shortcut_for(&Key::Named(NamedKey::Escape), ModifiersState::empty(), CMD),
            Some(ShortcutCmd::Escape)
        );
    }

    #[test]
    fn edit_keys() {
        let none = ModifiersState::empty();
        assert_eq!(map_edit(&Key::Named(NamedKey::Enter), None, none), Some(EditCmd::Submit));
        assert_eq!(map_edit(&Key::Named(NamedKey::Tab), None, none), Some(EditCmd::Complete));
        assert_eq!(map_edit(&ch("a"), Some("a"), none), Some(EditCmd::Insert("a".into())));
        assert_eq!(map_edit(&Key::Named(NamedKey::Space), Some(" "), none), Some(EditCmd::Insert(" ".into())));
        assert_eq!(map_edit(&ch("z"), Some("z"), CMD), None);
        assert_eq!(map_edit(&ch("v"), Some("v"), primary_modifier()), Some(EditCmd::Paste));
        assert_eq!(map_edit(&ch("V"), Some("V"), primary_modifier()), Some(EditCmd::Paste));
        assert_eq!(map_edit(&ch("v"), Some("v"), ModifiersState::empty()), Some(EditCmd::Insert("v".into())));
        assert_eq!(map_edit(&ch("a"), Some("\u{1}"), none), None);
        assert_eq!(map_edit(&Key::Named(NamedKey::Shift), None, none), None);
    }

    #[test]
    fn daily_feature_shortcuts() {
        let cs = CMD | ModifiersState::SHIFT;
        let ctrl_shift = CTRL | ModifiersState::SHIFT;
        assert_eq!(map_shortcut_for(&ch("d"), CMD, CMD), Some(ShortcutCmd::ToggleBookmark));
        assert_eq!(map_shortcut_for(&ch("y"), CMD, CMD), Some(ShortcutCmd::OpenHistory));
        assert_eq!(map_shortcut_for(&ch("h"), CTRL, CTRL), Some(ShortcutCmd::OpenHistory));
        assert_eq!(map_shortcut_for(&ch("y"), CTRL, CTRL), Some(ShortcutCmd::OpenHistory));
        assert_eq!(map_shortcut_for(&ch("h"), CMD, CMD), None);
        assert_eq!(map_shortcut_for(&ch("B"), cs, CMD), Some(ShortcutCmd::OpenBookmarks));
        assert_eq!(map_shortcut_for(&ch("J"), ctrl_shift, CTRL), Some(ShortcutCmd::OpenDownloads));
        assert_eq!(map_shortcut_for(&ch("f"), CMD, CMD), Some(ShortcutCmd::FindInPage));
        assert_eq!(map_shortcut_for(&ch("f"), CTRL, CTRL), Some(ShortcutCmd::FindInPage));
    }

    #[test]
    fn zoom_shortcuts() {
        assert_eq!(map_shortcut_for(&ch("+"), CMD | ModifiersState::SHIFT, CMD), Some(ShortcutCmd::ZoomIn));
        assert_eq!(map_shortcut_for(&ch("="), CMD, CMD), Some(ShortcutCmd::ZoomIn));
        assert_eq!(map_shortcut_for(&ch("-"), CTRL, CTRL), Some(ShortcutCmd::ZoomOut));
        assert_eq!(map_shortcut_for(&ch("0"), CTRL, CTRL), Some(ShortcutCmd::ZoomReset));
    }

    #[test]
    fn copy_and_shift_submit() {
        assert_eq!(map_edit(&ch("c"), Some("c"), primary_modifier()), Some(EditCmd::Copy));
        assert_eq!(map_edit(&ch("c"), Some("c"), ModifiersState::empty()), Some(EditCmd::Insert("c".into())));
        assert_eq!(map_edit(&Key::Named(NamedKey::Enter), None, ModifiersState::SHIFT), Some(EditCmd::ShiftSubmit));
        assert_eq!(map_edit(&Key::Named(NamedKey::Enter), None, ModifiersState::empty()), Some(EditCmd::Submit));
    }

    #[test]
    fn new_shortcuts() {
        let cs = CMD | ModifiersState::SHIFT;
        let tab = Key::Named(NamedKey::Tab);
        assert_eq!(map_shortcut_for(&ch("T"), cs, CMD), Some(ShortcutCmd::ReopenClosedTab));
        assert_eq!(map_shortcut_for(&ch("g"), CMD, CMD), Some(ShortcutCmd::FindNext));
        assert_eq!(map_shortcut_for(&ch("G"), cs, CMD), Some(ShortcutCmd::FindPrev));
        assert_eq!(map_shortcut_for(&ch(","), CMD, CMD), Some(ShortcutCmd::OpenSettings));
        assert_eq!(map_shortcut_for(&ch("P"), cs, CMD), Some(ShortcutCmd::OpenPasswords));
        assert_eq!(map_shortcut_for(&ch("q"), CMD, CMD), Some(ShortcutCmd::Quit));
        assert_eq!(map_shortcut_for(&ch("q"), CTRL, CTRL), None);
        assert_eq!(map_shortcut_for(&Key::Named(NamedKey::F5), ModifiersState::empty(), CMD), Some(ShortcutCmd::Reload));
        assert_eq!(map_shortcut_for(&Key::Named(NamedKey::F6), ModifiersState::empty(), CTRL), Some(ShortcutCmd::OpenOmnibox));
        assert_eq!(map_shortcut_for(&tab, CTRL, CMD), Some(ShortcutCmd::NextTab));
        assert_eq!(map_shortcut_for(&tab, CTRL | ModifiersState::SHIFT, CTRL), Some(ShortcutCmd::PrevTab));
        assert_eq!(map_shortcut_for(&ch("f"), CTRL, CMD), Some(ShortcutCmd::FindInPage));
        let ca = CMD | ModifiersState::ALT;
        assert_eq!(map_shortcut_for(&Key::Named(NamedKey::ArrowRight), ca, CMD), Some(ShortcutCmd::NextTab));
        assert_eq!(map_shortcut_for(&Key::Named(NamedKey::ArrowLeft), ca, CMD), Some(ShortcutCmd::PrevTab));
        assert_eq!(map_shortcut_for(&Key::Named(NamedKey::ArrowLeft), CMD, CMD), Some(ShortcutCmd::Back));
        assert_eq!(map_shortcut_for(&Key::Named(NamedKey::ArrowRight), CMD, CMD), Some(ShortcutCmd::Forward));
    }

    #[test]
    fn webview_shortcuts() {
        assert_eq!(map_webview_shortcut_for("t", true, false, false, false, CMD), Some(ShortcutCmd::NewTab));
        assert_eq!(map_webview_shortcut_for("T", true, false, true, false, CMD), Some(ShortcutCmd::ReopenClosedTab));
        assert_eq!(map_webview_shortcut_for("Tab", false, true, false, false, CTRL), Some(ShortcutCmd::NextTab));
        assert_eq!(map_webview_shortcut_for("Tab", false, true, true, false, CTRL), Some(ShortcutCmd::PrevTab));
        assert_eq!(map_webview_shortcut_for("F5", false, false, false, false, CMD), Some(ShortcutCmd::Reload));
        assert_eq!(map_webview_shortcut_for("F6", false, false, false, false, CMD), Some(ShortcutCmd::OpenOmnibox));
        assert_eq!(map_webview_shortcut_for("Escape", false, false, false, false, CMD), Some(ShortcutCmd::Escape));
        assert_eq!(map_webview_shortcut_for("ArrowLeft", false, false, false, true, CMD), Some(ShortcutCmd::Back));
        assert_eq!(map_webview_shortcut_for("f", false, true, false, false, CMD), Some(ShortcutCmd::FindInPage));
        assert_eq!(map_webview_shortcut_for("a", false, false, false, false, CMD), None);
        assert_eq!(map_webview_shortcut_for("Enter", true, false, false, false, CMD), None);
    }

    #[test]
    fn edit_select_all_cut_word() {
        let p = primary_modifier();
        assert_eq!(map_edit(&ch("a"), Some("a"), p), Some(EditCmd::SelectAll));
        assert_eq!(map_edit(&ch("x"), Some("x"), p), Some(EditCmd::Cut));
        let m = if cfg!(target_os = "macos") { ModifiersState::ALT } else { ModifiersState::CONTROL };
        assert_eq!(map_edit(&Key::Named(NamedKey::Backspace), None, m), Some(EditCmd::DeleteWordBackward));
        assert_eq!(map_edit(&Key::Named(NamedKey::Backspace), None, ModifiersState::empty()), Some(EditCmd::Backspace));
    }
}
