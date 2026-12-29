//! Implémentation macOS (libproc, sysctl, AppKit).

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs;
use std::io::ErrorKind;
use std::process::Command;

use imagine_core::{MemoryPressure, ResolvedTheme};
use objc2::ffi;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{rc::Retained, sel, ClassType, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSAutoresizingMaskOptions, NSColor, NSEvent, NSPasteboard, NSPasteboardTypeString, NSScreen,
    NSSpellChecker, NSTitlebarSeparatorStyle, NSToolbar, NSUserInterfaceItemIdentification, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowCollectionBehavior, NSWindowOrderingMode, NSWindowStyleMask,
    NSWindowTitleVisibility, NSWindowToolbarStyle,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSDictionary, NSNumber, NSObject, NSPoint, NSRect, NSSize, NSString,
    NSUserDefaults, NSURL,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

pub fn spellcheck_word(word: &str, max_suggestions: usize) -> Option<Vec<String>> {
    objc2::rc::autoreleasepool(|_| {
        let checker = NSSpellChecker::sharedSpellChecker();
        let text = NSString::from_str(word);
        let available = checker.availableLanguages();
        let french = NSString::from_str("fr");
        let english = NSString::from_str("en");
        // Le paramètre nil suit la langue système. Vérifie aussi le français et l'anglais
        // lorsqu'ils sont disponibles, car un seul mot offre peu de contexte linguistique.
        let mut languages = Vec::new();
        if available.containsObject(&french) {
            languages.push(Some(&*french));
        }
        languages.push(None);
        if available.containsObject(&english) {
            languages.push(Some(&*english));
        }
        let mut errors = Vec::new();
        for language in languages {
            // SAFETY: aucun compteur de mots n'est demandé, le pointeur peut être nul.
            let range = unsafe {
                checker.checkSpellingOfString_startingAt_language_wrap_inSpellDocumentWithTag_wordCount(
                    &text, 0, language, false, 0, std::ptr::null_mut(),
                )
            };
            if range.length == 0 {
                return None;
            }
            errors.push((range, language));
        }

        let units: Vec<_> = word.encode_utf16().collect();
        let mut suggestions = Vec::new();
        for (range, language) in errors {
            let Some(end) = range
                .location
                .checked_add(range.length)
                .filter(|&end| end <= units.len())
            else {
                continue;
            };
            let guesses = checker.guessesForWordRange_inString_language_inSpellDocumentWithTag(
                range, &text, language, 0,
            );
            for guess in guesses.iter().flat_map(|guesses| guesses.iter()) {
                if suggestions.len() == max_suggestions {
                    return Some(suggestions);
                }
                let mut candidate = units[..range.location].to_vec();
                candidate.extend(guess.to_string().encode_utf16());
                candidate.extend_from_slice(&units[end..]);
                if let Ok(candidate) = String::from_utf16(&candidate) {
                    crate::spellcheck::push_suggestion(&mut suggestions, candidate, word);
                }
            }
        }
        Some(suggestions)
    })
}

pub fn global_cursor_position() -> Option<(f64, f64)> {
    let mtm = MainThreadMarker::new()?;
    let point = NSEvent::mouseLocation();
    let screen_height = NSScreen::screens(mtm).firstObject()?.frame().size.height;
    Some((point.x, screen_height - point.y))
}

const RUSAGE_INFO_V4: c_int = 4;

#[repr(C)]
#[derive(Default)]
struct RusageInfoV4 {
    ri_uuid: [u8; 16],
    ri_user_time: u64,
    ri_system_time: u64,
    ri_pkg_idle_wkups: u64,
    ri_interrupt_wkups: u64,
    ri_pageins: u64,
    ri_wired_size: u64,
    ri_resident_size: u64,
    ri_phys_footprint: u64,
    ri_proc_start_abstime: u64,
    ri_proc_exit_abstime: u64,
    ri_child_user_time: u64,
    ri_child_system_time: u64,
    ri_child_pkg_idle_wkups: u64,
    ri_child_interrupt_wkups: u64,
    ri_child_pageins: u64,
    ri_child_elapsed_abstime: u64,
    ri_diskio_bytesread: u64,
    ri_diskio_byteswritten: u64,
    ri_cpu_time_qos_default: u64,
    ri_cpu_time_qos_maintenance: u64,
    ri_cpu_time_qos_background: u64,
    ri_cpu_time_qos_utility: u64,
    ri_cpu_time_qos_legacy: u64,
    ri_cpu_time_qos_user_initiated: u64,
    ri_cpu_time_qos_user_interactive: u64,
    ri_billed_system_time: u64,
    ri_serviced_system_time: u64,
    ri_logical_writes: u64,
    ri_lifetime_max_phys_footprint: u64,
    ri_instructions: u64,
    ri_cycles: u64,
    ri_billed_energy: u64,
    ri_serviced_energy: u64,
    ri_interval_max_phys_footprint: u64,
    ri_runnable_time: u64,
}

extern "C" {
    fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
    fn proc_listallpids(buffer: *mut c_void, buffersize: c_int) -> c_int;
    fn responsibility_get_pid_responsible_for_pid(pid: c_int) -> c_int;
    fn proc_listchildpids(ppid: c_int, buffer: *mut c_void, buffersize: c_int) -> c_int;
}

fn footprint(pid: i32) -> Option<u64> {
    let mut info = RusageInfoV4::default();
    // SAFETY: `info` est une struct #[repr(C)] valide de la taille attendue par RUSAGE_INFO_V4.
    let r =
        unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V4, (&mut info as *mut RusageInfoV4).cast()) };
    (r == 0).then_some(info.ri_phys_footprint)
}

