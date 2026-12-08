//! Glisser-déposer natif d’URL HTTP(S).

use std::collections::VecDeque;
#[cfg(any(target_os = "macos", windows))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use winit::window::Window;

/// Résultat communiqué par le système à la fin du glisser-déposer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UrlDragOutcome {
    Accepted,
    Cancelled,
}

static RESULTS: Mutex<VecDeque<UrlDragOutcome>> = Mutex::new(VecDeque::new());
#[cfg(any(target_os = "macos", windows))]
static DRAG_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

fn is_draggable_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://")) && !url.contains(['\0', '\r', '\n'])
}

/// Démarre le glisser-déposer depuis le thread de la fenêtre pendant le geste souris.
/// Windows attend la fin du geste dans la boucle modale du Shell.
/// Renvoie `false` si aucun glisser-déposer n’a pu démarrer.
pub fn start_url_drag(window: &Window, url: &str, title: &str) -> bool {
    if !is_draggable_url(url) {
        return false;
    }

    #[cfg(any(target_os = "macos", windows))]
    {
        if DRAG_IN_PROGRESS.swap(true, Ordering::AcqRel) {
            return false;
        }

        #[cfg(target_os = "macos")]
        let started = macos::start(window, url, title).is_some();
        #[cfg(windows)]
        let started = {
            let _ = title;
            win32::start(window, url)
                .inspect(|&outcome| finish(outcome))
                .is_some()
        };

        if !started {
            DRAG_IN_PROGRESS.store(false, Ordering::Release);
        }
        started
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (window, title);
        false
    }
}

/// Retire le résultat le plus ancien, s’il est disponible.
pub fn poll_url_drag_result() -> Option<UrlDragOutcome> {
    RESULTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .pop_front()
}

#[cfg(any(target_os = "macos", windows))]
fn finish(outcome: UrlDragOutcome) {
    RESULTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push_back(outcome);
    DRAG_IN_PROGRESS.store(false, Ordering::Release);
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::OnceCell;

    use objc2::rc::Retained;
    use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{define_class, msg_send, AnyThread, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApplication, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession,
        NSDraggingSource, NSEventType, NSPasteboardItem, NSPasteboardTypeString,
        NSPasteboardTypeURL, NSView,
    };
    use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize, NSString};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use super::{finish, UrlDragOutcome, Window};

    define_class!(
        // SAFETY: NSObject n’impose aucune règle de sous-classement.
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        struct ImagineUrlDragSource;

        unsafe impl NSObjectProtocol for ImagineUrlDragSource {}

        // SAFETY: les sélecteurs et les signatures correspondent à NSDraggingSource.
        unsafe impl NSDraggingSource for ImagineUrlDragSource {
            #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
            fn drag_operations(
                &self,
                _session: &NSDraggingSession,
                _context: NSDraggingContext,
            ) -> NSDragOperation {
                NSDragOperation::Copy | NSDragOperation::Link
            }

            #[unsafe(method(draggingSession:endedAtPoint:operation:))]
            fn drag_ended(
                &self,
                _session: &NSDraggingSession,
                _point: NSPoint,
                operation: NSDragOperation,
            ) {
                finish(if operation == NSDragOperation::None {
                    UrlDragOutcome::Cancelled
                } else {
                    UrlDragOutcome::Accepted
                });
            }
        }
    );

    thread_local! {
        // Garde la source en vie pour les rappels asynchrones d’AppKit.
        static SOURCE: OnceCell<Retained<ImagineUrlDragSource>> = const { OnceCell::new() };
    }

    pub(super) fn start(window: &Window, url: &str, title: &str) -> Option<()> {
        let mtm = MainThreadMarker::new()?;
        let event = NSApplication::sharedApplication(mtm).currentEvent()?;
        if event.r#type() != NSEventType::LeftMouseDragged {
            return None;
        }

        let handle = window.window_handle().ok()?;
        let RawWindowHandle::AppKit(raw) = handle.as_raw() else {
            return None;
        };
        // SAFETY: winit fournit une NSView valide et le thread principal est vérifié.
        let view = unsafe { raw.ns_view.cast::<NSView>().as_ref() };
        if Retained::as_ptr(&view.window()?) != Retained::as_ptr(&event.window(mtm)?) {
            return None;
        }

        let pasteboard = NSPasteboardItem::new();
        let url = NSString::from_str(url);
        // SAFETY: les deux constantes identifient des types de texte du presse-papiers.
        if !unsafe {
            pasteboard.setString_forType(&url, NSPasteboardTypeURL)
                && pasteboard.setString_forType(&url, NSPasteboardTypeString)
        } {
            return None;
        }
        if !title.is_empty() {
            pasteboard.setString_forType(
                &NSString::from_str(title),
                &NSString::from_str("public.url-name"),
            );
        }

        let item = NSDraggingItem::initWithPasteboardWriter(
            NSDraggingItem::alloc(),
            ProtocolObject::from_ref(&*pasteboard),
        );
        let point = view.convertPoint_fromView(event.locationInWindow(), None);
        let frame = NSRect::new(
            NSPoint::new(point.x - 16.0, point.y - 16.0),
            NSSize::new(32.0, 32.0),
        );
        // SAFETY: AppKit accepte une image absente et le cadre est dans le repère de la vue.
        unsafe { item.setDraggingFrame_contents(frame, None) };
        let items = NSArray::from_retained_slice(&[item]);

        let source = SOURCE.with(|source| {
            source
                // SAFETY: NSObject fournit l’initialiseur de la sous-classe sans ivars.
                .get_or_init(|| unsafe { msg_send![ImagineUrlDragSource::alloc(mtm), init] })
                .clone()
        });
        let source = ProtocolObject::<dyn NSDraggingSource>::from_ref(&*source);
        // SAFETY: arguments conformes à NSView. La documentation AppKit autorise nil
        // au démarrage malgré le retour non optionnel dans objc2-app-kit 0.3.2.
        let session: Option<Retained<NSDraggingSession>> = unsafe {
            msg_send![view, beginDraggingSessionWithItems: &*items, event: &*event, source: source]
        };
        session.map(|_| ())
    }
}

