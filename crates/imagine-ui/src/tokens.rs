//! Tokens du système de design : espacements, rayons, typographie, tailles de contrôle et
//! mouvement. Toutes les longueurs sont en points logiques.

use std::time::Duration;

/// Espacements entre éléments et marges internes.
pub struct Space;

impl Space {
    pub const XXS: f32 = 2.0;
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 24.0;
    pub const XXL: f32 = 32.0;
    pub const XXXL: f32 = 48.0;
}

/// Rayons de coins.
pub struct Radius;

impl Radius {
    pub const SM: f32 = 4.0;
    pub const MD: f32 = 8.0;
    pub const LG: f32 = 12.0;
    /// Pastille : le rendu borne le rayon à la moitié du petit côté.
    pub const FULL: f32 = 999.0;
}

/// Taille de police et hauteur de ligne associées.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TypeStyle {
    pub size: f32,
    pub line_height: f32,
}

/// Échelle typographique.
pub struct TypeScale;

impl TypeScale {
    pub const CAPTION: TypeStyle = type_style(12.0, 16.0);
    /// Onglets, barre d'adresse et menus.
    pub const CHROME: TypeStyle = type_style(13.0, 18.0);
    pub const BODY: TypeStyle = type_style(14.0, 20.0);
    pub const BODY_LARGE: TypeStyle = type_style(16.0, 22.0);
    pub const SUBTITLE: TypeStyle = type_style(20.0, 26.0);
    pub const TITLE: TypeStyle = type_style(24.0, 32.0);
    pub const DISPLAY: TypeStyle = type_style(32.0, 40.0);
}

const fn type_style(size: f32, line_height: f32) -> TypeStyle {
    TypeStyle { size, line_height }
}

/// Dimensions des contrôles.
pub struct ControlH;

impl ControlH {
    pub const COMPACT: f32 = 28.0;
    pub const STANDARD: f32 = 32.0;
    pub const PRIMARY: f32 = 40.0;
    pub const SWITCH_W: f32 = 40.0;
    pub const SWITCH_H: f32 = 20.0;
}

/// Hauteurs de ligne des listes.
pub struct RowH;

impl RowH {
    pub const COMPACT: f32 = 32.0;
    pub const STANDARD: f32 = 40.0;
    pub const COMFORTABLE: f32 = 48.0;
    /// Ligne à deux niveaux de texte.
    pub const TALL: f32 = 60.0;
}

/// Ombre portée : flou et décalage vertical.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Elevation {
    pub blur: f32,
    pub offset_y: f32,
}

impl Elevation {
    /// Cartes et infobulles.
    pub const LOW: Self = Self::new(12.0, 4.0);
    /// Menus et panneaux flottants.
    pub const MEDIUM: Self = Self::new(24.0, 8.0);
    /// Boîtes de dialogue.
    pub const HIGH: Self = Self::new(32.0, 12.0);

    const fn new(blur: f32, offset_y: f32) -> Self {
        Self { blur, offset_y }
    }
}

/// Largeurs maximales des colonnes de contenu.
pub struct MaxWidth;

impl MaxWidth {
    pub const NARROW: f32 = 640.0;
    pub const CONTENT: f32 = 864.0;
    pub const WIDE: f32 = 1296.0;
}

/// Paliers de largeur, du plus étroit au plus large.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Breakpoint {
    Xs,
    Sm,
    Md,
    Lg,
    Xl,
    Xxl,
}

impl Breakpoint {
    pub const ALL: [Self; 6] = [Self::Xs, Self::Sm, Self::Md, Self::Lg, Self::Xl, Self::Xxl];

    pub const fn min_width(self) -> f32 {
        match self {
            Self::Xs => 320.0,
            Self::Sm => 480.0,
            Self::Md => 640.0,
            Self::Lg => 1024.0,
            Self::Xl => 1366.0,
            Self::Xxl => 1920.0,
        }
    }

    /// Palier le plus large atteint par `width` ; `Xs` en dessous de 320.
    pub fn of(width: f32) -> Self {
        Self::ALL
            .into_iter()
            .rev()
            .find(|breakpoint| width >= breakpoint.min_width())
            .unwrap_or(Self::Xs)
    }
}

/// Durées des transitions.
pub struct MotionDuration;

impl MotionDuration {
    /// Survol et appui.
    pub const MICRO: Duration = Duration::from_millis(80);
    /// Menus, interrupteurs et petites surfaces.
    pub const FAST: Duration = Duration::from_millis(140);
    /// Panneaux et boîtes de dialogue.
    pub const NORMAL: Duration = Duration::from_millis(200);
    /// Grands déplacements du chrome.
    pub const SLOW: Duration = Duration::from_millis(280);
}

/// Vitesse de rappel (par seconde) des éléments écartés par un glisser-déposer.
pub const SPRING_RATE: f32 = 18.0;

/// Départ vif, arrivée douce : apparitions et déplacements.
pub fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Départ et arrivée doux : passage d'un état stable à un autre.
pub fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (2.0 - 2.0 * t).powi(3) * 0.5
    }
}

/// Avance `current` vers `target` comme un ressort sur-amorti, sans rebond ni dépassement.
/// Le résultat ne dépend que du temps écoulé, pas du nombre d'images.
pub fn damped_spring_step(current: f32, target: f32, rate: f32, dt: f32) -> f32 {
    current + (target - current) * (1.0 - (-rate * dt.max(0.0)).exp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breakpoints_switch_exactly_at_their_minimum_width() {
        assert_eq!(
            Breakpoint::ALL.map(Breakpoint::min_width),
            [320.0, 480.0, 640.0, 1024.0, 1366.0, 1920.0]
        );
        for pair in Breakpoint::ALL.windows(2) {
            assert!(pair[0] < pair[1]);
            assert_eq!(Breakpoint::of(pair[1].min_width() - 0.5), pair[0]);
            assert_eq!(Breakpoint::of(pair[1].min_width()), pair[1]);
        }
        assert_eq!(Breakpoint::of(0.0), Breakpoint::Xs);
        assert_eq!(Breakpoint::of(5000.0), Breakpoint::Xxl);
    }

    #[test]
    fn easing_curves_are_bounded_monotonic_and_exact_at_the_midpoint() {
        for (ease, midpoint) in [
            (ease_out_cubic as fn(f32) -> f32, 0.875),
            (ease_in_out_cubic, 0.5),
        ] {
            assert_eq!([ease(-1.0), ease(0.0)], [0.0, 0.0]);
            assert_eq!([ease(1.0), ease(2.0)], [1.0, 1.0]);
            assert_eq!(ease(0.5), midpoint);
            let samples: Vec<f32> = (0..=100).map(|i| ease(i as f32 / 100.0)).collect();
            assert!(samples.windows(2).all(|pair| pair[0] <= pair[1]));
        }
    }

    #[test]
    fn damped_spring_never_overshoots_and_ignores_the_frame_rate() {
        let run = |frames: u32| {
            let dt = 0.2 / frames as f32;
            (0..frames).fold(0.0, |value, _| {
                let next = damped_spring_step(value, 100.0, SPRING_RATE, dt);
                assert!(value < next && next <= 100.0);
                next
            })
        };
        assert!((run(12) - run(24)).abs() < 0.01);
        assert_eq!(damped_spring_step(3.0, 10.0, SPRING_RATE, 0.0), 3.0);
        assert_eq!(damped_spring_step(3.0, 10.0, SPRING_RATE, -1.0), 3.0);
        assert_eq!(damped_spring_step(3.0, 10.0, SPRING_RATE, 60.0), 10.0);
    }
}