fn child_pids(pid: i32) -> Vec<i32> {
    let mut cap = 256usize;
    loop {
        let mut buf = vec![0i32; cap];
        let bytes = (cap * std::mem::size_of::<i32>()) as c_int;
        // SAFETY: le buffer est valide pour `bytes` octets.
        let n = unsafe { proc_listchildpids(pid, buf.as_mut_ptr().cast(), bytes) };
        if n <= 0 {
            return Vec::new();
        }
        // Le buffer est initialisé à zéro : on ne retient que les PIDs positifs écrits,
        // sans dépendre de l'unité (octets/éléments) de la valeur de retour.
        buf.retain(|p| *p > 0);
        if buf.len() >= cap && cap < 65_536 {
            cap *= 4;
            continue;
        }
        return buf;
    }
}

fn collect_descendants(pid: i32, out: &mut Vec<i32>, depth: u32) {
    if depth > 8 {
        return;
    }
    for c in child_pids(pid) {
        if !out.contains(&c) {
            out.push(c);
            collect_descendants(c, out, depth + 1);
        }
    }
}

/// Tous les PIDs du système (vide en cas d'échec).
fn all_pids() -> Vec<i32> {
    // SAFETY: buffer nul → renvoie le nombre d'octets nécessaires.
    let need = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    if need <= 0 {
        return Vec::new();
    }
    // Marge : des processus peuvent apparaître entre les deux appels.
    let cap = need as usize / std::mem::size_of::<i32>() + 64;
    let mut buf = vec![0i32; cap];
    let bytes = (cap * std::mem::size_of::<i32>()) as c_int;
    // SAFETY: le buffer est valide pour `bytes` octets.
    let n = unsafe { proc_listallpids(buf.as_mut_ptr().cast(), bytes) };
    if n <= 0 {
        return Vec::new();
    }
    buf.retain(|p| *p > 0);
    buf
}

pub fn sample() -> (u64, u64, usize, &'static str) {
    let me = std::process::id() as i32;
    let app = footprint(me).unwrap_or(0);
    let mut kids = Vec::new();
    collect_descendants(me, &mut kids, 0);
    let mut set: std::collections::HashSet<i32> = kids.into_iter().collect();
    // Processus XPC WebKit (WebContent, Networking, GPU) dont nous sommes responsables.
    for pid in all_pids() {
        if pid != me
            && !set.contains(&pid)
            // SAFETY: appel libSystem sans pré-condition sur le pointeur.
            && unsafe { responsibility_get_pid_responsible_for_pid(pid) } == me
        {
            set.insert(pid);
        }
    }
    set.remove(&me);
    let mut total = 0u64;
    let mut count = 0usize;
    for pid in set {
        if let Some(f) = footprint(pid) {
            total = total.saturating_add(f);
            count += 1;
        }
    }
    (app, total, count, "phys_footprint")
}

