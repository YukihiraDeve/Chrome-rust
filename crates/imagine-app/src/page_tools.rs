//! Outils de page qui utilisent le contenu de la WebView active.

use std::{io, path::PathBuf};

use imagine_ui::UiAction;

use super::WindowContext;

pub(super) const HELP_URL: &str = "https://github.com/YukihiraDeve/Chrome-rust#readme";
pub(super) const ISSUES_URL: &str = "https://github.com/YukihiraDeve/Chrome-rust/issues/new";
pub(super) const RELEASES_URL: &str = "https://github.com/YukihiraDeve/Chrome-rust/releases";

const PAGE_HTML: &str = "(document.doctype ? new XMLSerializer().serializeToString(document.doctype) + '\\n' : '') + document.documentElement.outerHTML";

pub(super) enum PageToolResult {
    Source {
        window: u32,
        html: String,
    },
    Message {
        window: u32,
        text: String,
        is_error: bool,
    },
}

impl WindowContext<'_> {
    pub(super) fn run_page_tool(&mut self, action: UiAction) {
        let Some(view) = self.shared.tabs.active_webview(&self.win.browser) else {
            self.show_warning_toast("Ouvrez une page Web pour utiliser cet outil");
            return;
        };
        let window = self.win.key;
        let tx = self.shared.page_tools_tx.clone();
        let notify = move |result: io::Result<PathBuf>| {
            let (text, is_error) = match result {
                Ok(path) => (format!("Fichier enregistré : {}", path.display()), false),
                Err(e) => {
                    tracing::warn!("enregistrement : {e}");
                    ("Impossible d’enregistrer le fichier".into(), true)
                }
            };
            let _ = tx.send(PageToolResult::Message {
                window,
                text,
                is_error,
            });
        };
        let webview = view.native_view();
        let result = match action {
            UiAction::SavePage | UiAction::ViewPageSource => {
                let save = action == UiAction::SavePage;
                let tx = self.shared.page_tools_tx.clone();
                webview
                    .evaluate_script_with_callback(PAGE_HTML, move |result| {
                        let Ok(html) = serde_json::from_str::<String>(&result) else {
                            let _ = tx.send(PageToolResult::Message {
                                window,
                                text: "Impossible de lire la page".into(),
                                is_error: true,
                            });
                            return;
                        };
                        if save {
                            let notify = notify.clone();
                            std::thread::spawn(move || {
                                if let Some(path) = pick_html_destination() {
                                    notify(std::fs::write(&path, html).map(|()| path));
                                }
                            });
                        } else {
                            let _ = tx.send(PageToolResult::Source { window, html });
                        }
                    })
                    .map_err(io::Error::other)
            }
            UiAction::TakeScreenshot => {
                let dir = imagine_platform::downloads_dir();
                std::fs::create_dir_all(&dir).and_then(|()| {
                    let path =
                        imagine_engine_webview::unique_download_path(&dir, "Capture Imagine.png");
                    capture(webview, path, notify)
                })
            }
            _ => return,
        };
        if let Err(e) = result {
            tracing::warn!("outil de page : {e}");
            self.show_error_toast("Impossible d’exécuter cet outil");
        }
    }

    pub(super) fn show_page_source(&mut self, html: &str) {
        self.open_url_in_new_tab("about:blank", imagine_platform::now_ms());
        if let Some(tab) = self
            .win
            .browser
            .active_tab
            .and_then(|id| self.win.browser.tabs.iter_mut().find(|tab| tab.id == id))
        {
            tab.url = source_url(html);
            tab.title = "Code source".into();
        }
        self.reset_active_tab_ui();
        self.win.window.request_redraw();
    }
}

fn source_url(html: &str) -> String {
    // Une page texte évite d'exécuter le HTML de la page inspectée.
    let mut url = String::from("data:text/plain,");
    for b in html.bytes() {
        use std::fmt::Write;
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            url.push(char::from(b));
        } else {
            let _ = write!(url, "%{b:02X}");
        }
    }
    url
}

