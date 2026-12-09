//! Réglages réseau et de réputation propres à WebView2.

use imagine_core::{AppSettings, SafeBrowsingMode};
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, ClearBrowsingDataCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Profile2, ICoreWebView2Settings8, ICoreWebView2_13,
    },
};
use windows::core::{w, Interface, PCWSTR};
use wry::{WebView, WebViewExtWindows};

pub(super) fn apply(view: &WebView, settings: &AppSettings) {
    let native = view.webview();
    // SAFETY: Ces interfaces COM sont celles de la WebView sur son thread propriétaire.
    let reputation = unsafe {
        native
            .Settings()
            .and_then(|settings| settings.cast::<ICoreWebView2Settings8>())
            .and_then(|native_settings| {
                native_settings.SetIsReputationCheckingRequired(
                    settings.safe_browsing != SafeBrowsingMode::Off,
                )
            })
    };
    if let Err(e) = reputation {
        tracing::warn!("réputation WebView2 : {e}");
    }

    let cookie_controls = if settings.block_third_party_cookies {
        w!(
            r#"{"enableThirdPartyCookieRestriction":true,"disableThirdPartyCookieMetadata":true,"disableThirdPartyCookieHeuristics":true}"#
        )
    } else {
        w!(
            r#"{"enableThirdPartyCookieRestriction":false,"disableThirdPartyCookieMetadata":false,"disableThirdPartyCookieHeuristics":false}"#
        )
    };
    let headers = if settings.do_not_track {
        w!(r#"{"headers":{"DNT":"1"}}"#)
    } else {
        w!(r#"{"headers":{}}"#)
    };
    let commands = [
        ("activation réseau", w!("Network.enable"), w!("{}")),
        (
            "cookies tiers",
            w!("Network.setCookieControls"),
            cookie_controls,
        ),
        ("en-tête DNT", w!("Network.setExtraHTTPHeaders"), headers),
    ];
    for (name, method, parameters) in commands {
        let done =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, _| {
                if let Err(e) = result {
                    tracing::warn!("{name} WebView2 : {e}");
                }
                Ok(())
            }));
        // SAFETY: WebView2 copie les chaînes et retient le callback pour la requête.
        let result =
            unsafe { native.CallDevToolsProtocolMethod::<PCWSTR, _, _>(method, parameters, &done) };
        if let Err(e) = result {
            tracing::warn!("{name} WebView2 : {e}");
        }
    }
}

pub(super) fn clear_profile_data(view: &WebView) -> imagine_engine::EngineResult<()> {
    // SAFETY: Le profil est obtenu et utilisé sur le thread propriétaire de la WebView.
    let clear = || unsafe {
        let profile = view
            .webview()
            .cast::<ICoreWebView2_13>()?
            .Profile()?
            .cast::<ICoreWebView2Profile2>()?;
        ClearBrowsingDataCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| profile.ClearBrowsingDataAll(&handler).map_err(Into::into)),
            Box::new(|result| result),
        )
    };
    clear().map_err(|e| imagine_engine::EngineError::Other(e.to_string()))
}