pub fn pressure() -> MemoryPressure {
    let Ok(name) = CString::new("kern.memorystatus_vm_pressure_level") else {
        return MemoryPressure::Normal;
    };
    let mut level: c_int = 0;
    let mut size = std::mem::size_of::<c_int>();
    // SAFETY: pointeurs valides vers un c_int et sa taille.
    let r = unsafe {
        libc::sysctlbyname(
            name.as_ptr() as *const c_char,
            (&mut level as *mut c_int).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if r != 0 {
        return MemoryPressure::Normal;
    }
    match level {
        2 => MemoryPressure::Warning,
        l if l >= 4 => MemoryPressure::Critical,
        _ => MemoryPressure::Normal,
    }
}

pub fn detect_theme() -> ResolvedTheme {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str("AppleInterfaceStyle");
    match defaults.stringForKey(&key) {
        Some(s) if s.to_string() == "Light" => ResolvedTheme::Light,
        Some(_) => ResolvedTheme::Dark,
        // Clé absente : macOS est en mode clair.
        None => ResolvedTheme::Light,
    }
}

const BUNDLE_ID: &str = "dev.imagine.browser";

pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    let agents = dirs::home_dir()
        .ok_or("Dossier personnel introuvable.")?
        .join("Library/LaunchAgents");
    let path = agents.join(format!("{BUNDLE_ID}.plist"));
    if !enabled {
        return match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Impossible de supprimer le LaunchAgent : {e}")),
        };
    }

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe
        .to_str()
        .ok_or("Le chemin d’Imagine ne peut pas être encodé en UTF-8.")?;
    let label = NSString::from_str(BUNDLE_ID);
    let args = NSArray::from_retained_slice(&[NSString::from_str(exe)]);
    let run_at_load = NSNumber::numberWithBool(true);
    let values: [&NSObject; 3] = [&label, &args, &run_at_load];
    let keys = ["Label", "ProgramArguments", "RunAtLoad"].map(NSString::from_str);
    let plist = NSDictionary::from_slices(&keys.each_ref().map(|key| &**key), &values);
    let url = NSURL::from_file_path(&path).ok_or("Chemin du LaunchAgent invalide.")?;
    fs::create_dir_all(agents)
        .map_err(|e| format!("Impossible de créer le dossier LaunchAgents : {e}"))?;
    // SAFETY: le dictionnaire ne contient que des types plist et l'URL désigne un fichier.
    unsafe { plist.writeToURL_error(&url) }
        .map_err(|e| format!("Impossible d’enregistrer le LaunchAgent : {e}"))
}

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn LSSetDefaultHandlerForURLScheme(scheme: *const c_void, bundle_id: *const c_void) -> i32;
}

pub fn request_default_browser() -> Result<String, String> {
    let bundle_id = NSString::from_str(BUNDLE_ID);
    let statuses = ["http", "https"].map(|scheme| {
        let scheme = NSString::from_str(scheme);
        // SAFETY: NSString est compatible avec CFString via le pont Core Foundation.
        // Les deux chaînes restent en vie pendant l'appel.
        unsafe {
            LSSetDefaultHandlerForURLScheme(
                Retained::as_ptr(&scheme).cast(),
                Retained::as_ptr(&bundle_id).cast(),
            )
        }
    });
    if statuses != [0, 0] {
        let status = Command::new("/usr/bin/open")
            .arg("x-apple.systempreferences:com.apple.Desktop-Settings.extension")
            .status()
            .map_err(|e| format!("Impossible d’ouvrir les Réglages Système : {e}"))?;
        if !status.success() {
            return Err(format!(
                "Impossible d’ouvrir les Réglages Système ({status})."
            ));
        }
    }
    Ok("Confirmez Imagine comme navigateur par défaut dans la boîte de dialogue ou les Réglages Système.".into())
}

pub fn read_clipboard_text() -> Option<String> {
    let pb = NSPasteboard::generalPasteboard();
    // SAFETY: `NSPasteboardTypeString` est une constante AppKit toujours valide.
    let s = unsafe { pb.stringForType(NSPasteboardTypeString) }?;
    let s = s.to_string();
    (!s.is_empty()).then_some(s)
}

pub fn write_clipboard_text(text: &str) -> bool {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    // SAFETY: `NSPasteboardTypeString` est une constante AppKit toujours valide.
    unsafe { pb.setString_forType(&NSString::from_str(text), NSPasteboardTypeString) }
}

