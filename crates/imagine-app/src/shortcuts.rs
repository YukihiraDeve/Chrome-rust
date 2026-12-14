//! Mapping pur des touches vers des commandes (testable sans fenêtre).

use winit::event::KeyEvent;
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

/// Le raccourci doit aussi remonter quand le clavier est capté par une WebView.
pub const WEBVIEW_PIP_SHORTCUT: &str = r"
(() => {
    if (window.__imaginePipShortcutInstalled) return;
    window.__imaginePipShortcutInstalled = true;
    window.addEventListener('keydown', event => {
        if (!event.altKey || event.ctrlKey || event.metaKey || event.shiftKey
            || (event.code !== 'KeyP' && event.key.toLowerCase() !== 'p')) return;
        const target = (event.composedPath && event.composedPath()[0]) || event.target;
        if (target && (target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName))) return;
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) {
            window.ipc.postMessage(JSON.stringify({type: 'shortcut', key: 'p', alt: true}));
        }
    }, true);
})();
";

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
    NewWindow,
    CloseTab,
    Reload,
    Back,
    Forward,
    ToggleLayout,
    ToggleCompactTabsPinned,
    ToggleSplitPopover,
    CycleSplitPane(isize),
    ToggleReader,
    TogglePip,
    OpenMemory,
    ToggleBookmark,
    OpenHistory,
    OpenBookmarksManager,
    NewPrivateWindow,
    ToggleBookmarksBar,
    BookmarkAllTabs,
    PrintPage,
    SavePage,
    TakeScreenshot,
    ToggleDevTools,
    ViewPageSource,
    ReportIssue,
    ClearBrowsingData,
    DismissPopups,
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
    /// Hiberne tous les onglets inactifs non protégés (`Cmd/Ctrl + Shift + K`).
    HibernateAllBackground,
    Quit,
}

/// Décode un code de contrôle ASCII (`\u{01}`..=`\u{1A}`, envoyé par certains systèmes quand Ctrl est
/// enfoncé) vers la lettre minuscule correspondante.
pub fn ascii_ctrl_to_char(s: &str) -> Option<char> {
    let mut it = s.chars();
    let c = it.next()?;
    if it.next().is_some() {
        return None;
    }
    let b = u8::try_from(u32::from(c)).ok()?;
    (0x01..=0x1A).contains(&b).then(|| char::from(b - 1 + b'a'))
}

fn letter_of_code(code: KeyCode) -> Option<char> {
    Some(match code {
        KeyCode::KeyA => 'a',
        KeyCode::KeyB => 'b',
        KeyCode::KeyC => 'c',
        KeyCode::KeyD => 'd',
        KeyCode::KeyE => 'e',
        KeyCode::KeyF => 'f',
        KeyCode::KeyG => 'g',
        KeyCode::KeyH => 'h',
        KeyCode::KeyI => 'i',
        KeyCode::KeyJ => 'j',
        KeyCode::KeyK => 'k',
        KeyCode::KeyL => 'l',
        KeyCode::KeyM => 'm',
        KeyCode::KeyN => 'n',
        KeyCode::KeyO => 'o',
        KeyCode::KeyP => 'p',
        KeyCode::KeyQ => 'q',
        KeyCode::KeyR => 'r',
        KeyCode::KeyS => 's',
        KeyCode::KeyT => 't',
        KeyCode::KeyU => 'u',
        KeyCode::KeyV => 'v',
        KeyCode::KeyW => 'w',
        KeyCode::KeyX => 'x',
        KeyCode::KeyY => 'y',
        KeyCode::KeyZ => 'z',
        _ => return None,
    })
}

/// Clé logique normalisée : quand Ctrl/Cmd est pressé, décode les codes de contrôle ASCII et se
/// rabat sur la touche physique si la clé logique n'est pas une lettre/chiffre latin.
pub fn normalize_key(logical: &Key, physical: PhysicalKey, mods: ModifiersState) -> Key {
    if !(mods.control_key() || mods.super_key()) {
        return logical.clone();
    }
    if let Key::Character(s) = logical {
        if let Some(c) = ascii_ctrl_to_char(s) {
            return Key::Character(c.to_string().into());
        }
        if s.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c.is_ascii_punctuation())
        {
            return logical.clone();
        }
    }
    if matches!(
        logical,
        Key::Character(_) | Key::Unidentified(_) | Key::Dead(_)
    ) {
        if let PhysicalKey::Code(code) = physical {
            if let Some(c) = letter_of_code(code) {
                return Key::Character(c.to_string().into());
            }
        }
    }
    logical.clone()
}

pub fn map_shortcut_event(event: &KeyEvent, mods: ModifiersState) -> Option<ShortcutCmd> {
    if mods == ModifiersState::ALT {
        return map_shortcut(&event.key_without_modifiers(), mods);
    }
    if mods == ModifiersState::ALT | ModifiersState::SHIFT
        && event.physical_key == PhysicalKey::Code(KeyCode::KeyI)
    {
        return Some(ShortcutCmd::ReportIssue);
    }
    map_shortcut(
        &normalize_key(&event.logical_key, event.physical_key, mods),
        mods,
    )
}

