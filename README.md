# Imagine

Navigateur web desktop écrit en Rust pour **macOS ARM64 (Apple Silicon)** et **Windows**, conçu autour d'un objectif prioritaire : **consommer le moins de RAM possible** tout en conservant le confort d'un navigateur quotidien (Google par défaut, YouTube, X/Twitter, Three.js / WebGL, onglets horizontaux et verticaux, thèmes clair et sombre).

## Installation

Téléchargez l’artefact correspondant à votre système. Les fichiers `.sha256` et `SHA256SUMS.txt` permettent de vérifier les téléchargements. [Release v0.1.3](https://github.com/YukihiraDeve/Chrome-rust/releases/tag/v0.1.3)

- **macOS 13 ou ultérieur (Apple Silicon)**. Ouvrez `Imagine-0.1.3-macos-arm64.dmg`, glissez `Imagine.app` dans `Applications`, puis ouvrez Imagine depuis ce dossier. Le bundle est signé ad hoc et non notarisé. Si Gatekeeper bloque l’ouverture et que vous avez vérifié l’empreinte du téléchargement, exécutez `xattr -cr /Applications/Imagine.app`, puis relancez Imagine.
- **Windows x64**. Lancez directement `Imagine-0.1.3-windows-x64.exe`, ou extrayez `Imagine-0.1.3-windows-x64.zip` et lancez `Imagine.exe` depuis le dossier extrait.

L’icône officielle s’affiche dans le Finder grâce à `assets/Imagine.icns` et dans l’Explorateur Windows grâce à `assets/imagine.ico`, intégrée à l’exécutable avec ses métadonnées de version.

## Première utilisation

L’assistant 100 % local s’ouvre au premier lancement. Il permet de choisir ses préférences, d’importer des données et d’accéder aux réglages du navigateur par défaut. Pour le rouvrir, saisissez `imagine://welcome` dans la barre d’adresse ou lancez Imagine avec `--onboarding`.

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
| `Alt + P` | Activer / fermer l'incrustation vidéo (Picture-in-Picture) |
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

# Créer et signer Imagine.app sur macOS
cargo run --release -p xtask -- bundle-macos

# Créer le DMG et son empreinte sur macOS ARM64
cargo run --release -p xtask -- package-macos

# Créer l’EXE, le ZIP et leurs empreintes sous Windows x64
cargo run --release -p xtask -- package-windows
```

Les commandes d’empaquetage réutilisent le binaire release présent dans `target/release/` ou le compilent s’il manque. Après une modification du navigateur, exécutez `cargo build --release -p imagine-app` avant de refaire le paquet. Les paquets et leurs fichiers `.sha256` sont générés dans `target/release/`.

## CI multi-plateforme (macOS ARM64 & Windows x64)

Le workflow CI exécute `cargo check --workspace`, `cargo test --workspace` et `cargo clippy --workspace --all-targets -- -D warnings` sur `macos-latest` et `windows-latest`. Il dépose les binaires de compilation dans les artefacts `imagine-macos-arm64` et `imagine-windows-x64`. [Workflow CI](.github/workflows/ci.yml)

Le workflow de release teste les deux plateformes et produit le DMG, l’EXE, le ZIP et leurs empreintes. Il publie la GitHub Release sur un tag `v*` correspondant à la version du workspace. Un lancement manuel sur une branche produit les artefacts téléchargeables depuis l’exécution du workflow. [Workflow de release](.github/workflows/release.yml)