pub fn open_file(path: &str) -> Result<(), String> {
    let p = std::path::Path::new(path);
    if path.trim().is_empty() || !p.exists() {
        return Err("Fichier introuvable".into());
    }
    let status = Command::new("/usr/bin/open")
        .arg(p)
        .status()
        .map_err(|e| format!("Impossible d’ouvrir le fichier : {e}"))?;
    if !status.success() {
        return Err(format!("Impossible d’ouvrir le fichier ({status})."));
    }
    Ok(())
}

pub fn reveal_in_folder(path: &str) -> Result<(), String> {
    let p = std::path::Path::new(path);
    if path.trim().is_empty() {
        return Err("Chemin introuvable".into());
    }
    let status = if p.exists() {
        Command::new("/usr/bin/open").args(["-R"]).arg(p).status()
    } else if let Some(parent) = p.parent().filter(|d| d.exists()) {
        Command::new("/usr/bin/open").arg(parent).status()
    } else {
        return Err("Dossier introuvable".into());
    }
    .map_err(|e| format!("Impossible d’afficher le dossier : {e}"))?;
    if !status.success() {
        return Err(format!("Impossible d’afficher le dossier ({status})."));
    }
    Ok(())
}

pub(crate) fn ns_window(window: &Window) -> Option<Retained<NSWindow>> {
    MainThreadMarker::new()?;
    let handle = window.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::AppKit(h) => {
            // SAFETY: le pointeur NSView fourni par winit est valide tant que la fenêtre vit,
            // et nous sommes sur le thread principal.
            let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
            view.window()
        }
        _ => None,
    }
}

/// Nom de la classe de vue de contenu déclarée par winit 0.30 (`view.rs`, `WinitView`).
const WINIT_VIEW_CLASS_NAME: &CStr = c"WinitView";

/// Raison pour laquelle [`deny_implicit_window_drag`] n'a pas modifié une classe.
#[derive(Debug, PartialEq, Eq)]
enum ImplicitDragRefusal {
    /// Le nom de la classe n'est pas celui attendu.
    UnexpectedName,
    /// La classe n'hérite pas directement de `NSView`.
    UnexpectedSuperclass,
    /// `NSView` n'expose pas la méthode, ou son encodage n'est pas `BOOL (id, SEL)`.
    UnexpectedSignature,
    /// La classe déclare déjà sa propre `mouseDownCanMoveWindow` : on ne la remplace jamais.
    ExistingImplementation,
}

/// Réponse `NO` : un clic dans la vue ne déplace jamais la fenêtre implicitement.
extern "C-unwind" fn mouse_down_cannot_move_window(_this: *mut AnyObject, _cmd: Sel) -> Bool {
    Bool::NO
}