fn pick_html_destination() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let command = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", r#"POSIX path of (choose file name with prompt "Enregistrer la page sous…" default name "Page Imagine.html")"#])
        .output();
    #[cfg(target_os = "windows")]
    let command = {
        use std::os::windows::process::CommandExt;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Sta",
                "-Command",
                r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.SaveFileDialog
$dialog.Filter = 'Page HTML (*.html)|*.html'
$dialog.FileName = 'Page Imagine.html'
if ($dialog.ShowDialog() -eq 'OK') { $dialog.FileName }
"#,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let command: io::Result<std::process::Output> = Err(io::ErrorKind::Unsupported.into());
    let output = command.ok()?;
    let path = String::from_utf8_lossy(&output.stdout);
    (output.status.success() && !path.trim().is_empty()).then(|| PathBuf::from(path.trim()))
}

#[cfg(target_os = "macos")]
fn capture(
    webview: &wry::WebView,
    path: PathBuf,
    done: impl Fn(io::Result<PathBuf>) + 'static,
) -> io::Result<()> {
    use block2::RcBlock;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
    use objc2_foundation::{NSDictionary, NSError};
    use wry::WebViewExtMacOS;

    let completion = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
        // SAFETY: WebKit fournit l'image et l'erreur pour la durée du callback.
        let result = unsafe {
            image
                .as_ref()
                .and_then(NSImage::TIFFRepresentation)
                .and_then(|tiff| NSBitmapImageRep::imageRepWithData(&tiff))
                .and_then(|rep| {
                    rep.representationUsingType_properties(
                        NSBitmapImageFileType::PNG,
                        &NSDictionary::new(),
                    )
                })
                .ok_or_else(|| {
                    io::Error::other(error.as_ref().map_or_else(
                        || "Capture WebKit vide".to_owned(),
                        |error| error.localizedDescription().to_string(),
                    ))
                })
        };
        done(result.and_then(|png| write_capture(&path, &png.to_vec())));
    });
    // SAFETY: L'appel se fait sur le thread principal, WebKit retient le bloc asynchrone.
    unsafe {
        webview
            .webview()
            .takeSnapshotWithConfiguration_completionHandler(None, &completion)
    };
    Ok(())
}

#[cfg(target_os = "windows")]
fn capture(
    webview: &wry::WebView,
    path: PathBuf,
    done: impl Fn(io::Result<PathBuf>) + 'static,
) -> io::Result<()> {
    use webview2_com::{
        CapturePreviewCompletedHandler,
        Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
    };
    use windows::Win32::{
        System::Com::{IStream, STREAM_SEEK_SET},
        UI::Shell::SHCreateMemStream,
    };
    use wry::WebViewExtWindows;

    // SAFETY: La capture utilise un flux COM détenu le temps de l'opération.
    let stream = unsafe { SHCreateMemStream(None) }
        .ok_or_else(|| io::Error::other("Flux de capture indisponible"))?;
    let output = stream.clone();
    let handler = CapturePreviewCompletedHandler::create(Box::new(move |result| {
        fn read_stream(stream: &IStream) -> io::Result<Vec<u8>> {
            let mut png = Vec::new();
            let mut buf = [0u8; 8192];
            // SAFETY: Le flux est valide et Read reçoit un tampon de la taille indiquée.
            unsafe { stream.Seek(0, STREAM_SEEK_SET, None) }.map_err(io::Error::other)?;
            loop {
                let mut read = 0;
                unsafe { stream.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut read)) }
                    .ok()
                    .map_err(io::Error::other)?;
                if read == 0 {
                    return Ok(png);
                }
                png.extend_from_slice(&buf[..read as usize]);
            }
        }
        done(result.map_err(io::Error::other).and_then(|()| {
            let png = read_stream(&output)?;
            write_capture(&path, &png)
        }));
        Ok(())
    }));
    // SAFETY: WebView2 retient le flux et le callback jusqu'à la fin de CapturePreview.
    unsafe {
        webview.webview().CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &stream,
            &handler,
        )
    }
    .map_err(io::Error::other)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn capture(
    _: &wry::WebView,
    _: PathBuf,
    _: impl Fn(io::Result<PathBuf>) + 'static,
) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn write_capture(path: &std::path::Path, png: &[u8]) -> io::Result<PathBuf> {
    use std::io::Write;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(png)?;
    Ok(path.to_owned())
}
