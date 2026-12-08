# Imagine

Navigateur web desktop écrit en Rust pour **macOS ARM64 (Apple Silicon)** et **Windows**, conçu autour d'un objectif prioritaire : **consommer le moins de RAM possible** tout en conservant le confort d'un navigateur quotidien (Google par défaut, YouTube, X/Twitter, Three.js / WebGL, onglets horizontaux et verticaux, thèmes clair et sombre).

## Architecture hybride (« Mix B + C »)

| Couche | Implémentation | Empreinte |
|---|---|---|
| **Coque UI & pages internes** (`imagine://newtab`, `imagine://history`, `imagine://bookmarks`, `imagine://passwords`, `imagine://downloads`, `imagine://import`, `imagine://memory`, `imagine://settings`) | Rendu GPU natif : `winit 0.30` + `wgpu 30` (Metal / DX12, `PowerPreference::LowPower`) + shaders WGSL SDF (2 passes anti-superposition) + `glyphon 0.12` (HiDPI) + menu clic droit natif/web | **0 WebView** (~16 Mo total au démarrage) |
| **Web complet (Option C)** | `wry 0.58` (`WKWebView` macOS / `WebView2` Windows) derrière `imagine-engine::TabRenderer`, environnement partagé unique, IPC audio/formulaires/scroll, bloqueur de traqueurs léger | Piloté par le gouverneur RAM |
| **Mode Lecture (Option B)** | Moteur Rust pur (`html5ever` + extraction d'article + rendu GPU natif) | 0 WebView, 0 JS (< 1 Mo par onglet) |
| **Recherche & stockage** | Suggestions Google en temps réel (`ureq`, thread worker debouncé) + historique SQLite FTS5 (`rusqlite` bundled, cache borné à 2 Mo) | Minimal |

## Optimisation RAM

- **Zéro allocation inutile** : page Nouvel onglet 100 % native GPU, restauration de session paresseuse (`Lifecycle::Lazy` pour tous les onglets inactifs au démarrage).
- **Cycle de vie strict** (`imagine-core::evaluate_memory_policy`) :
  - `Lazy` → `Live` → `Throttled` (30 s d'inactivité) → `Hibernated` (**destruction réelle de la WebView**, libération de la RAM, conservation de l'URL, du titre et de la position de scroll).
  - Plafond par défaut de **4 WebViews vivantes** (LRU, configurable dans `imagine://settings`).
  - Réaction automatique à la **pression mémoire OS** (`kern.memorystatus_vm_pressure_level` sur macOS, `GlobalMemoryStatusEx` sur Windows) + `gpu.trim_memory()`.
- **Protections de confort** : un onglet avec audio/vidéo en cours (YouTube…), capture média, téléchargement, formulaire en cours de saisie ou épinglé n'est jamais hiberné intempestivement.
- **Moniteur intégré** : tapez `imagine://memory` (ou `Cmd/Ctrl + Shift + M`) pour inspecter la RAM en direct (`phys_footprint` sur macOS, `PrivateUsage` sur Windows) et épingler ou hiberner un onglet en un clic.

## Raccourcis clavier

| Raccourci | Action |
|---|---|
| `Cmd/Ctrl + L`, `Cmd/Ctrl + K` ou `F6` | Ouvrir l'Omnibox (URL pré-sélectionnée) |
| `Cmd/Ctrl + T` / `Cmd/Ctrl + Shift + T` | Nouvel onglet / Rouvrir le dernier onglet fermé |
| `Cmd/Ctrl + W` | Fermer l'onglet actif |
| `Ctrl + Tab` / `Ctrl + Shift + Tab` (ou `Cmd + ⌥ + →` / `←`) | Onglet suivant / précédent |
| `Cmd/Ctrl + 1..8` / `Cmd/Ctrl + 9` | Onglet 1..8 / Dernier onglet |
| `Cmd/Ctrl + R` ou `F5` | Recharger |
| `Cmd + ←` / `→`, `Cmd/Ctrl + [` / `]` ou `Alt + ←` / `→` | Précédent / Suivant |
| `Cmd/Ctrl + F` (ou `Ctrl + F` sur macOS) | Rechercher dans la page |
| `Cmd/Ctrl + G` / `Cmd/Ctrl + Shift + G` (ou `↵` / `Shift+↵`) | Résultat suivant / précédent |
| `Cmd/Ctrl + D` | Ajouter / retirer des favoris (`☆` / `★`) |
| `Cmd + Y` (macOS) / `Ctrl + H` ou `Ctrl + Y` (Windows) | Ouvrir l'historique (`imagine://history`) |
| `Cmd/Ctrl + Shift + B` | Ouvrir les favoris (`imagine://bookmarks`) |
| `Cmd/Ctrl + Shift + P` | Ouvrir les mots de passe (`imagine://passwords`) |
| `Cmd/Ctrl + Shift + J` | Ouvrir les téléchargements (`imagine://downloads`) |
| `Cmd/Ctrl + ,` | Ouvrir les réglages (`imagine://settings`) |
| `Cmd/Ctrl + +` / `-` / `0` | Zoomer / dézoomer / réinitialiser à 100 % |
| `Cmd/Ctrl + B` ou `Cmd/Ctrl + Shift + S` | Basculer onglets horizontaux ↔ verticaux |
| `Cmd/Ctrl + Shift + R` | Basculer WebView ↔ Mode Lecture (Rust pur) |
| `Cmd/Ctrl + Shift + M` | Ouvrir `imagine://memory` |
| `Cmd/Ctrl + A` / `C` / `X` / `V`, `⌥/Ctrl + ⌫` | Tout sélectionner, copier, couper, coller, effacer un mot |
| `Cmd + Q` (macOS) | Quitter proprement (sauvegarde session) |
| `↑` `↓` / `Tab` / `↵` / `Esc` | Naviguer, compléter, valider ou fermer |

## Compilation & exécution

```bash
# Vérifier & tester tout le workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# Lancer Imagine en release (optimisé LTO + strip)
cargo run --release -p imagine-app

# Ouvrir directement une URL
cargo run --release -p imagine-app -- --url https://www.google.com

# Smoke-test GPU + mesure RAM au démarrage
cargo run --release -p imagine-app -- --smoke-test

# Benchmark RAM (comparatif Chrome si lancé)
cargo run --release -p xtask -- bench-ram

# Empaqueter Imagine.app sur macOS ARM64
cargo run --release -p xtask -- bundle-macos
```

## CI multi-plateforme (macOS ARM64 & Windows x64)

Le workflow [`.github/workflows/ci.yml`](.github/workflows/ci.yml) exécute `cargo check`, `cargo test`, `cargo clippy -- -D warnings` et publie les binaires release (`imagine-macos-arm64` et `imagine-windows-x64.exe`) sur `macos-14` et `windows-latest`.