/// Ajoute `-mouseDownCanMoveWindow -> NO` à `class`, et à elle seule.
///
/// Renvoie `Ok(true)` si la méthode vient d'être ajoutée, `Ok(false)` si notre implémentation
/// était déjà installée (idempotent).
///
/// Garanties de ciblage, vérifiées avant toute modification :
/// - le nom de la classe vaut exactement `expected_name` ;
/// - sa superclasse directe est `NSView` (donc ni `NSView` elle-même ni une sous-classe lointaine) ;
/// - l'encodage de `-[NSView mouseDownCanMoveWindow]` est `BOOL (id, SEL)`, identique à notre fonction ;
/// - `class_addMethod` n'ajoute que si la classe ne déclare pas déjà la méthode : il ne remplace
///   jamais une implémentation existante (si l'ajout échoue et que l'implémentation présente n'est
///   pas la nôtre, la classe est refusée). `NSView`, `NSWindow` et les autres classes restent intactes.
fn deny_implicit_window_drag(
    class: &AnyClass,
    expected_name: &CStr,
) -> Result<bool, ImplicitDragRefusal> {
    if class.name() != expected_name {
        return Err(ImplicitDragRefusal::UnexpectedName);
    }
    let ns_view = NSView::class();
    if !class
        .superclass()
        .is_some_and(|sup| std::ptr::eq(sup, ns_view))
    {
        return Err(ImplicitDragRefusal::UnexpectedSuperclass);
    }
    let selector = sel!(mouseDownCanMoveWindow);
    ns_view
        .verify_sel::<(), Bool>(selector)
        .map_err(|_| ImplicitDragRefusal::UnexpectedSignature)?;
    let Some(base) = ns_view.instance_method(selector) else {
        return Err(ImplicitDragRefusal::UnexpectedSignature);
    };
    // SAFETY: `base` est une méthode valide ; la chaîne renvoyée appartient au runtime
    // (non libérée par l'appelant) et reste valide tant que la méthode existe.
    let encoding_ptr = unsafe { ffi::method_getTypeEncoding(std::ptr::from_ref(base)) };
    if encoding_ptr.is_null() {
        return Err(ImplicitDragRefusal::UnexpectedSignature);
    }
    // SAFETY: la signature de `mouse_down_cannot_move_window` correspond à l'encodage vérifié
    // (`BOOL`, `self`, `_cmd`) ; `Imp` est le type générique de pointeur d'implémentation.
    let imp: Imp = unsafe {
        std::mem::transmute::<extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool, Imp>(
            mouse_down_cannot_move_window,
        )
    };
    // SAFETY: `class` est une classe enregistrée ; `class_addMethod` est thread-safe côté runtime,
    // n'ajoute que sur cette classe et échoue sans effet si elle déclare déjà le sélecteur.
    let added = unsafe {
        ffi::class_addMethod(
            std::ptr::from_ref(class).cast_mut(),
            selector,
            imp,
            encoding_ptr,
        )
    };
    if added.as_bool() {
        return Ok(true);
    }
    // La classe déclare déjà le sélecteur : seul notre propre ajout est toléré.
    let ours = class
        .instance_method(selector)
        .is_some_and(|m| m.implementation() as usize == imp as usize);
    if ours {
        Ok(false)
    } else {
        Err(ImplicitDragRefusal::ExistingImplementation)
    }
}

/// Empêche la vue de contenu winit de déplacer la fenêtre sur un simple clic.
///
/// `WinitView` n'est pas opaque et n'implémente pas `mouseDownCanMoveWindow` : `NSView` répond
/// alors `YES` et, avec `FullSizeContentView`, la zone de titre derrière les onglets déplacerait
/// la fenêtre. Le déplacement volontaire passe par `performWindowDragWithEvent` (`StartWindowDrag`).
fn deny_implicit_window_drag_for_winit_view(view: &AnyObject) {
    match deny_implicit_window_drag(view.class(), WINIT_VIEW_CLASS_NAME) {
        Ok(true) => tracing::debug!("mouseDownCanMoveWindow=NO installé sur WinitView"),
        Ok(false) => {}
        Err(reason) => tracing::warn!(
            ?reason,
            "protection contre le déplacement implicite ignorée"
        ),
    }
}

pub fn window_native_id(window: &Window) -> usize {
    ns_window(window).map_or(0, |w| Retained::as_ptr(&w) as usize)
}

pub fn configure_main_window(window: &Window) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(w) = ns_window(window) else { return };
    if let Some(view) = w.contentView() {
        deny_implicit_window_drag_for_winit_view(&view);
    }
    NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);
    w.setTitlebarAppearsTransparent(true);
    w.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    let mask = w.styleMask() | NSWindowStyleMask::FullSizeContentView;
    w.setStyleMask(mask);
    w.setMovableByWindowBackground(false);

    // Une NSToolbar vide en style UnifiedCompact agrandit nativement la zone de titre (~38-40 pt)
    // pour espacer les feux tricolores de l'angle haut-gauche sans décaler `contentView`
    // ni réinitialiser leur position lors des redimensionnements.
    let toolbar = NSToolbar::initWithIdentifier(
        NSToolbar::alloc(mtm),
        &NSString::from_str("imagine.titlebar"),
    );
    toolbar.setAllowsUserCustomization(false);
    #[allow(deprecated)]
    toolbar.setShowsBaselineSeparator(false);
    toolbar.setVisible(true);
    w.setToolbar(Some(&toolbar));
    w.setToolbarStyle(NSWindowToolbarStyle::UnifiedCompact);
    w.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
}

pub fn configure_pip_window(window: &Window) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(w) = ns_window(window) else { return };
    NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);
    if let Some(view) = w.contentView() {
        deny_implicit_window_drag_for_winit_view(&view);
    }
    // Fenêtre totalement indépendante du navigateur (jamais addChildWindow).
    w.setOpaque(false);
    w.setBackgroundColor(Some(&NSColor::clearColor()));
    w.setHasShadow(true);
    w.setMovableByWindowBackground(false);
    w.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
}

