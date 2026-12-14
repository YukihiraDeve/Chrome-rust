//! Couche flottante de chrome (macOS : couche sœur `NSView` + Metal + backdrop natif ;
//! Windows : helpers pour l'overlay possédé `SetWindowRgn` + suivi synchrone `WM_WINDOWPOSCHANGED`).

use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use winit::window::Window;

/// Zone rectangulaire éventuellement arrondie en pixels logiques (origine haut-gauche).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FloatingRegion {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub radius: f32,
}

impl FloatingRegion {
    /// Teste si `(px, py)` (coordonnées logiques top-down) se trouve à l'intérieur
    /// du rectangle arrondi.
    pub fn contains_point(&self, px: f32, py: f32) -> bool {
        if !px.is_finite()
            || !py.is_finite()
            || !self.x.is_finite()
            || !self.y.is_finite()
            || !self.width.is_finite()
            || !self.height.is_finite()
            || !self.radius.is_finite()
            || self.width <= 0.0
            || self.height <= 0.0
        {
            return false;
        }
        let x1 = self.x + self.width;
        let y1 = self.y + self.height;
        if px < self.x || px > x1 || py < self.y || py > y1 {
            return false;
        }
        let max_r = (self.width * 0.5).min(self.height * 0.5).max(0.0);
        let r = self.radius.max(0.0).min(max_r);
        if r <= 0.0 {
            return true;
        }
        // À rayon maximal, l'arrondi peut inverser les bornes d'un ULP.
        let ix0 = self.x + r;
        let ix1 = (x1 - r).max(ix0);
        let iy0 = self.y + r;
        let iy1 = (y1 - r).max(iy0);
        let cx = px.clamp(ix0, ix1);
        let cy = py.clamp(iy0, iy1);
        let dx = px - cx;
        let dy = py - cy;
        dx * dx + dy * dy <= r * r
    }
}

/// Marge horizontale (en px logiques) autour d'une pilule flottante Windows transparente
/// afin d'englober l'anti-aliasing SDF et l'ombre douce sans coupure GDI `SetWindowRgn`.
pub const WINDOWS_TRANSPARENT_PAD_X: f32 = 22.0;
/// Marge supérieure (en px logiques) autour d'une pilule flottante Windows transparente.
pub const WINDOWS_TRANSPARENT_PAD_TOP: f32 = 18.0;
/// Marge inférieure (en px logiques) autour d'une pilule flottante Windows transparente
/// (inclut le décalage vertical d'ombre douce `offset_y <= 6` + `blur <= 18`).
pub const WINDOWS_TRANSPARENT_PAD_BOTTOM: f32 = 26.0;

/// Étend chaque région valide de la marge transparente Windows, la borne dans
/// `[0.0, viewport_w] × [0.0, viewport_h]` et force `radius = 0.0` afin que `SetWindowRgn`
/// utilise un rectangle (`CreateRectRgn`) dans des pixels 100 % transparents (`alpha = 0`).
pub fn expand_transparent_floating_regions(
    regions: &[FloatingRegion],
    viewport_w: f32,
    viewport_h: f32,
) -> Vec<FloatingRegion> {
    if !viewport_w.is_finite() || !viewport_h.is_finite() || viewport_w <= 0.0 || viewport_h <= 0.0
    {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(regions.len());
    for region in regions {
        if !region.x.is_finite()
            || !region.y.is_finite()
            || !region.width.is_finite()
            || !region.height.is_finite()
            || region.width <= 0.0
            || region.height <= 0.0
        {
            continue;
        }
        let x0 = (region.x - WINDOWS_TRANSPARENT_PAD_X).clamp(0.0, viewport_w);
        let y0 = (region.y - WINDOWS_TRANSPARENT_PAD_TOP).clamp(0.0, viewport_h);
        let x1 = (region.x + region.width + WINDOWS_TRANSPARENT_PAD_X).clamp(0.0, viewport_w);
        let y1 = (region.y + region.height + WINDOWS_TRANSPARENT_PAD_BOTTOM).clamp(0.0, viewport_h);
        let width = x1 - x0;
        let height = y1 - y0;
        if width <= 0.0 || height <= 0.0 {
            continue;
        }
        out.push(FloatingRegion {
            x: x0,
            y: y0,
            width,
            height,
            radius: 0.0,
        });
    }
    out
}

/// Type de fond translucide appliqué derrière les pilules flottantes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatingBackdrop {
    None,
    Blur,
    Glass,
}

