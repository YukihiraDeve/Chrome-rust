//! Blocage réseau et gestion du cache mémoire WebKit.

use crate::adblock::BLOCKED_DOMAINS;

/// Construit les règles WebKit pour les ressources tierces des domaines listés.
pub fn build_content_rule_list_json() -> String {
    let rules: Vec<_> = BLOCKED_DOMAINS
        .iter()
        .map(|domain| {
            let domain = domain.replace('.', r"\.");
            // `if-domain` cible le document principal. Le filtre ci-dessous
            // compare plutôt l'hôte de chaque requête, sous-domaines compris.
            let filter = format!(r"^https?://([^/?#@]*@)?([a-z0-9-]+\.)*{domain}\.?(:[0-9]+)?/");
            serde_json::json!({
                "action": { "type": "block" },
                "trigger": { "url-filter": filter, "load-type": ["third-party"] }
            })
        })
        .collect();
    serde_json::Value::from(rules).to_string()
}

#[cfg(target_os = "macos")]
mod platform {
    use std::cell::{Cell, RefCell};
    use std::rc::{Rc, Weak as RcWeak};

    use block2::RcBlock;
    use imagine_engine::{EngineError, EngineResult};
    use objc2::rc::{Retained, Weak};
    use objc2::runtime::NSObjectProtocol;
    use objc2::{sel, MainThreadMarker};
    use objc2_foundation::{NSDate, NSError, NSSet, NSString, NSURLRequest, NSURL};
    use objc2_web_kit::{
        WKContentRuleList, WKContentRuleListStore, WKUserContentController, WKWebView,
        WKWebsiteDataStore, WKWebsiteDataTypeMemoryCache,
    };
    use wry::{WebView, WebViewExtMacOS};

    type RequestSlot = Cell<Option<Retained<NSURLRequest>>>;

    #[derive(Default)]
    pub(crate) struct PendingNavigation(RcWeak<RequestSlot>);

    impl PendingNavigation {
        pub(crate) fn defer(&self, url: &str) -> EngineResult<bool> {
            let Some(request) = self.0.upgrade() else {
                return Ok(false);
            };
            let ns_url = NSURL::URLWithString(&NSString::from_str(url))
                .ok_or_else(|| EngineError::InvalidUrl(url.to_owned()))?;
            request.set(Some(NSURLRequest::requestWithURL(&ns_url)));
            Ok(true)
        }

        pub(crate) fn cancel(&self) -> bool {
            self.0
                .upgrade()
                .is_some_and(|request| request.take().is_some())
        }
    }

    struct PendingAttachment {
        manager: Weak<WKUserContentController>,
        webview: Weak<WKWebView>,
        request: Rc<RequestSlot>,
    }

    enum RuleList {
        Idle,
        Compiling(Vec<PendingAttachment>),
        Ready(Option<Retained<WKContentRuleList>>),
    }

    thread_local! {
        static RULE_LIST: RefCell<RuleList> = const { RefCell::new(RuleList::Idle) };
    }

    pub(crate) fn attach_content_blocker(webview: &WebView) -> PendingNavigation {
        let Some(mtm) = MainThreadMarker::new() else {
            return PendingNavigation::default();
        };
        let manager = webview.manager();
        let ready = RULE_LIST.with_borrow(|state| match state {
            RuleList::Ready(rule_list) => Some(rule_list.clone()),
            _ => None,
        });
        if let Some(rule_list) = ready {
            if let Some(rule_list) = rule_list {
                // SAFETY: Le contrôleur et la liste sont retenus, sur le thread principal.
                unsafe { manager.addContentRuleList(&rule_list) };
            }
            return PendingNavigation::default();
        }

        let request = Rc::new(Cell::new(None));
        let pending = PendingNavigation(Rc::downgrade(&request));
        let attachment = PendingAttachment {
            manager: Weak::from_retained(&manager),
            webview: Weak::from_retained(&webview.webview().into_super()),
            request,
        };
        let start = RULE_LIST.with_borrow_mut(|state| match state {
            RuleList::Idle => {
                *state = RuleList::Compiling(vec![attachment]);
                true
            }
            RuleList::Compiling(waiting) => {
                waiting.push(attachment);
                false
            }
            RuleList::Ready(_) => unreachable!("état consulté sur le même thread"),
        });
        if start {
            compile_rule_list(mtm);
        }
        pending
    }