pub fn set_window_frame(window: &Window, x: f64, y: f64, width: f64, height: f64) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(w) = ns_window(window) else { return };
    let Some(main_screen) = NSScreen::screens(mtm).firstObject() else {
        return;
    };
    let screen_height = main_screen.frame().size.height;
    let appkit_y = crate::window::top_left_to_appkit_origin(screen_height, y, height);
    let content_rect = NSRect::new(NSPoint::new(x, appkit_y), NSSize::new(width, height));
    let frame = w.frameRectForContentRect(content_rect);
    w.setFrame_display(frame, true);
}

pub fn set_window_translucent(window: &Window, enabled: bool, dark: bool) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(w) = ns_window(window) else {
        return false;
    };
    let Some(content) = w.contentView() else {
        return false;
    };

    // winit conserve sa vue Metal dans contentView. Le fond est placé juste en dessous,
    // dans le même parent AppKit, pour que la couche Metal se compose au-dessus de l'effet.
    // SAFETY: `content` est une vue AppKit vivante, consultée sur le thread principal.
    let Some(parent) = (unsafe { content.superview() }) else {
        return false;
    };
    let id = NSString::from_str("imagine.window.visual-effect");
    let effect = parent.subviews().iter().find_map(|view| {
        view.downcast::<NSVisualEffectView>()
            .ok()
            .filter(|view| view.identifier().as_deref() == Some(id.as_ref()))
    });

    w.setOpaque(!enabled);
    if !enabled {
        if let Some(effect) = effect {
            effect.removeFromSuperview();
        }
        w.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
        return false;
    }

    w.setBackgroundColor(Some(&NSColor::clearColor()));
    let effect = effect.unwrap_or_else(|| {
        let view =
            NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), content.frame());
        view.setIdentifier(Some(&id));
        view.setMaterial(NSVisualEffectMaterial::Titlebar);
        view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        view.setState(NSVisualEffectState::Active);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        parent.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, Some(&content));
        view
    });
    effect.setFrame(content.frame());
    // SAFETY: ces noms d'apparence sont des constantes AppKit.
    let name = unsafe {
        if dark {
            NSAppearanceNameDarkAqua
        } else {
            NSAppearanceNameAqua
        }
    };
    effect.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
    enabled
}

/// Fait de la vue racine winit le first responder (retire le clavier à la `WKWebView`).
pub fn focus_chrome(window: &Window) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let _ = mtm;
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else {
        return;
    };
    // SAFETY: le pointeur NSView fourni par winit est valide tant que la fenêtre vit,
    // et nous sommes sur le thread principal.
    let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
    if let Some(w) = view.window() {
        w.makeKeyAndOrderFront(None);
        let _ = w.makeFirstResponder(Some(view));
    }
}

pub fn attach_overlay(parent: &Window, overlay: &Window) {
    let (Some(p), Some(o)) = (ns_window(parent), ns_window(overlay)) else {
        return;
    };
    o.setOpaque(false);
    o.setBackgroundColor(Some(&NSColor::clearColor()));
    // L'ombre est déjà rendue par le shader SDF wgpu ; `setHasShadow(true)` sur une
    // fenêtre transparente produit un contour/halo dédoublé sur macOS WindowServer.
    o.setHasShadow(false);
    // SAFETY: les deux NSWindow sont valides, thread principal vérifié.
    unsafe { p.addChildWindow_ordered(&o, NSWindowOrderingMode::Above) };
}