/// Identifiant natif stable de la fenêtre principale :
/// adresse `NSWindow` sur macOS, valeur `HWND` sur Windows, `0` ailleurs.
pub fn window_native_id(window: &Window) -> usize {
    #[cfg(target_os = "macos")]
    {
        crate::macos::window_native_id(window)
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows::window_native_id(window)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = window;
        0
    }
}

/// Affiche ou masque les boutons natifs de fenêtre (feux tricolores macOS).
/// No-op sur Windows et les autres plateformes.
pub fn set_window_buttons_visible(window: &Window, visible: bool, animate: bool) {
    #[cfg(target_os = "macos")]
    {
        macos_impl::set_window_buttons_visible(window, visible, animate);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, visible, animate);
    }
}

/// Indique si l'utilisateur a activé « Réduire les animations » dans l'OS.
pub fn prefers_reduced_motion() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_impl::prefers_reduced_motion()
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows::prefers_reduced_motion()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

/// Indique si l'utilisateur a activé « Réduire la transparence » dans l'OS.
pub fn prefers_reduced_transparency() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_impl::prefers_reduced_transparency()
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows::prefers_reduced_transparency()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

/// Couche flottante sœur `NSView` (macOS) placée au-dessus de `WKWebView` et sous les feux tricolores.
/// Sur Windows et les autres OS, [`FloatingLayer::new`] retourne `None` afin que l'application
/// utilise la fenêtre overlay dédiée avec [`set_floating_overlay_hit_regions`] et
/// [`bind_owner_floating_overlay`].
pub struct FloatingLayer {
    #[cfg(target_os = "macos")]
    inner: macos_impl::MacFloatingLayer,
    #[cfg(not(target_os = "macos"))]
    _private: (),
}

impl FloatingLayer {
    /// Crée et attache la couche flottante dans le `contentView` de `main_window` (macOS).
    /// Retourne `None` hors macOS ou si la fenêtre n'est pas disponible sur le thread principal.
    pub fn new(main_window: &Window) -> Option<Self> {
        #[cfg(target_os = "macos")]
        {
            macos_impl::MacFloatingLayer::new(main_window).map(|inner| Self { inner })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = main_window;
            None
        }
    }