    fn compile_rule_list(mtm: MainThreadMarker) {
        // SAFETY: WebKit exige le thread principal pour le store et copie le bloc de rappel.
        let store = unsafe { WKContentRuleListStore::defaultStore(mtm) };
        let Some(store) = store else {
            tracing::warn!("Store des règles WebKit indisponible");
            finish_compiling(None);
            return;
        };
        let identifier = NSString::from_str("imagine-trackers");
        let json = NSString::from_str(&super::build_content_rule_list_json());
        let completion = RcBlock::new(|list: *mut WKContentRuleList, error: *mut NSError| {
            if MainThreadMarker::new().is_none() {
                return;
            }
            // SAFETY: Les pointeurs proviennent de WebKit et sont valides pendant le rappel.
            let list = unsafe { Retained::retain(list) };
            if list.is_none() {
                let error = unsafe { error.as_ref() };
                tracing::warn!(?error, "Compilation des règles WebKit impossible");
            }
            finish_compiling(list);
        });
        unsafe {
            store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                Some(&identifier),
                Some(&json),
                Some(&completion),
            );
        }
    }

    fn finish_compiling(list: Option<Retained<WKContentRuleList>>) {
        let previous = RULE_LIST
            .with_borrow_mut(|state| std::mem::replace(state, RuleList::Ready(list.clone())));
        if let RuleList::Compiling(waiting) = previous {
            for pending in waiting {
                // SAFETY: Le rappel WebKit s'exécute sur le thread principal et
                // les objets natifs sont retenus le temps de chaque appel.
                unsafe {
                    if let (Some(manager), Some(list)) = (pending.manager.load(), &list) {
                        manager.addContentRuleList(list);
                    }
                    if let (Some(view), Some(request)) =
                        (pending.webview.load(), pending.request.take())
                    {
                        view.loadRequest(&request);
                    }
                }
            }
        }
    }

    pub(crate) fn pause_media(webview: &WebView) {
        let native = webview.webview();
        if native.respondsToSelector(sel!(pauseAllMediaPlaybackWithCompletionHandler:)) {
            // SAFETY: Le WKWebView est retenu et la disponibilité du sélecteur est vérifiée.
            unsafe { native.pauseAllMediaPlaybackWithCompletionHandler(None) };
        }
    }

    pub(crate) type ReattachView = Box<dyn FnOnce()>;

    pub(crate) fn detach_inactive_view(webview: &WebView) -> Option<ReattachView> {
        let native = webview.webview();
        // SAFETY: La WebView wry et les objets natifs associés vivent sur le thread principal.
        unsafe {
            let preferences = native.configuration().preferences();
            if !preferences.respondsToSelector(sel!(inactiveSchedulingPolicy)) {
                return None;
            }
            let parent = native.superview()?;
            let delegate = native.UIDelegate();
            // Le délégué wry suppose qu'une fenêtre hôte existe lorsqu'une popup est demandée.
            native.setUIDelegate(None);
            native.removeFromSuperview();
            Some(Box::new(move || {
                parent.addSubview(&native);
                native.setUIDelegate(delegate.as_deref());
            }))
        }
    }

    pub(crate) fn purge_memory_caches() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let date = NSDate::dateWithTimeIntervalSince1970(0.0);
        let completion = RcBlock::new(|| {});
        // SAFETY: Le store est utilisé sur le thread principal et copie le bloc de rappel.
        unsafe {
            let data_types = NSSet::setWithObject(WKWebsiteDataTypeMemoryCache);
            WKWebsiteDataStore::defaultDataStore(mtm)
                .removeDataOfTypes_modifiedSince_completionHandler(&data_types, &date, &completion);
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use platform::{
    attach_content_blocker, detach_inactive_view, pause_media, purge_memory_caches,
    PendingNavigation, ReattachView,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_rules_block_trackers_and_preserve_known_sites() {
        let rules: serde_json::Value =
            serde_json::from_str(&build_content_rule_list_json()).unwrap();
        let rules = rules.as_array().unwrap();
        assert_eq!(rules.len(), BLOCKED_DOMAINS.len());
        for (rule, tracker) in rules.iter().zip(BLOCKED_DOMAINS) {
            assert_eq!(rule["action"]["type"], "block");
            assert_eq!(
                rule["trigger"]["load-type"],
                serde_json::json!(["third-party"])
            );
            let filter = rule["trigger"]["url-filter"].as_str().unwrap();
            assert!(filter.starts_with("^https?://"));
            assert!(filter.ends_with(&format!(r"{}\.?(:[0-9]+)?/", tracker.replace('.', r"\."))));
            for allowed in [
                "accounts.google.com",
                "apis.google.com",
                "gstatic.com",
                "recaptcha.net",
                "googlevideo.com",
                "youtube.com",
                "x.com",
                "threejs.org",
            ] {
                assert_ne!(*tracker, allowed);
                assert!(!allowed.ends_with(&format!(".{tracker}")));
            }
        }
    }
}