pub fn detach_overlay(parent: &Window, overlay: &Window) {
    let (Some(p), Some(o)) = (ns_window(parent), ns_window(overlay)) else {
        return;
    };
    p.removeChildWindow(&o);
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::runtime::ClassBuilder;

    fn dummy_class(name: &'static CStr, superclass: &AnyClass) -> &'static AnyClass {
        ClassBuilder::new(name, superclass)
            .expect("nom de classe libre")
            .register()
    }

    fn own_imp(class: &AnyClass) -> usize {
        class
            .instance_method(sel!(mouseDownCanMoveWindow))
            .unwrap()
            .implementation() as usize
    }

    #[test]
    fn denies_implicit_drag_on_matching_class_only_and_is_idempotent() {
        let cls = dummy_class(c"ImagineTestWinitViewA", NSView::class());
        let ns_before = own_imp(NSView::class());
        let before = own_imp(cls);
        assert_eq!(before, ns_before, "hérite d'abord de NSView");

        assert_eq!(
            deny_implicit_window_drag(cls, c"ImagineTestWinitViewA"),
            Ok(true)
        );
        let after = own_imp(cls);
        assert_ne!(after, ns_before);
        assert_eq!(after, mouse_down_cannot_move_window as *const () as usize);
        // NSView est intacte.
        assert_eq!(own_imp(NSView::class()), ns_before);

        // Idempotent : pas de second ajout, même implémentation.
        assert_eq!(
            deny_implicit_window_drag(cls, c"ImagineTestWinitViewA"),
            Ok(false)
        );
        assert_eq!(own_imp(cls), after);
    }

    #[test]
    fn installed_method_returns_no_through_the_runtime() {
        let cls = dummy_class(c"ImagineTestWinitViewB", NSView::class());
        deny_implicit_window_drag(cls, c"ImagineTestWinitViewB").unwrap();
        let imp = cls
            .instance_method(sel!(mouseDownCanMoveWindow))
            .unwrap()
            .implementation();
        // SAFETY: l'implémentation installée a la signature `BOOL (id, SEL)`.
        let f: extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool =
            unsafe { std::mem::transmute(imp) };
        assert!(!f(std::ptr::null_mut(), sel!(mouseDownCanMoveWindow)).as_bool());
    }

    #[test]
    fn refuses_nsview_other_names_and_indirect_subclasses() {
        let ns_before = own_imp(NSView::class());
        // NSView elle-même : mauvais nom, puis mauvaise superclasse même avec le bon nom.
        assert_eq!(
            deny_implicit_window_drag(NSView::class(), c"WinitView"),
            Err(ImplicitDragRefusal::UnexpectedName)
        );
        assert_eq!(
            deny_implicit_window_drag(NSView::class(), c"NSView"),
            Err(ImplicitDragRefusal::UnexpectedSuperclass)
        );
        // Classe au bon nom mais qui n'hérite pas directement de NSView.
        let direct = dummy_class(c"ImagineTestParent", NSView::class());
        let indirect = dummy_class(c"ImagineTestChild", direct);
        assert_eq!(
            deny_implicit_window_drag(indirect, c"ImagineTestChild"),
            Err(ImplicitDragRefusal::UnexpectedSuperclass)
        );
        // Classe directe mais nom différent.
        assert_eq!(
            deny_implicit_window_drag(direct, c"WinitView"),
            Err(ImplicitDragRefusal::UnexpectedName)
        );
        assert_eq!(
            own_imp(direct),
            ns_before,
            "aucune classe refusée n'est modifiée"
        );
        assert_eq!(own_imp(NSView::class()), ns_before);
    }

    #[test]
    fn never_replaces_an_existing_implementation() {
        extern "C-unwind" fn custom(_: *mut AnyObject, _: Sel) -> Bool {
            Bool::YES
        }
        let mut builder = ClassBuilder::new(c"ImagineTestWinitViewC", NSView::class()).unwrap();
        // SAFETY: signature `BOOL (id, SEL)` conforme à `mouseDownCanMoveWindow`.
        unsafe {
            builder.add_method(
                sel!(mouseDownCanMoveWindow),
                custom as extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool,
            )
        };
        let cls = builder.register();
        let before = own_imp(cls);
        assert_eq!(
            deny_implicit_window_drag(cls, c"ImagineTestWinitViewC"),
            Err(ImplicitDragRefusal::ExistingImplementation)
        );
        assert_eq!(own_imp(cls), before);
        assert_eq!(before, custom as *const () as usize);
    }

    #[test]
    fn counts_child_process() {
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let (_, _, count, _) = super::sample();
        let _ = child.kill();
        let _ = child.wait();
        assert!(count >= 1, "enfant non détecté");
    }

    #[test]
    fn all_pids_lists_self() {
        let pids = super::all_pids();
        assert!(pids.contains(&(std::process::id() as i32)));
        // Ne doit jamais planter, quel que soit le PID.
        for p in pids.into_iter().take(50) {
            let _ = unsafe { super::responsibility_get_pid_responsible_for_pid(p) };
        }
    }
}