pub fn map_edit_event(event: &KeyEvent, mods: ModifiersState) -> Option<EditCmd> {
    let key = normalize_key(&event.logical_key, event.physical_key, mods);
    map_edit(&key, event.text.as_deref(), mods)
}

pub fn map_shortcut(key: &Key, mods: ModifiersState) -> Option<ShortcutCmd> {
    map_shortcut_for(key, mods, primary_modifier())
}

pub fn map_shortcut_for(
    key: &Key,
    mods: ModifiersState,
    primary: ModifiersState,
) -> Option<ShortcutCmd> {
    if matches!(key, Key::Named(NamedKey::Escape)) {
        return Some(ShortcutCmd::Escape);
    }
    let shift = mods.shift_key();
    let super_primary = primary == ModifiersState::SUPER;
    // Ctrl+Tab / Ctrl+Shift+Tab (macOS et Windows).
    if matches!(key, Key::Named(NamedKey::Tab))
        && mods.control_key()
        && !mods.super_key()
        && !mods.alt_key()
    {
        return Some(if shift {
            ShortcutCmd::PrevTab
        } else {
            ShortcutCmd::NextTab
        });
    }
    if matches!(key, Key::Named(NamedKey::F5)) {
        return Some(ShortcutCmd::Reload);
    }
    if matches!(key, Key::Named(NamedKey::F6)) {
        return Some(ShortcutCmd::OpenOmnibox);
    }
    if matches!(key, Key::Named(NamedKey::F12)) {
        return Some(ShortcutCmd::ToggleDevTools);
    }
    // Ctrl+F accepté aussi sur macOS.
    if let Key::Character(c) = key {
        if mods.control_key()
            && !mods.super_key()
            && !mods.alt_key()
            && !shift
            && c.eq_ignore_ascii_case("f")
        {
            return Some(ShortcutCmd::FindInPage);
        }
    }
    if mods == primary | ModifiersState::ALT {
        match key {
            Key::Character(c) if c.eq_ignore_ascii_case("d") => {
                return Some(ShortcutCmd::ToggleSplitPopover)
            }
            Key::Named(NamedKey::ArrowRight) => return Some(ShortcutCmd::CycleSplitPane(1)),
            Key::Named(NamedKey::ArrowLeft) => return Some(ShortcutCmd::CycleSplitPane(-1)),
            _ => {}
        }
    }
    if super_primary && mods.contains(primary) && mods.alt_key() {
        match key {
            Key::Character(c) if !shift => match c.to_ascii_lowercase().as_str() {
                "b" => return Some(ShortcutCmd::OpenBookmarksManager),
                "i" | "j" | "c" => return Some(ShortcutCmd::ToggleDevTools),
                "u" => return Some(ShortcutCmd::ViewPageSource),
                _ => {}
            },
            Key::Named(NamedKey::ArrowRight) => return Some(ShortcutCmd::NextTab),
            Key::Named(NamedKey::ArrowLeft) => return Some(ShortcutCmd::PrevTab),
            _ => {}
        }
    }
    if mods.alt_key()
        && shift
        && !(mods.control_key() || mods.super_key())
        && matches!(key, Key::Character(c) if c.eq_ignore_ascii_case("i"))
    {
        return Some(ShortcutCmd::ReportIssue);
    }
    if mods.alt_key() && !mods.contains(primary) {
        return match key {
            Key::Character(c) if mods == ModifiersState::ALT && c.eq_ignore_ascii_case("p") => {
                Some(ShortcutCmd::TogglePip)
            }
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
        // Préserve les autres combinaisons Ctrl+Alt sous Windows.
        return None;
    }
    if shift && matches!(key, Key::Named(NamedKey::Backspace | NamedKey::Delete)) {
        return Some(ShortcutCmd::ClearBrowsingData);
    }
    let Key::Character(s) = key else {
        return None;
    };
    let c = s.to_lowercase();
    match (c.as_str(), shift) {
        ("l" | "k", false) => Some(ShortcutCmd::OpenOmnibox),
        ("k", true) => Some(ShortcutCmd::HibernateAllBackground),
        ("t", false) => Some(ShortcutCmd::NewTab),
        ("n", false) => Some(ShortcutCmd::NewWindow),
        ("n", true) => Some(ShortcutCmd::NewPrivateWindow),
        ("t", true) => Some(ShortcutCmd::ReopenClosedTab),
        ("g", false) => Some(ShortcutCmd::FindNext),
        ("g", true) => Some(ShortcutCmd::FindPrev),
        (",", false) => Some(ShortcutCmd::OpenSettings),
        ("p", false) => Some(ShortcutCmd::PrintPage),
        ("p", true) => Some(ShortcutCmd::OpenPasswords),
        ("s", false) => Some(ShortcutCmd::SavePage),
        ("s", true) if super_primary => Some(ShortcutCmd::TakeScreenshot),
        ("i" | "j" | "c", true) if !super_primary => Some(ShortcutCmd::ToggleDevTools),
        ("u", false) if !super_primary => Some(ShortcutCmd::ViewPageSource),
        ("q", false) if super_primary => Some(ShortcutCmd::Quit),
        ("9", false) => Some(ShortcutCmd::LastTab),
        ("w", false) => Some(ShortcutCmd::CloseTab),
        ("r", false) => Some(ShortcutCmd::Reload),
        ("r", true) => Some(ShortcutCmd::ToggleReader),
        ("[", false) => Some(ShortcutCmd::Back),
        ("]", false) => Some(ShortcutCmd::Forward),
        ("b", false) | ("s", true) => Some(ShortcutCmd::ToggleLayout),
        ("e", true) => Some(ShortcutCmd::ToggleCompactTabsPinned),
        ("m", true) => Some(ShortcutCmd::OpenMemory),
        ("d", false) => Some(ShortcutCmd::ToggleBookmark),
        ("y", false) => Some(ShortcutCmd::OpenHistory),
        ("h", false) if primary == ModifiersState::CONTROL => Some(ShortcutCmd::OpenHistory),
        ("b", true) => Some(ShortcutCmd::ToggleBookmarksBar),
        ("d", true) => Some(ShortcutCmd::BookmarkAllTabs),
        ("o", true) if !super_primary => Some(ShortcutCmd::OpenBookmarksManager),
        ("j", true) if super_primary => Some(ShortcutCmd::OpenDownloads),
        ("j", false) if !super_primary => Some(ShortcutCmd::OpenDownloads),
        ("f", false) => Some(ShortcutCmd::FindInPage),
        ("+" | "=", _) => Some(ShortcutCmd::ZoomIn),
        ("-", _) => Some(ShortcutCmd::ZoomOut),
        ("0", false) => Some(ShortcutCmd::ZoomReset),
        (d, false) if d.len() == 1 => {
            let n = d.chars().next()?.to_digit(10)?;
            (1..=8)
                .contains(&n)
                .then(|| ShortcutCmd::ActivateTab(n as usize - 1))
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
pub fn map_webview_shortcut(
    key: &str,
    meta: bool,
    ctrl: bool,
    shift: bool,
    alt: bool,
) -> Option<ShortcutCmd> {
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
        "DismissPopups" if !(meta || ctrl || shift || alt) => {
            return Some(ShortcutCmd::DismissPopups)
        }
        "Backspace" => Key::Named(NamedKey::Backspace),
        "Delete" => Key::Named(NamedKey::Delete),
        "Escape" => Key::Named(NamedKey::Escape),
        "Tab" => Key::Named(NamedKey::Tab),
        "ArrowLeft" => Key::Named(NamedKey::ArrowLeft),
        "ArrowRight" => Key::Named(NamedKey::ArrowRight),
        "F5" => Key::Named(NamedKey::F5),
        "F6" => Key::Named(NamedKey::F6),
        "F12" => Key::Named(NamedKey::F12),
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
        let word = if cfg!(target_os = "macos") {
            mods.alt_key()
        } else {
            mods.control_key()
        };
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
    if (mods.control_key() || mods.super_key()) && !mods.alt_key() && !mods.shift_key() {
        if let Key::Character(c) = key {
            let ch = ascii_ctrl_to_char(c).or_else(|| {
                let mut it = c.chars();
                let first = it.next()?;
                it.next().is_none().then(|| first.to_ascii_lowercase())
            });
            match ch {
                Some('v') => return Some(EditCmd::Paste),
                Some('c') => return Some(EditCmd::Copy),
                Some('a') => return Some(EditCmd::SelectAll),
                Some('x') => return Some(EditCmd::Cut),
                _ => {}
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

    #[test]
    fn new_window_on_macos_and_windows() {
        for primary in [ModifiersState::SUPER, ModifiersState::CONTROL] {
            assert_eq!(
                map_shortcut_for(&ch("n"), primary, primary),
                Some(ShortcutCmd::NewWindow)
            );
            assert_eq!(
                map_shortcut_for(&ch("n"), primary | ModifiersState::SHIFT, primary),
                Some(ShortcutCmd::NewPrivateWindow)
            );
            assert_eq!(
                map_shortcut_for(&ch("n"), primary | ModifiersState::ALT, primary),
                None
            );
        }
    }

    #[test]
    fn new_window_from_webview() {
        let primary = primary_modifier();
        let (meta, ctrl) = (primary.super_key(), primary.control_key());
        assert_eq!(
            map_webview_shortcut("n", meta, ctrl, false, false),
            Some(ShortcutCmd::NewWindow)
        );
        assert_eq!(
            map_webview_shortcut("n", meta, ctrl, true, false),
            Some(ShortcutCmd::NewPrivateWindow)
        );
        assert_eq!(map_webview_shortcut("n", meta, ctrl, false, true), None);
    }

    const CMD: ModifiersState = ModifiersState::SUPER;
    const CTRL: ModifiersState = ModifiersState::CONTROL;

    #[test]
    fn omnibox_and_tabs() {
        assert_eq!(
            map_shortcut_for(&ch("l"), CMD, CMD),
            Some(ShortcutCmd::OpenOmnibox)
        );
        assert_eq!(
            map_shortcut_for(&ch("k"), CMD, CMD),
            Some(ShortcutCmd::OpenOmnibox)
        );
        assert_eq!(
            map_shortcut_for(&ch("t"), CMD, CMD),
            Some(ShortcutCmd::NewTab)
        );
        assert_eq!(
            map_shortcut_for(&ch("w"), CMD, CMD),
            Some(ShortcutCmd::CloseTab)
        );
        assert_eq!(
            map_shortcut_for(&ch("r"), CMD, CMD),
            Some(ShortcutCmd::Reload)
        );
    }

    #[test]
    fn primary_modifier_is_required() {
        assert_eq!(map_shortcut_for(&ch("l"), CTRL, CMD), None);
        assert_eq!(
            map_shortcut_for(&ch("l"), ModifiersState::empty(), CTRL),
            None
        );
        assert_eq!(
            map_shortcut_for(&ch("l"), CTRL, CTRL),
            Some(ShortcutCmd::OpenOmnibox)
        );
    }

    #[test]
    fn shift_variants_and_layout() {
        let cs = CMD | ModifiersState::SHIFT;
        assert_eq!(
            map_shortcut_for(&ch("R"), cs, CMD),
            Some(ShortcutCmd::ToggleReader)
        );
        assert_eq!(
            map_shortcut_for(&ch("M"), cs, CMD),
            Some(ShortcutCmd::OpenMemory)
        );
        assert_eq!(
            map_shortcut_for(&ch("S"), cs, CMD),
            Some(ShortcutCmd::TakeScreenshot)
        );
        assert_eq!(
            map_shortcut_for(&ch("b"), CMD, CMD),
            Some(ShortcutCmd::ToggleLayout)
        );
    }

    #[test]
    fn history_navigation() {
        assert_eq!(
            map_shortcut_for(&ch("["), CMD, CMD),
            Some(ShortcutCmd::Back)
        );
        assert_eq!(
            map_shortcut_for(&ch("]"), CMD, CMD),
            Some(ShortcutCmd::Forward)
        );
        let alt = ModifiersState::ALT;
        assert_eq!(
            map_shortcut_for(&Key::Named(NamedKey::ArrowLeft), alt, CMD),
            Some(ShortcutCmd::Back)
        );
        assert_eq!(
            map_shortcut_for(&Key::Named(NamedKey::ArrowRight), alt, CMD),
            Some(ShortcutCmd::Forward)
        );
    }

    #[test]
    fn digits_and_escape() {
        assert_eq!(
            map_shortcut_for(&ch("1"), CMD, CMD),
            Some(ShortcutCmd::ActivateTab(0))
        );
        assert_eq!(
            map_shortcut_for(&ch("8"), CMD, CMD),
            Some(ShortcutCmd::ActivateTab(7))
        );
        assert_eq!(
            map_shortcut_for(&ch("9"), CMD, CMD),
            Some(ShortcutCmd::LastTab)
        );
        assert_eq!(
            map_shortcut_for(&ch("0"), CMD, CMD),
            Some(ShortcutCmd::ZoomReset)
        );
        assert_eq!(
            map_shortcut_for(&Key::Named(NamedKey::Escape), ModifiersState::empty(), CMD),
            Some(ShortcutCmd::Escape)
        );
    }

    #[test]
    fn edit_keys() {
        let none = ModifiersState::empty();
        assert_eq!(
            map_edit(&Key::Named(NamedKey::Enter), None, none),
            Some(EditCmd::Submit)
        );
        assert_eq!(
            map_edit(&Key::Named(NamedKey::Tab), None, none),
            Some(EditCmd::Complete)
        );
        assert_eq!(
            map_edit(&ch("a"), Some("a"), none),
            Some(EditCmd::Insert("a".into()))
        );
        assert_eq!(
            map_edit(&Key::Named(NamedKey::Space), Some(" "), none),
            Some(EditCmd::Insert(" ".into()))
        );
        assert_eq!(map_edit(&ch("z"), Some("z"), CMD), None);
        assert_eq!(
            map_edit(&ch("v"), Some("v"), primary_modifier()),
            Some(EditCmd::Paste)
        );
        assert_eq!(
            map_edit(&ch("V"), Some("V"), primary_modifier()),
            Some(EditCmd::Paste)
        );
        assert_eq!(
            map_edit(&ch("v"), Some("v"), ModifiersState::empty()),
            Some(EditCmd::Insert("v".into()))
        );
        assert_eq!(map_edit(&ch("a"), Some("\u{1}"), none), None);
        assert_eq!(map_edit(&Key::Named(NamedKey::Shift), None, none), None);
    }

    #[test]
    fn daily_feature_shortcuts() {
        let cs = CMD | ModifiersState::SHIFT;
        assert_eq!(
            map_shortcut_for(&ch("d"), CMD, CMD),
            Some(ShortcutCmd::ToggleBookmark)
        );
        assert_eq!(
            map_shortcut_for(&ch("y"), CMD, CMD),
            Some(ShortcutCmd::OpenHistory)
        );
        assert_eq!(
            map_shortcut_for(&ch("h"), CTRL, CTRL),
            Some(ShortcutCmd::OpenHistory)
        );
        assert_eq!(
            map_shortcut_for(&ch("y"), CTRL, CTRL),
            Some(ShortcutCmd::OpenHistory)
        );
        assert_eq!(map_shortcut_for(&ch("h"), CMD, CMD), None);
        assert_eq!(
            map_shortcut_for(&ch("B"), cs, CMD),
            Some(ShortcutCmd::ToggleBookmarksBar)
        );
        assert_eq!(
            map_shortcut_for(&ch("J"), cs, CMD),
            Some(ShortcutCmd::OpenDownloads)
        );
        assert_eq!(
            map_shortcut_for(&ch("j"), CTRL, CTRL),
            Some(ShortcutCmd::OpenDownloads)
        );
        assert_eq!(
            map_shortcut_for(&ch("f"), CMD, CMD),
            Some(ShortcutCmd::FindInPage)
        );
        assert_eq!(
            map_shortcut_for(&ch("f"), CTRL, CTRL),
            Some(ShortcutCmd::FindInPage)
        );
    }

    #[test]
    fn zoom_shortcuts() {
        assert_eq!(
            map_shortcut_for(&ch("+"), CMD | ModifiersState::SHIFT, CMD),
            Some(ShortcutCmd::ZoomIn)
        );
        assert_eq!(
            map_shortcut_for(&ch("="), CMD, CMD),
            Some(ShortcutCmd::ZoomIn)
        );
        assert_eq!(
            map_shortcut_for(&ch("-"), CTRL, CTRL),
            Some(ShortcutCmd::ZoomOut)
        );
        assert_eq!(
            map_shortcut_for(&ch("0"), CTRL, CTRL),
            Some(ShortcutCmd::ZoomReset)
        );
    }

    #[test]
    fn copy_and_shift_submit() {
        assert_eq!(
            map_edit(&ch("c"), Some("c"), primary_modifier()),
            Some(EditCmd::Copy)
        );
        assert_eq!(
            map_edit(&ch("c"), Some("c"), ModifiersState::empty()),
            Some(EditCmd::Insert("c".into()))
        );
        assert_eq!(
            map_edit(&Key::Named(NamedKey::Enter), None, ModifiersState::SHIFT),
            Some(EditCmd::ShiftSubmit)
        );
        assert_eq!(
            map_edit(&Key::Named(NamedKey::Enter), None, ModifiersState::empty()),
            Some(EditCmd::Submit)
        );
    }

    #[test]
    fn new_shortcuts() {
        let cs = CMD | ModifiersState::SHIFT;
        let tab = Key::Named(NamedKey::Tab);
        assert_eq!(
            map_shortcut_for(&ch("T"), cs, CMD),
            Some(ShortcutCmd::ReopenClosedTab)
        );
        assert_eq!(
            map_shortcut_for(&ch("g"), CMD, CMD),
            Some(ShortcutCmd::FindNext)
        );
        assert_eq!(
            map_shortcut_for(&ch("G"), cs, CMD),
            Some(ShortcutCmd::FindPrev)
        );
        assert_eq!(
            map_shortcut_for(&ch(","), CMD, CMD),
            Some(ShortcutCmd::OpenSettings)
        );
        assert_eq!(
            map_shortcut_for(&ch("P"), cs, CMD),
            Some(ShortcutCmd::OpenPasswords)
        );
        assert_eq!(
            map_shortcut_for(&ch("q"), CMD, CMD),
            Some(ShortcutCmd::Quit)
        );
        assert_eq!(map_shortcut_for(&ch("q"), CTRL, CTRL), None);
        assert_eq!(
            map_shortcut_for(&Key::Named(NamedKey::F5), ModifiersState::empty(), CMD),
            Some(ShortcutCmd::Reload)
        );
        assert_eq!(
            map_shortcut_for(&Key::Named(NamedKey::F6), ModifiersState::empty(), CTRL),
            Some(ShortcutCmd::OpenOmnibox)
        );
        assert_eq!(
            map_shortcut_for(&tab, CTRL, CMD),
            Some(ShortcutCmd::NextTab)
        );
        assert_eq!(
            map_shortcut_for(&tab, CTRL | ModifiersState::SHIFT, CTRL),
            Some(ShortcutCmd::PrevTab)
        );
        assert_eq!(
            map_shortcut_for(&ch("f"), CTRL, CMD),
            Some(ShortcutCmd::FindInPage)
        );
        let ca = CMD | ModifiersState::ALT;
        assert_eq!(
            map_shortcut_for(&Key::Named(NamedKey::ArrowRight), ca, CMD),
            Some(ShortcutCmd::CycleSplitPane(1))
        );
        assert_eq!(
            map_shortcut_for(&Key::Named(NamedKey::ArrowLeft), ca, CMD),
            Some(ShortcutCmd::CycleSplitPane(-1))
        );
        assert_eq!(
            map_shortcut_for(&Key::Named(NamedKey::ArrowLeft), CMD, CMD),
            Some(ShortcutCmd::Back)
        );
        assert_eq!(
            map_shortcut_for(&Key::Named(NamedKey::ArrowRight), CMD, CMD),
            Some(ShortcutCmd::Forward)
        );
    }

    #[test]
    fn split_shortcuts_match_native_and_webview_on_both_platforms() {
        for primary in [CMD, CTRL] {
            let meta = primary == CMD;
            let mods = primary | ModifiersState::ALT;
            for (native, web, cmd) in [
                (ch("d"), "d", ShortcutCmd::ToggleSplitPopover),
                (
                    Key::Named(NamedKey::ArrowRight),
                    "ArrowRight",
                    ShortcutCmd::CycleSplitPane(1),
                ),
                (
                    Key::Named(NamedKey::ArrowLeft),
                    "ArrowLeft",
                    ShortcutCmd::CycleSplitPane(-1),
                ),
            ] {
                assert_eq!(map_shortcut_for(&native, mods, primary), Some(cmd.clone()));
                assert_eq!(
                    map_webview_shortcut_for(web, meta, !meta, false, true, primary),
                    Some(cmd)
                );
            }
            assert_eq!(
                map_shortcut_for(&ch("d"), primary, primary),
                Some(ShortcutCmd::ToggleBookmark)
            );
            assert_eq!(
                map_shortcut_for(&ch("d"), mods | ModifiersState::SHIFT, primary),
                None
            );
        }
    }

    #[test]
    fn webview_shortcuts() {
        assert_eq!(
            map_webview_shortcut_for("t", true, false, false, false, CMD),
            Some(ShortcutCmd::NewTab)
        );
        assert_eq!(
            map_webview_shortcut_for("T", true, false, true, false, CMD),
            Some(ShortcutCmd::ReopenClosedTab)
        );
        assert_eq!(
            map_webview_shortcut_for("Tab", false, true, false, false, CTRL),
            Some(ShortcutCmd::NextTab)
        );
        assert_eq!(
            map_webview_shortcut_for("Tab", false, true, true, false, CTRL),
            Some(ShortcutCmd::PrevTab)
        );
        assert_eq!(
            map_webview_shortcut_for("F5", false, false, false, false, CMD),
            Some(ShortcutCmd::Reload)
        );
        assert_eq!(
            map_webview_shortcut_for("F6", false, false, false, false, CMD),
            Some(ShortcutCmd::OpenOmnibox)
        );
        assert_eq!(
            map_webview_shortcut_for("Escape", false, false, false, false, CMD),
            Some(ShortcutCmd::Escape)
        );
        assert_eq!(
            map_webview_shortcut_for("ArrowLeft", false, false, false, true, CMD),
            Some(ShortcutCmd::Back)
        );
        assert_eq!(
            map_webview_shortcut_for("f", false, true, false, false, CMD),
            Some(ShortcutCmd::FindInPage)
        );
        assert_eq!(
            map_webview_shortcut_for("a", false, false, false, false, CMD),
            None
        );
        assert_eq!(
            map_webview_shortcut_for("Enter", true, false, false, false, CMD),
            None
        );
    }

    #[test]
    fn new_browser_shortcuts_match_native_and_webview() {
        for primary in [CMD, CTRL] {
            for (key, shift, action) in [
                ("n", true, ShortcutCmd::NewPrivateWindow),
                ("b", true, ShortcutCmd::ToggleBookmarksBar),
                ("d", true, ShortcutCmd::BookmarkAllTabs),
                ("p", false, ShortcutCmd::PrintPage),
                ("p", true, ShortcutCmd::OpenPasswords),
                ("s", false, ShortcutCmd::SavePage),
            ] {
                let mods = if shift {
                    primary | ModifiersState::SHIFT
                } else {
                    primary
                };
                assert_eq!(
                    map_shortcut_for(&ch(key), mods, primary),
                    Some(action.clone())
                );
                assert_eq!(
                    map_webview_shortcut_for(
                        key,
                        primary == CMD,
                        primary == CTRL,
                        shift,
                        false,
                        primary
                    ),
                    Some(action)
                );
            }
            for (name, key) in [
                ("Backspace", NamedKey::Backspace),
                ("Delete", NamedKey::Delete),
            ] {
                assert_eq!(
                    map_shortcut_for(&Key::Named(key), primary | ModifiersState::SHIFT, primary),
                    Some(ShortcutCmd::ClearBrowsingData)
                );
                assert_eq!(
                    map_webview_shortcut_for(
                        name,
                        primary == CMD,
                        primary == CTRL,
                        true,
                        false,
                        primary
                    ),
                    Some(ShortcutCmd::ClearBrowsingData)
                );
                assert_eq!(map_shortcut_for(&Key::Named(key), primary, primary), None);
            }
        }
        let cmd_alt = CMD | ModifiersState::ALT;
        let ctrl_shift = CTRL | ModifiersState::SHIFT;
        for (key, action) in [
            ("b", ShortcutCmd::OpenBookmarksManager),
            ("i", ShortcutCmd::ToggleDevTools),
            ("u", ShortcutCmd::ViewPageSource),
        ] {
            assert_eq!(
                map_shortcut_for(&ch(key), cmd_alt, CMD),
                Some(action.clone())
            );
            assert_eq!(
                map_webview_shortcut_for(key, true, false, false, true, CMD),
                Some(action)
            );
        }
        assert_eq!(
            map_shortcut_for(&ch("o"), ctrl_shift, CTRL),
            Some(ShortcutCmd::OpenBookmarksManager)
        );
        assert_eq!(
            map_webview_shortcut_for("o", false, true, true, false, CTRL),
            Some(ShortcutCmd::OpenBookmarksManager)
        );
        assert_eq!(
            map_shortcut_for(&ch("o"), CMD | ModifiersState::SHIFT, CMD),
            None
        );
        assert_eq!(
            map_shortcut_for(&ch("b"), CTRL | ModifiersState::ALT, CTRL),
            None
        );
    }

    #[test]
    fn devtools_shortcuts_match_native_and_webview() {
        let expected = Some(ShortcutCmd::ToggleDevTools);
        for primary in [CMD, CTRL] {
            assert_eq!(
                map_shortcut_for(&Key::Named(NamedKey::F12), ModifiersState::empty(), primary),
                expected
            );
        }
        assert_eq!(
            map_webview_shortcut("F12", false, false, false, false),
            expected
        );
        for key in ["i", "j", "c"] {
            assert_eq!(
                map_shortcut_for(&ch(key), CTRL | ModifiersState::SHIFT, CTRL),
                expected
            );
            assert_eq!(
                map_shortcut_for(&ch(key), CMD | ModifiersState::ALT, CMD),
                expected
            );
            assert_eq!(
                map_webview_shortcut_for(key, false, true, true, false, CTRL),
                expected
            );
            assert_eq!(
                map_webview_shortcut_for(key, true, false, false, true, CMD),
                expected
            );
        }
    }

    #[test]
    fn edit_select_all_cut_word() {
        let p = primary_modifier();
        assert_eq!(map_edit(&ch("a"), Some("a"), p), Some(EditCmd::SelectAll));
        assert_eq!(map_edit(&ch("x"), Some("x"), p), Some(EditCmd::Cut));
        let m = if cfg!(target_os = "macos") {
            ModifiersState::ALT
        } else {
            ModifiersState::CONTROL
        };
        assert_eq!(
            map_edit(&Key::Named(NamedKey::Backspace), None, m),
            Some(EditCmd::DeleteWordBackward)
        );
        assert_eq!(
            map_edit(
                &Key::Named(NamedKey::Backspace),
                None,
                ModifiersState::empty()
            ),
            Some(EditCmd::Backspace)
        );
    }

    #[test]
    fn ascii_control_codes_and_ctrl_on_mac() {
        assert_eq!(ascii_ctrl_to_char("\u{1}"), Some('a'));
        assert_eq!(ascii_ctrl_to_char("\u{3}"), Some('c'));
        assert_eq!(ascii_ctrl_to_char("\u{6}"), Some('f'));
        assert_eq!(ascii_ctrl_to_char("\u{16}"), Some('v'));
        assert_eq!(ascii_ctrl_to_char("\u{18}"), Some('x'));
        assert_eq!(ascii_ctrl_to_char("a"), None);
        assert_eq!(ascii_ctrl_to_char("\u{1b}"), None);
        for m in [CTRL, CMD] {
            assert_eq!(
                map_edit(&ch("\u{3}"), Some("\u{3}"), m),
                Some(EditCmd::Copy)
            );
            assert_eq!(
                map_edit(&ch("\u{16}"), Some("\u{16}"), m),
                Some(EditCmd::Paste)
            );
            assert_eq!(map_edit(&ch("\u{18}"), None, m), Some(EditCmd::Cut));
            assert_eq!(map_edit(&ch("\u{1}"), None, m), Some(EditCmd::SelectAll));
            assert_eq!(map_edit(&ch("c"), Some("c"), m), Some(EditCmd::Copy));
            assert_eq!(map_edit(&ch("V"), Some("V"), m), Some(EditCmd::Paste));
        }
        // AltGr (Ctrl+Alt) reste du texte, pas une commande.
        assert_eq!(
            map_edit(&ch("c"), Some("c"), CTRL | ModifiersState::ALT),
            None
        );
        // Ctrl+F décodé (Windows) et via Ctrl avec primary = SUPER (macOS).
        let k = normalize_key(&ch("\u{6}"), PhysicalKey::Code(KeyCode::KeyF), CTRL);
        assert_eq!(
            map_shortcut_for(&k, CTRL, CMD),
            Some(ShortcutCmd::FindInPage)
        );
        assert_eq!(
            map_shortcut_for(&k, CTRL, CTRL),
            Some(ShortcutCmd::FindInPage)
        );
        // Touche physique quand la clé logique n'est pas latine.
        let k = normalize_key(&ch("с"), PhysicalKey::Code(KeyCode::KeyC), CTRL);
        assert_eq!(map_edit(&k, None, CTRL), Some(EditCmd::Copy));
        // Sans Ctrl/Cmd, aucune normalisation.
        assert_eq!(
            normalize_key(
                &ch("\u{3}"),
                PhysicalKey::Code(KeyCode::KeyC),
                ModifiersState::empty()
            ),
            ch("\u{3}")
        );
    }

    #[test]
    fn hibernate_all_shortcut() {
        assert_eq!(
            map_shortcut_for(&ch("K"), CMD | ModifiersState::SHIFT, CMD),
            Some(ShortcutCmd::HibernateAllBackground)
        );
        assert_eq!(
            map_shortcut_for(&ch("K"), CTRL | ModifiersState::SHIFT, CTRL),
            Some(ShortcutCmd::HibernateAllBackground)
        );
        let k = normalize_key(
            &ch("\u{b}"),
            PhysicalKey::Code(KeyCode::KeyK),
            CTRL | ModifiersState::SHIFT,
        );
        assert_eq!(
            map_shortcut_for(&k, CTRL | ModifiersState::SHIFT, CTRL),
            Some(ShortcutCmd::HibernateAllBackground)
        );
        assert_eq!(
            map_shortcut_for(&ch("k"), CMD, CMD),
            Some(ShortcutCmd::OpenOmnibox)
        );
    }

    #[test]
    fn pip_shortcut_uses_alt_p_in_chrome_and_webviews() {
        let alt = ModifiersState::ALT;
        for primary in [CMD, CTRL] {
            assert_eq!(
                map_shortcut_for(&ch("p"), alt, primary),
                Some(ShortcutCmd::TogglePip)
            );
            assert_eq!(
                map_webview_shortcut_for("p", false, false, false, true, primary),
                Some(ShortcutCmd::TogglePip)
            );
            for other in [ModifiersState::SHIFT, CMD, CTRL] {
                assert_ne!(
                    map_shortcut_for(&ch("p"), alt | other, primary),
                    Some(ShortcutCmd::TogglePip)
                );
            }
        }
    }

    #[test]
    fn webview_pip_shortcut_checks_the_editable_target_before_capturing() {
        let (guards, _) = WEBVIEW_PIP_SHORTCUT
            .split_once("event.preventDefault()")
            .unwrap();
        assert!(guards.contains("(event.composedPath && event.composedPath()[0]) || event.target"));
        assert!(guards.contains(
            "target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName)"
        ));
    }

    #[test]
    fn compact_tabs_pinned_shortcut_matches_cmd_and_ctrl_shift_e() {
        assert_eq!(
            map_shortcut_for(&ch("E"), CMD | ModifiersState::SHIFT, CMD),
            Some(ShortcutCmd::ToggleCompactTabsPinned)
        );
        assert_eq!(
            map_shortcut_for(&ch("e"), CTRL | ModifiersState::SHIFT, CTRL),
            Some(ShortcutCmd::ToggleCompactTabsPinned)
        );
        assert_eq!(
            map_webview_shortcut_for("E", true, false, true, false, CMD),
            Some(ShortcutCmd::ToggleCompactTabsPinned)
        );
        assert_eq!(
            map_webview_shortcut_for("e", false, true, true, false, CTRL),
            Some(ShortcutCmd::ToggleCompactTabsPinned)
        );
        assert_eq!(map_shortcut_for(&ch("e"), CMD, CMD), None);
    }
}