    /// Renvoie les handles natifs de la sous-vue Metal (`ChromeMetalView` sur macOS)
    /// pour créer une `GpuSurface` via `GpuContext::create_surface_unsafe`.
    pub fn raw_handles(&self) -> Option<(RawDisplayHandle, RawWindowHandle)> {
        #[cfg(target_os = "macos")]
        {
            self.inner.raw_handles()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    /// Met à jour les zones interactives qui interceptent les clics/survols pour winit ;
    /// en dehors de ces zones, les événements traversent vers la WebView sous-jacente.
    pub fn set_hit_regions(&self, regions: &[FloatingRegion]) {
        #[cfg(target_os = "macos")]
        {
            self.inner.set_hit_regions(regions);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = regions;
        }
    }

    /// Met à jour les vues de flou / verre natif (`NSGlassEffectView` ou `NSVisualEffectView`)
    /// derrière les pilules flottantes. Masquées si `kind == FloatingBackdrop::None` ou si
    /// [`prefers_reduced_transparency()`] est actif.
    pub fn set_backdrop_regions(
        &self,
        regions: &[FloatingRegion],
        kind: FloatingBackdrop,
        dark: bool,
    ) {
        #[cfg(target_os = "macos")]
        {
            self.inner.set_backdrop_regions(regions, kind, dark);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (regions, kind, dark);
        }
    }

    /// Affiche ou masque la couche flottante complète.
    pub fn set_visible(&self, visible: bool) {
        #[cfg(target_os = "macos")]
        {
            self.inner.set_visible(visible);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = visible;
        }
    }

    /// Remet la couche flottante en dernière sous-vue de la vue winit (au-dessus de toute
    /// nouvelle `WKWebView` ou vue PiP).
    pub fn bring_to_front(&self) {
        #[cfg(target_os = "macos")]
        {
            self.inner.bring_to_front();
        }
    }

    /// Redimensionne la couche flottante et met à jour l'échelle Metal + positions de backdrop.
    pub fn resize(&self, logical_w: f32, logical_h: f32, scale: f32) {
        #[cfg(target_os = "macos")]
        {
            self.inner.resize(logical_w, logical_h, scale);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (logical_w, logical_h, scale);
        }
    }
}

/// Moniteur local de pointeur (macOS : `NSEvent` local monitor) retiré automatiquement au `Drop`.
pub struct CursorMonitor {
    #[cfg(target_os = "macos")]
    _inner: macos_impl::MacCursorMonitor,
    #[cfg(not(target_os = "macos"))]
    _private: (),
}

/// Installe un moniteur local sur `MouseMoved | LeftMouseDragged` (macOS) qui invoque
/// `callback(window_native_id, x, y, in_bounds)` en coordonnées logiques top-down du
/// `contentView`, tout en laissant l'événement intact. Retourne `None` hors macOS.
pub fn install_cursor_monitor<F: Fn(usize, f32, f32, bool) + Send + Sync + 'static>(
    callback: F,
) -> Option<CursorMonitor> {
    #[cfg(target_os = "macos")]
    {
        macos_impl::MacCursorMonitor::install(callback).map(|_inner| CursorMonitor { _inner })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = callback;
        None
    }
}

/// Applique `SetWindowRgn` (Windows) sur l'union des pilules arrondies de l'overlay flottant,
/// même en mode transparent, pour laisser les clics hors pilules traverser vers WebView2.
/// Si `regions` est vide, applique une région vide `(0, 0, 0, 0)`. No-op hors Windows.
pub fn set_floating_overlay_hit_regions(overlay: &Window, regions: &[FloatingRegion], scale: f32) {
    #[cfg(target_os = "windows")]
    {
        crate::windows::set_floating_overlay_hit_regions(overlay, regions, scale);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (overlay, regions, scale);
    }
}

/// Lie (ou délie si `None`) une fenêtre overlay flottante à sa fenêtre principale Windows
/// afin que `WM_WINDOWPOSCHANGED` la déplace de façon synchrone pendant le drag. No-op hors Windows.
pub fn bind_owner_floating_overlay(main: &Window, overlay: Option<&Window>) {
    #[cfg(target_os = "windows")]
    {
        crate::windows::bind_owner_floating_overlay(main, overlay);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (main, overlay);
    }
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
    use objc2_app_kit::{
        NSAnimatablePropertyContainer, NSAnimationContext, NSAppearance, NSAppearanceCustomization,
        NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions, NSButton,
        NSEvent, NSEventMask, NSResponder, NSView, NSVisualEffectBlendingMode,
        NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowButton,
        NSWindowOrderingMode, NSWorkspace,
    };
    use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize};
    use objc2_quartz_core::{CALayer, CAMetalLayer};
    use raw_window_handle::{
        AppKitDisplayHandle, AppKitWindowHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
    };
    use winit::window::Window;

    use super::{FloatingBackdrop, FloatingRegion};

    pub fn prefers_reduced_motion() -> bool {
        NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
    }

    pub fn prefers_reduced_transparency() -> bool {
        NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency()
    }

    pub fn set_window_buttons_visible(window: &Window, visible: bool, animate: bool) {
        let Some(ns_win) = crate::macos::ns_window(window) else {
            return;
        };
        let buttons: Vec<Retained<NSButton>> = [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ]
        .into_iter()
        .filter_map(|kind| ns_win.standardWindowButton(kind))
        .collect();
        if buttons.is_empty() {
            return;
        }
        if !animate || prefers_reduced_motion() {
            let alpha = if visible { 1.0 } else { 0.0 };
            for btn in &buttons {
                btn.setAlphaValue(alpha);
                btn.setHidden(!visible);
            }
            return;
        }
        if visible {
            for btn in &buttons {
                btn.setHidden(false);
            }
        }
        let target_alpha = if visible { 1.0 } else { 0.0 };
        let anim_buttons = buttons.clone();
        let changes = RcBlock::new(move |ctx: NonNull<NSAnimationContext>| {
            // SAFETY: `ctx` est fourni et valide pendant l'exécution du groupe d'animation.
            let ctx = unsafe { ctx.as_ref() };
            ctx.setDuration(0.24);
            ctx.setAllowsImplicitAnimation(true);
            for btn in &anim_buttons {
                btn.animator().setAlphaValue(target_alpha);
            }
        });
        if visible {
            NSAnimationContext::runAnimationGroup(&changes);
        } else {
            let done_buttons = buttons;
            let completion = RcBlock::new(move || {
                for btn in &done_buttons {
                    if btn.alphaValue() <= 0.01 {
                        btn.setHidden(true);
                    }
                }
            });
            NSAnimationContext::runAnimationGroup_completionHandler(&changes, Some(&completion));
        }
    }