#[cfg(windows)]
mod win32 {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::core::w;
    use windows::Win32::Foundation::{GlobalFree, HWND};
    use windows::Win32::System::Com::{
        IDataObject, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
    };
    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::{
        IDropSource, OleInitialize, OleUninitialize, CF_UNICODETEXT, DROPEFFECT_COPY,
        DROPEFFECT_LINK, DROPEFFECT_NONE,
    };
    use windows::Win32::UI::Shell::{SHCreateDataObject, SHDoDragDrop};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    use super::{UrlDragOutcome, Window};

    struct OleSession;

    impl OleSession {
        fn initialize() -> windows::core::Result<Self> {
            // SAFETY: appelé sur le thread propriétaire de la fenêtre, avec l’argument réservé nul.
            unsafe { OleInitialize(None)? };
            Ok(Self)
        }
    }

    impl Drop for OleSession {
        fn drop(&mut self) {
            // SAFETY: équilibre chaque OleInitialize réussi sur le même thread.
            unsafe { OleUninitialize() };
        }
    }

    fn set_data(object: &IDataObject, format: u16, bytes: &[u8]) -> Option<()> {
        let tymed = TYMED_HGLOBAL.0 as u32;
        let format = FORMATETC {
            cfFormat: format,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed,
        };
        // SAFETY: le bloc est déplaçable, verrouillé pendant la copie des octets et
        // transféré à l’objet COM uniquement si SetData réussit.
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?;
            let destination = GlobalLock(memory).cast::<u8>();
            if destination.is_null() {
                let _ = GlobalFree(Some(memory));
                return None;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), destination, bytes.len());
            // Un retour zéro est normal lorsque le compteur de verrouillage atteint zéro.
            let _ = GlobalUnlock(memory);
            let medium = STGMEDIUM {
                tymed,
                u: STGMEDIUM_0 { hGlobal: memory },
                ..Default::default()
            };
            if object.SetData(&format, &medium, true).is_err() {
                let _ = GlobalFree(Some(memory));
                return None;
            }
        }
        Some(())
    }

    pub(super) fn start(window: &Window, url: &str) -> Option<UrlDragOutcome> {
        let handle = window.window_handle().ok()?;
        let RawWindowHandle::Win32(raw) = handle.as_raw() else {
            return None;
        };
        let hwnd = HWND(raw.hwnd.get() as _);
        // SAFETY: le HWND appartient à la fenêtre empruntée, le pointeur de PID est facultatif.
        if unsafe { GetWindowThreadProcessId(hwnd.0, std::ptr::null_mut()) != GetCurrentThreadId() }
        {
            return None;
        }
        let _ole = OleSession::initialize().ok()?;

        // SAFETY: ces formats utilisent des chaînes statiques terminées par un NUL.
        let (url_wide_format, url_narrow_format) = unsafe {
            (
                RegisterClipboardFormatW(w!("UniformResourceLocatorW")),
                RegisterClipboardFormatW(w!("UniformResourceLocator")),
            )
        };
        if url_wide_format == 0 || url_narrow_format == 0 {
            return None;
        }
        // SAFETY: le Shell accepte un objet sans PIDL ni objet IDataObject sous-jacent.
        let data: IDataObject =
            unsafe { SHCreateDataObject(None, None, None::<&IDataObject>) }.ok()?;
        let wide: Vec<u8> = url
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut narrow = url.as_bytes().to_vec();
        narrow.push(0);
        set_data(&data, url_wide_format as u16, &wide)?;
        set_data(&data, url_narrow_format as u16, &narrow)?;
        set_data(&data, CF_UNICODETEXT.0, &wide)?;

        // SAFETY: OLE est actif et le HWND et l’IDataObject restent valides jusqu’au
        // retour. Un IDropSource nul demande au Shell de fournir sa propre source.
        let effect = unsafe {
            SHDoDragDrop(
                Some(hwnd),
                &data,
                None::<&IDropSource>,
                DROPEFFECT_COPY | DROPEFFECT_LINK,
            )
        }
        .ok()?;
        Some(if effect == DROPEFFECT_NONE {
            UrlDragOutcome::Cancelled
        } else {
            UrlDragOutcome::Accepted
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_http_and_https() {
        for url in ["https://example.com", "http://example.com/path"] {
            assert!(is_draggable_url(url), "{url}");
        }
        for url in [
            "imagine://newtab",
            "about:blank",
            "javascript:alert(1)",
            "",
            "https://example.com\0suffix",
            "https://example.com\nimagine://newtab",
        ] {
            assert!(!is_draggable_url(url), "{url}");
        }
    }

    #[test]
    fn drag_result_queue_starts_empty() {
        assert_eq!(poll_url_drag_result(), None);
    }
}