    struct ChromeLayerIvars {
        hit_regions: RefCell<Vec<FloatingRegion>>,
    }

    define_class!(
        // SAFETY:
        // - `NSView` est la superclasse AppKit ; aucun invariant de sous-classe violé.
        // - `ChromeLayerView` n'implémente pas `Drop`.
        #[unsafe(super(NSView, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ImagineChromeLayerView"]
        #[ivars = ChromeLayerIvars]
        struct ChromeLayerView;

        impl ChromeLayerView {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first_responder(&self) -> bool {
                false
            }

            #[unsafe(method_id(hitTest:))]
            fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
                self.hit_test_impl(point)
            }
        }
    );

    impl ChromeLayerView {
        fn hit_test_impl(&self, point: NSPoint) -> Option<Retained<NSView>> {
            if self.isHidden() {
                return None;
            }
            // SAFETY: `hitTest:` s'exécute sur le thread principal avec une hiérarchie valide.
            let superview = unsafe { self.superview() }?;
            let local = self.convertPoint_fromView(point, Some(&superview));
            let bounds = self.bounds();
            let w = bounds.size.width;
            let h = bounds.size.height;
            if local.x < 0.0 || local.y < 0.0 || local.x > w || local.y > h {
                return None;
            }
            let tx = local.x as f32;
            let ty = if self.isFlipped() {
                local.y as f32
            } else {
                (h - local.y) as f32
            };
            let hit = self
                .ivars()
                .hit_regions
                .borrow()
                .iter()
                .any(|region| region.contains_point(tx, ty));
            hit.then_some(superview)
        }

        fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(ChromeLayerIvars {
                hit_regions: RefCell::new(Vec::new()),
            });
            // SAFETY: `initWithFrame:` est l'initialiseur désigné de `NSView`.
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }

        fn set_hit_regions(&self, regions: &[FloatingRegion]) {
            let mut list = self.ivars().hit_regions.borrow_mut();
            list.clear();
            list.extend_from_slice(regions);
        }
    }

    define_class!(
        // SAFETY:
        // - `NSView` est la superclasse AppKit ; `makeBackingLayer` renvoie un `CAMetalLayer` valide.
        // - `ChromeMetalView` n'implémente pas `Drop`.
        #[unsafe(super(NSView, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ImagineChromeMetalView"]
        struct ChromeMetalView;

        impl ChromeMetalView {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first_responder(&self) -> bool {
                false
            }

            #[unsafe(method_id(hitTest:))]
            fn hit_test(&self, _point: NSPoint) -> Option<Retained<NSView>> {
                None
            }

            #[unsafe(method_id(makeBackingLayer))]
            fn make_backing_layer(&self) -> Retained<CALayer> {
                let layer = CAMetalLayer::layer();
                layer.setOpaque(false);
                layer.into_super()
            }
        }
    );

    impl ChromeMetalView {
        fn new(mtm: MainThreadMarker, frame: NSRect, scale: f64) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(());
            // SAFETY: `initWithFrame:` est l'initialiseur désigné de `NSView`.
            let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
            view.setWantsLayer(true);
            if let Some(layer) = view.layer() {
                layer.setOpaque(false);
                if scale.is_finite() && scale > 0.0 {
                    layer.setContentsScale(scale);
                }
            }
            view
        }
    }

    fn apply_appearance(view: &NSView, dark: bool) {
        // SAFETY: constantes AppKit toujours valides.
        let name = unsafe {
            if dark {
                NSAppearanceNameDarkAqua
            } else {
                NSAppearanceNameAqua
            }
        };
        view.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
    }

    fn region_to_ns_rect(region: FloatingRegion, container_height: f64) -> NSRect {
        let w = f64::from(region.width.max(0.0));
        let h = f64::from(region.height.max(0.0));
        let x = f64::from(region.x);
        let y = container_height - f64::from(region.y) - h;
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
    }

    fn clamped_radius(region: FloatingRegion) -> f64 {
        let max_r = (region.width.max(0.0) * 0.5).min(region.height.max(0.0) * 0.5);
        f64::from(region.radius.clamp(0.0, max_r))
    }

    fn glass_effect_class() -> Option<&'static AnyClass> {
        AnyClass::get(c"NSGlassEffectView")
    }

    fn create_glass_view(frame: NSRect, radius: f64, dark: bool) -> Option<Retained<NSView>> {
        let cls = glass_effect_class()?;
        // SAFETY: `NSGlassEffectView` hérite de `NSView` sur macOS 26+ ; on vérifie chaque sélecteur
        // avant appel afin de rester tolérant aux évolutions d'API.
        unsafe {
            let alloc: *mut NSView = msg_send![cls, alloc];
            let raw: *mut NSView = msg_send![alloc, initWithFrame: frame];
            let view = Retained::from_raw(raw)?;
            if view.respondsToSelector(sel!(setCornerRadius:)) {
                let _: () = msg_send![&*view, setCornerRadius: radius];
            }
            if view.respondsToSelector(sel!(setStyle:)) {
                let _: () = msg_send![&*view, setStyle: 0isize];
            }
            apply_appearance(&view, dark);
            Some(view)
        }
    }

    fn update_glass_view(view: &NSView, frame: NSRect, radius: f64, dark: bool, update_dark: bool) {
        view.setFrame(frame);
        view.setHidden(false);
        // SAFETY: vérifié par `respondsToSelector` sur une vue `NSGlassEffectView` vivante.
        unsafe {
            if view.respondsToSelector(sel!(setCornerRadius:)) {
                let _: () = msg_send![view, setCornerRadius: radius];
            }
        }
        if update_dark {
            apply_appearance(view, dark);
        }
    }

    fn create_blur_view(
        mtm: MainThreadMarker,
        frame: NSRect,
        radius: f64,
        dark: bool,
    ) -> Retained<NSView> {
        let view = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
        view.setMaterial(NSVisualEffectMaterial::Popover);
        view.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
        view.setState(NSVisualEffectState::Active);
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setCornerRadius(radius);
            layer.setMasksToBounds(true);
        }
        apply_appearance(&view, dark);
        view.into_super()
    }

    fn update_blur_view(view: &NSView, frame: NSRect, radius: f64, dark: bool, update_dark: bool) {
        view.setFrame(frame);
        view.setHidden(false);
        if let Some(layer) = view.layer() {
            layer.setCornerRadius(radius);
            layer.setMasksToBounds(true);
        }
        if update_dark {
            apply_appearance(view, dark);
        }
    }

    struct BackdropState {
        dark: bool,
        using_glass: bool,
        regions: Vec<FloatingRegion>,
        views: Vec<Retained<NSView>>,
    }

    pub struct MacFloatingLayer {
        mtm: MainThreadMarker,
        layer_view: Retained<ChromeLayerView>,
        backdrop_container: Retained<NSView>,
        metal_view: Retained<ChromeMetalView>,
        backdrop: RefCell<BackdropState>,
    }

    impl MacFloatingLayer {
        pub fn new(main_window: &Window) -> Option<Self> {
            let mtm = MainThreadMarker::new()?;
            let handle = main_window.window_handle().ok()?;
            let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
                return None;
            };
            // SAFETY: le pointeur NSView winit est valide tant que la fenêtre existe, sur le thread principal.
            let content_view: &NSView = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
            let bounds = content_view.bounds();
            let auto_mask = NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable;

            let layer_view = ChromeLayerView::new(mtm, bounds);
            layer_view.setAutoresizingMask(auto_mask);

            let backdrop_container = NSView::initWithFrame(NSView::alloc(mtm), bounds);
            backdrop_container.setAutoresizingMask(auto_mask);
            backdrop_container.setHidden(true);

            let metal_view = ChromeMetalView::new(mtm, bounds, main_window.scale_factor());
            metal_view.setAutoresizingMask(auto_mask);

            layer_view.addSubview(&backdrop_container);
            layer_view.addSubview(&metal_view);
            content_view.addSubview_positioned_relativeTo(
                &layer_view,
                NSWindowOrderingMode::Above,
                None,
            );

            Some(Self {
                mtm,
                layer_view,
                backdrop_container,
                metal_view,
                backdrop: RefCell::new(BackdropState {
                    dark: false,
                    using_glass: false,
                    regions: Vec::new(),
                    views: Vec::new(),
                }),
            })
        }

        pub fn raw_handles(&self) -> Option<(RawDisplayHandle, RawWindowHandle)> {
            let ns_view = NonNull::from(&*self.metal_view).cast::<c_void>();
            let window_handle = RawWindowHandle::AppKit(AppKitWindowHandle::new(ns_view));
            let display_handle = RawDisplayHandle::AppKit(AppKitDisplayHandle::new());
            Some((display_handle, window_handle))
        }

        pub fn set_hit_regions(&self, regions: &[FloatingRegion]) {
            self.layer_view.set_hit_regions(regions);
        }

        pub fn set_backdrop_regions(
            &self,
            regions: &[FloatingRegion],
            kind: FloatingBackdrop,
            dark: bool,
        ) {
            let mut state = self.backdrop.borrow_mut();
            let effective_kind = if kind == FloatingBackdrop::None || prefers_reduced_transparency()
            {
                FloatingBackdrop::None
            } else {
                kind
            };
            if effective_kind == FloatingBackdrop::None || regions.is_empty() {
                self.backdrop_container.setHidden(true);
                for view in &state.views {
                    view.setHidden(true);
                }
                state.regions.clear();
                state.dark = dark;
                return;
            }

            let want_glass =
                effective_kind == FloatingBackdrop::Glass && glass_effect_class().is_some();
            if state.using_glass != want_glass {
                for view in state.views.drain(..) {
                    view.removeFromSuperview();
                }
                state.using_glass = want_glass;
            }

            let dark_changed = state.dark != dark;
            let container_h = self.backdrop_container.bounds().size.height;
            self.backdrop_container.setHidden(false);

            for (idx, &region) in regions.iter().enumerate() {
                let frame = region_to_ns_rect(region, container_h);
                let radius = clamped_radius(region);
                if let Some(view) = state.views.get(idx) {
                    if state.using_glass {
                        update_glass_view(view, frame, radius, dark, dark_changed);
                    } else {
                        update_blur_view(view, frame, radius, dark, dark_changed);
                    }
                } else {
                    let view = if state.using_glass {
                        create_glass_view(frame, radius, dark)
                            .unwrap_or_else(|| create_blur_view(self.mtm, frame, radius, dark))
                    } else {
                        create_blur_view(self.mtm, frame, radius, dark)
                    };
                    self.backdrop_container.addSubview(&view);
                    state.views.push(view);
                }
            }

            for view in state.views.iter().skip(regions.len()) {
                view.setHidden(true);
            }
            if state.views.len() > regions.len().saturating_add(8) {
                for view in state.views.drain(regions.len()..) {
                    view.removeFromSuperview();
                }
            }

            state.regions.clear();
            state.regions.extend_from_slice(regions);
            state.dark = dark;
        }

        pub fn set_visible(&self, visible: bool) {
            self.layer_view.setHidden(!visible);
        }

        pub fn bring_to_front(&self) {
            let view: &NSView = &self.layer_view;
            // SAFETY: la hiérarchie AppKit est consultée sur le thread principal.
            if let Some(parent) = unsafe { view.superview() } {
                if parent
                    .subviews()
                    .lastObject()
                    .is_some_and(|last| std::ptr::eq(&*last, view))
                {
                    return;
                }
                parent.addSubview_positioned_relativeTo(view, NSWindowOrderingMode::Above, None);
            }
        }

        pub fn resize(&self, logical_w: f32, logical_h: f32, scale: f32) {
            let w = f64::from(logical_w.max(1.0));
            let h = f64::from(logical_h.max(1.0));
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h));
            self.layer_view.setFrame(frame);
            self.backdrop_container.setFrame(frame);
            self.metal_view.setFrame(frame);
            if let Some(layer) = self.metal_view.layer() {
                if scale.is_finite() && scale > 0.0 {
                    layer.setContentsScale(f64::from(scale));
                }
            }
            let state = self.backdrop.borrow();
            if !state.regions.is_empty() && !self.backdrop_container.isHidden() {
                for (view, &region) in state.views.iter().zip(state.regions.iter()) {
                    view.setFrame(region_to_ns_rect(region, h));
                }
            }
        }
    }

    impl Drop for MacFloatingLayer {
        fn drop(&mut self) {
            self.layer_view.removeFromSuperview();
        }
    }

    pub struct MacCursorMonitor {
        monitor: Retained<AnyObject>,
    }

    impl MacCursorMonitor {
        pub fn install<F: Fn(usize, f32, f32, bool) + Send + Sync + 'static>(
            callback: F,
        ) -> Option<Self> {
            let _mtm = MainThreadMarker::new()?;
            let mask = NSEventMask::MouseMoved | NSEventMask::LeftMouseDragged;
            let block = RcBlock::new(move |event_ptr: NonNull<NSEvent>| -> *mut NSEvent {
                // SAFETY: AppKit passe un `NSEvent` valide pendant l'exécution du monitor local.
                let event = unsafe { event_ptr.as_ref() };
                if let Some(mtm) = MainThreadMarker::new() {
                    if let Some(window) = event.window(mtm) {
                        let win_id = Retained::as_ptr(&window) as usize;
                        let loc = event.locationInWindow();
                        if let Some(content_view) = window.contentView() {
                            let local = content_view.convertPoint_fromView(loc, None);
                            let bounds = content_view.bounds();
                            let x = local.x as f32;
                            let y = if content_view.isFlipped() {
                                local.y as f32
                            } else {
                                (bounds.size.height - local.y) as f32
                            };
                            let in_bounds = x >= 0.0
                                && y >= 0.0
                                && x <= bounds.size.width as f32
                                && y <= bounds.size.height as f32;
                            callback(win_id, x, y, in_bounds);
                        }
                    }
                }
                event_ptr.as_ptr()
            });
            // SAFETY: masque d'événements et bloc conformes au contrat AppKit, thread principal vérifié.
            let monitor =
                unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) }?;
            Some(Self { monitor })
        }
    }

    impl Drop for MacCursorMonitor {
        fn drop(&mut self) {
            // SAFETY: `self.monitor` est le jeton retourné par `addLocalMonitorForEventsMatchingMask:handler:`.
            unsafe { NSEvent::removeMonitor(&self.monitor) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_region_hit_test_handles_rect_and_rounded_corners() {
        let rect = FloatingRegion {
            x: 10.0,
            y: 20.0,
            width: 100.0,
            height: 40.0,
            radius: 0.0,
        };
        assert!(rect.contains_point(10.0, 20.0));
        assert!(rect.contains_point(110.0, 60.0));
        assert!(rect.contains_point(60.0, 40.0));
        assert!(!rect.contains_point(9.9, 40.0));
        assert!(!rect.contains_point(60.0, 60.1));

        // Pilule arrondie : rayon 20 sur hauteur 40 (demi-cercles aux extrémités).
        let pill = FloatingRegion {
            x: 0.0,
            y: 0.0,
            width: 120.0,
            height: 40.0,
            radius: 20.0,
        };
        // Centre dans la pilule
        assert!(pill.contains_point(60.0, 20.0));
        // Extrémité gauche (0, 20) sur le bord du demi-cercle (centre (20, 20), r = 20)
        assert!(pill.contains_point(0.0, 20.0));
        // Coin supérieur gauche (1, 1) hors du quart de cercle (dist² = 19² + 19² = 722 > 400)
        assert!(!pill.contains_point(1.0, 1.0));
        // Coin inférieur droit (119, 39) hors du quart de cercle
        assert!(!pill.contains_point(119.0, 39.0));
        // Juste à l'intérieur du quart de cercle supérieur gauche (6, 6) : dist² = 14² + 14² = 392 <= 400
        assert!(pill.contains_point(6.0, 6.0));
    }

    #[test]
    fn contains_point_no_panic_on_ulp_rounding() {
        let pill = FloatingRegion {
            x: 0.0,
            y: 11.471621,
            width: 300.0,
            height: 36.0,
            radius: 18.0,
        };
        assert!(pill.contains_point(150.0, 29.47));
        assert!(pill.contains_point(5.0, 20.0));

        for step in 0..=10_000 {
            let tabs_anim = step as f32 * 1e-4;
            let y = 10.0 + 36.0 * tabs_anim;
            let pill = FloatingRegion { y, ..pill };
            assert!(pill.contains_point(150.0, y + 18.0));
            assert!(!pill.contains_point(0.0, y));
        }

        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!pill.contains_point(invalid, 29.47));
            assert!(!pill.contains_point(150.0, invalid));
            for region in [
                FloatingRegion { x: invalid, ..pill },
                FloatingRegion { y: invalid, ..pill },
                FloatingRegion {
                    width: invalid,
                    ..pill
                },
                FloatingRegion {
                    height: invalid,
                    ..pill
                },
                FloatingRegion {
                    radius: invalid,
                    ..pill
                },
            ] {
                assert!(!region.contains_point(150.0, 29.47));
            }
        }
        for size in [0.0, -1.0] {
            assert!(!FloatingRegion {
                width: size,
                ..pill
            }
            .contains_point(0.0, 29.47));
            assert!(!FloatingRegion {
                height: size,
                ..pill
            }
            .contains_point(150.0, pill.y));
        }
    }

    #[test]
    fn floating_region_rejects_empty_dimensions() {
        assert!(!FloatingRegion::default().contains_point(0.0, 0.0));
        assert!(!FloatingRegion {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 20.0,
            radius: 4.0,
        }
        .contains_point(0.0, 10.0));
        assert!(!FloatingRegion {
            x: 0.0,
            y: 0.0,
            width: 20.0,
            height: -5.0,
            radius: 4.0,
        }
        .contains_point(10.0, 0.0));
    }

    #[test]
    fn accessibility_queries_do_not_panic() {
        let _ = prefers_reduced_motion();
        let _ = prefers_reduced_transparency();
    }

    #[test]
    fn expand_transparent_floating_regions_expands_and_clears_radius() {
        let regions = [
            FloatingRegion {
                x: 100.0,
                y: 100.0,
                width: 32.0,
                height: 32.0,
                radius: 16.0,
            },
            FloatingRegion {
                x: 200.0,
                y: 80.0,
                width: 560.0,
                height: 36.0,
                radius: 18.0,
            },
        ];
        let expanded = expand_transparent_floating_regions(&regions, 1280.0, 800.0);
        assert_eq!(expanded.len(), 2);
        assert_eq!(
            expanded[0],
            FloatingRegion {
                x: 100.0 - WINDOWS_TRANSPARENT_PAD_X,
                y: 100.0 - WINDOWS_TRANSPARENT_PAD_TOP,
                width: 32.0 + 2.0 * WINDOWS_TRANSPARENT_PAD_X,
                height: 32.0 + WINDOWS_TRANSPARENT_PAD_TOP + WINDOWS_TRANSPARENT_PAD_BOTTOM,
                radius: 0.0,
            }
        );
        assert_eq!(
            expanded[1],
            FloatingRegion {
                x: 200.0 - WINDOWS_TRANSPARENT_PAD_X,
                y: 80.0 - WINDOWS_TRANSPARENT_PAD_TOP,
                width: 560.0 + 2.0 * WINDOWS_TRANSPARENT_PAD_X,
                height: 36.0 + WINDOWS_TRANSPARENT_PAD_TOP + WINDOWS_TRANSPARENT_PAD_BOTTOM,
                radius: 0.0,
            }
        );
    }

    #[test]
    fn expand_transparent_floating_regions_clamps_to_viewport_bounds() {
        let regions = [
            FloatingRegion {
                x: 8.0,
                y: 6.0,
                width: 32.0,
                height: 32.0,
                radius: 16.0,
            },
            FloatingRegion {
                x: 1260.0,
                y: 780.0,
                width: 32.0,
                height: 32.0,
                radius: 16.0,
            },
        ];
        let expanded = expand_transparent_floating_regions(&regions, 1280.0, 800.0);
        assert_eq!(expanded.len(), 2);
        assert_eq!(
            expanded[0],
            FloatingRegion {
                x: 0.0,
                y: 0.0,
                width: 8.0 + 32.0 + WINDOWS_TRANSPARENT_PAD_X,
                height: 6.0 + 32.0 + WINDOWS_TRANSPARENT_PAD_BOTTOM,
                radius: 0.0,
            }
        );
        assert_eq!(
            expanded[1],
            FloatingRegion {
                x: 1260.0 - WINDOWS_TRANSPARENT_PAD_X,
                y: 780.0 - WINDOWS_TRANSPARENT_PAD_TOP,
                width: 1280.0 - (1260.0 - WINDOWS_TRANSPARENT_PAD_X),
                height: 800.0 - (780.0 - WINDOWS_TRANSPARENT_PAD_TOP),
                radius: 0.0,
            }
        );
    }

    #[test]
    fn expand_transparent_floating_regions_skips_invalid_and_outside() {
        let regions = [
            FloatingRegion::default(),
            FloatingRegion {
                x: 10.0,
                y: 10.0,
                width: -5.0,
                height: 20.0,
                radius: 4.0,
            },
            FloatingRegion {
                x: 1500.0,
                y: 100.0,
                width: 32.0,
                height: 32.0,
                radius: 16.0,
            },
        ];
        assert!(expand_transparent_floating_regions(&regions, 1280.0, 800.0).is_empty());
        assert!(expand_transparent_floating_regions(
            &[FloatingRegion {
                x: 10.0,
                y: 10.0,
                width: 32.0,
                height: 32.0,
                radius: 16.0,
            }],
            0.0,
            800.0
        )
        .is_empty());
    }
}
