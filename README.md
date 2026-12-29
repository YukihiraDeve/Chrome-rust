# Imagine

Imagine est un navigateur de bureau en Rust pour **macOS sur Apple Silicon** et **Windows x64**. Son interface et ses pages internes sont rendues nativement par le GPU. Les sites s’ouvrent dans le moteur Web du système, avec un budget de mémoire partagé entre les fenêtres.

Version du workspace et des paquets documentés **0.5.13**. [Versions publiées](https://github.com/YukihiraDeve/Chrome-rust/releases)

## Installation

Téléchargez le paquet de votre plateforme et son fichier `.sha256`. Comparez les empreintes avec `shasum -a 256 <fichier>` sur macOS ou `Get-FileHash <fichier> -Algorithm SHA256` dans PowerShell. La publication fournit aussi `SHA256SUMS.txt`.

- **macOS 13 ou ultérieur, Apple Silicon.** Ouvrez `Imagine-0.5.13-macos-arm64.dmg`, glissez `Imagine.app` dans `Applications`, puis ouvrez-le depuis ce dossier. Le bundle est signé ad hoc et non notarisé. Si Gatekeeper bloque l’ouverture après vérification de l’empreinte, la procédure du projet utilise `xattr -cr /Applications/Imagine.app` avant la relance.
- **Windows x64.** Lancez `Imagine-0.5.13-windows-x64.exe` directement ou extrayez `Imagine-0.5.13-windows-x64.zip` et lancez `Imagine.exe`. Le moteur Web requiert le runtime Microsoft Edge WebView2.

## Fonctionnalités

- **Premier lancement local.** L’assistant guide l’import, le choix du thème et du moteur de recherche, puis propose d’ouvrir les réglages du navigateur par défaut. Il est navigable au clavier, s’adapte aux petites fenêtres par défilement et reste accessible via `imagine://welcome` ou l’option `--onboarding`.
- **Fenêtres et onglets.** Dispositions horizontale compacte flottante (Liquid Glass avec slider de transparence, onglets auto-masqués révélés au bord haut ou via `Mod+Maj+E`, barre réduite à une pastille affichant le domaine au défilement ou après trois secondes sans mouvement sur une page web ou en mode Lecture), horizontale classique (onglets masqués par défaut hors Vue partagée, révélés au survol du bord supérieur) et verticale, **Vue partagée (Split View)** de 2 à 4 panneaux (`2 colonnes`, `2 lignes`, `3 colonnes`, `1 + 2`, `Grille de 4`) avec onglets groupés, glisser-déposer vers les bords, séparateurs redimensionnables aimantés (`⅓`, `½`, `⅔`) et multi-groupes persistés en session, glisser-déposer entre fenêtres, onglets épinglés, fenêtres privées, réouverture des onglets fermés et restauration de session. En disposition classique, la barre d’adresse suit les onglets lorsqu’ils se masquent ou se révèlent. L’interrupteur **Masquer automatiquement les onglets** est accessible dans **Personnaliser Imagine**, **Paramètres > Apparence** et le **menu ⋯**. Ce choix est mémorisé. En mode compact, un mouvement réaffiche la barre réduite par inactivité. Après un défilement, survolez la pastille pour la déployer. La recherche dans la page et la proposition d’enregistrement du mot de passe apparaissent en bas de la fenêtre. Le thème suit le système ou se règle manuellement. L’accent et la barre d’outils sont personnalisables. Les dispositions d’onglets affichent l’icône du site ou une initiale de repli quand aucune icône utilisable n’est disponible.
- **Omnibox.** La barre d’adresse combine les URL, l’historique, les recherches récentes locales et les suggestions Google lorsqu’elles sont activées. Google est le moteur par défaut. Bing, DuckDuckGo, Qwant et Ecosia sont aussi disponibles. Les recherches récentes et les suggestions réseau sont désactivées en fenêtre privée.
- **Navigation et vidéo.** WebView système pour les sites et les applications Web, recherche dans la page, zoom, impression, outils de développement et mode Lecture pour les articles. L’incrustation vidéo PiP reste visible en changeant d’onglet, se déplace en glissant la vidéo, se redimensionne par les bords ou les coins, et peut être détachée dans une fenêtre vidéo autonome indépendante du navigateur.
- **Orthographe.** Le clic droit sur un mot mal orthographié dans un champ Web affiche les suggestions du correcteur du système quand la langue est disponible. Un clic sur une suggestion remplace le mot dans le champ.
- **Vie privée.** Le bloqueur léger de traqueurs et de publicités est activé par défaut. Les paramètres proposent aussi HTTPS, Do Not Track, le blocage des cookies tiers et l’effacement des données de navigation. L’effacement de l’historique ou des données de navigation demande confirmation. Les fenêtres privées utilisent le mode privé de la WebView et leurs visites sont exclues de l’historique et de la sauvegarde de session.
- **Gestionnaires intégrés.** Favoris avec dossiers, recherche et réorganisation, historique SQLite avec recherche plein texte qui tient compte de la ponctuation (`c++`, `a.com`), téléchargements (ouverture, affichage dans le dossier, relance et retrait) et coffre local chiffré avec ChaCha20-Poly1305. L’import accepte des profils détectés, des favoris HTML, des mots de passe CSV et des fichiers de cookies. Les types de données importables varient selon la source. La suppression d’un mot de passe, de favoris sélectionnés ou d’un dossier non vide demande confirmation.
- **Accessibilité et animations.** L’interface et les pages internes sont parcourables au clavier (`Tab` / `Maj+Tab` avec défilement automatique, `Entrée` / `Espace`, `Échap`, infobulles accessibles et contraste vérifié en clair et en sombre). Les transitions (menus, omnibox, dialogues, toasts flottants en haut, interrupteurs, onglets et pages internes) respectent le réglage système de réduction des animations et reviennent à 0 image/s au repos.
- **Extensions et catalogue intégré.** Trois niveaux d’extensions gérés localement. Les extensions sont totalement désactivées et non modifiables en fenêtre privée, et un stockage illisible passe en lecture seule pour préserver le fichier existant.
  - [Créer et tester une extension, puis la proposer dans l’Imagine Store](docs/extensions.md) · [Exemple de thème](examples/extensions/mon-theme.imagine-ext) · [Exemple JavaScript et CSS](examples/extensions/mv3/)
  - **Niveau 1 — Extensions déclaratives (`.imagine-ext`)** : personnalisation sans code (thème, couleur d’accent, mots-clés de recherche HTTPS dans l’Omnibox, masquage d’éléments simples `#id`/`.classe` sur origines HTTPS exactes), validées strictement et persistées dans un stockage dédié du profil normal.
  - **Niveau 2 — WebExtensions Manifest V3 locales (expérimentales)** : import d’un `manifest.json` local pour les `content_scripts` isolés (JS/CSS locaux) sur origines HTTPS exactes (tous ports HTTPS), avec calcul et revérification d’empreinte SHA-256 avant chargement natif (`WKWebView` sur macOS, `WebView2` sur Windows) et avertissement explicite des fonctionnalités non prises en charge.
  - **Niveau 3 — Catalogue intégré hors ligne (Imagine Store)** : catalogue embarqué dans Imagine (apparence, recherche, confort) fonctionnant entièrement hors ligne avec vérification d’intégrité SHA-256 à l’inspection et avant écriture, consentement explicite de l’utilisateur pour chaque installation et chaque mise à jour vérifiée livrée avec le navigateur.
  - **Imports et désinstallation.** Si un import local reprend l’identifiant d’une entrée du catalogue avec un contenu différent, Imagine signale le conflit et conserve l’import. Un ancien manifeste sans provenance doit correspondre exactement au paquet vérifié pour apparaître comme installé. Pour réimporter une WebExtension MV3 de même nom, retirez d’abord la précédente. Imagine vérifie puis supprime sa copie du profil et conserve vos fichiers d’origine. Si la vérification échoue, Imagine conserve la copie et affiche un avertissement. Chaque registre d’extensions passe indépendamment en lecture seule s’il est illisible.
- **Pages locales.** Les raccourcis, le menu contextuel et les commandes vidéo fonctionnent sur les pages `file:` et `about:blank` lorsque le moteur confirme l’identité du document principal.
- **Profil de secours Windows.** Si Imagine ne peut pas vérifier les extensions du profil WebView2 normal, les nouveaux onglets non privés utilisent un profil persistant séparé, sans extensions. **Effacer les données** couvre les deux profils persistants.
- **Mises à jour.** Imagine vérifie les versions au démarrage et depuis **Aide → À propos d’Imagine**. À la demande de l’utilisateur, il récupère le paquet adapté sur les hôtes GitHub autorisés via HTTPS, vérifie son SHA-256 avant la préparation de l’installation et relance l’application après remplacement. Le bundle macOS ou le dossier de l’exécutable Windows doit être accessible en écriture.

## Pages internes

| Adresse | Utilisation |
| --- | --- |
| `imagine://newtab` | Rechercher, saisir une URL et gérer les raccourcis de la page d’accueil |
| `imagine://settings` | Régler l’apparence, la recherche, la confidentialité et la mémoire, ou consulter **À propos d’Imagine** |
| `imagine://bookmarks` | Rechercher, organiser et déplacer les favoris et leurs dossiers |
| `imagine://history` | Consulter et rechercher les visites, supprimer des entrées |
| `imagine://passwords` | Gérer le coffre local et importer des mots de passe |
| `imagine://downloads` | Suivre les téléchargements et ouvrir les fichiers ou leurs dossiers |
| `imagine://extensions` | Gérer les extensions installées, importer un fichier `.imagine-ext` ou `manifest.json` MV3, parcourir le catalogue intégré et appliquer les mises à jour vérifiées |
| `imagine://import` | Transférer les données depuis un navigateur détecté ou un fichier |
| `imagine://memory` | Inspecter la mémoire et le cycle de vie des onglets, les protéger ou les hiberner |
| `imagine://welcome` | Rouvrir l’assistant de bienvenue |

`imagine://parametres`, `imagine://favoris`, `imagine://store` et `imagine://catalogue` sont aussi reconnus (`imagine://store` et `imagine://catalogue` ouvrent directement le catalogue intégré).

## Architecture du workspace

La fenêtre et la boucle d’événements reposent sur winit. La coque et les pages internes utilisent wgpu avec Metal ou DirectX 12, des quads WGSL et le moteur de texte glyphon. Le rendu peut composer un menu dans une seconde passe GPU ou l’afficher dans une fenêtre au-dessus de la WebView. Le même logo étoile sert aux onglets internes, aux réglages et à **À propos d’Imagine**.

| Crate | Responsabilité |
| --- | --- |
| `imagine-app` | Exécutable, coordination des fenêtres et des onglets, routage des événements, raccourcis et mises à jour |
| `imagine-core` | État du navigateur, paramètres, types partagés, classification des URL et politique mémoire |
| `imagine-engine` | Interface `TabRenderer`, navigation, événements, géométrie et modèle de document Lecture |
| `imagine-engine-webview` | Intégration de wry, WKWebView sur macOS et WebView2 sur Windows, avec IPC et filtrage |
| `imagine-engine-reader` | Chargement et extraction d’articles en Rust avec html5ever pour le mode Lecture |
| `imagine-gpu` | Surfaces wgpu, pipelines de quads, textures et texte, gestion des caches de rendu |
| `imagine-platform` | Fenêtrage et services du système, mesure mémoire, presse-papiers, coffre OS et orthographe |
| `imagine-search` | Suggestions et classement de l’Omnibox dans un worker avec temporisation |
| `imagine-storage` | SQLite et FTS5, recherches récentes, favoris, coffre, paramètres, session et imports |
| `imagine-ui` | Mise en page, menus, pages internes, listes de dessin et zones interactives testables sans fenêtre |
| `xtask` | Mesure de la RAM, bundle macOS et empaquetage des distributions |

Le profil local se trouve dans `~/Library/Application Support/Imagine` sur macOS et `%LOCALAPPDATA%\Imagine` sur Windows. Il contient notamment `history.sqlite3`, les réglages, la session et la clé locale du coffre.

## Stratégie mémoire

- Les pages internes et le mode Lecture fonctionnent sans WebView. La restauration de session crée les vues Web à la demande lorsque les onglets deviennent actifs.
- Le gouverneur maintient un budget global réglable de **deux WebViews vivantes par défaut**. Il réévalue le budget dès qu’une création le dépasse et choisit en priorité les onglets éligibles les moins récemment actifs. Cette passe respecte la grâce de **60 secondes** après la dernière activité, les onglets actifs de chaque fenêtre, le PiP, l’audio, la capture et les téléchargements. Un formulaire modifié ou un onglet épinglé est aussi protégé en pression normale. En mode Éco, le budget passe à une WebView, la grâce à 5 secondes et le délai de veille à une minute. En cas de pression mémoire critique, le système peut ignorer la grâce et la protection des onglets épinglés ou modifiés. Les onglets avec audio, capture ou téléchargement restent protégés.
- Un onglet inactif peut être bridé au prochain passage du gouverneur. Il devient éligible à l’hibernation temporelle après **5 minutes** par défaut, comptées à partir de sa sortie du premier plan. L’hibernation détruit la WebView et conserve les informations nécessaires pour rouvrir l’onglet, dont le titre et le défilement. Au réveil, l’onglet rouvre l’URL native complète si le moteur la fournit, routes d’application monopage (SPA) comprises, sinon la dernière URL enregistrée. La passe périodique vérifie aussi la pression mémoire du système toutes les cinq secondes.
- **Pages sensibles.** Une heuristique locale, fondée sur l’URL seule (hôte, routes y compris SPA, marqueurs de requête) et sans accès réseau, reconnaît certaines pages de paiement, de banque, d’administration et d’identité. Imagine ne bride pas les pages reconnues et empêche leur mise en veille, même sur demande manuelle ou en cas de pression mémoire critique. `imagine://memory` les signale par un badge **Sensible**. La détection est heuristique et ne couvre pas toutes les pages sensibles.
- Sous Windows, si Imagine et ses sous-processus utilisent au moins **1 Gio** de mémoire privée, dont **256 Mio** ou plus pour les processus web, Imagine peut mettre en veille anticipée l’onglet éligible le moins récemment utilisé. Ce mécanisme respecte les protections des onglets et attend au moins 15 secondes entre deux interventions. La consommation peut dépasser ce seuil, notamment si seule la vidéo en cours est ouverte.
- Le moniteur intégré affiche la mémoire de l’application et de ses sous-processus Web. Il utilise `phys_footprint` sur macOS et `PrivateUsage` sur Windows. La mémoire affichée par onglet est une estimation à partir de la mémoire Web totale.
- SQLite utilise un cache d’environ 2 Mio. La purge de l’historique au démarrage parcourt les lignes par lots de 1 000, en gardant seulement les identifiants à supprimer du lot. Un checkpoint passif consolide le journal WAL après les imports et à la fermeture.
- Le rendu crée les éléments graphiques et interactifs des lignes de favoris visibles, tout en conservant la hauteur du défilement et l’ordre de dépôt. La fenêtre choisit le mode d’overlay avant la construction normale de la scène, libère les listes de dessin après soumission et redimensionne les surfaces quand leur taille physique change. Chaque surface réutilise les textes déjà mis en page et conserve au maximum 32 emplacements de texte après une purge mémoire. Le retrait de la texture étoile se fait indépendamment des caches de texte et du pipeline GPU.

## Raccourcis clavier

`Mod` désigne `Cmd` sur macOS et `Ctrl` sur Windows. `Maj` désigne la touche Shift.

| Raccourci | Action |
| --- | --- |
| `Mod+L`, `Mod+K` ou `F6` | Ouvrir l’Omnibox et sélectionner l’adresse |
| `Mod+T` / `Mod+Maj+T` | Créer un onglet / rouvrir le dernier onglet fermé |
| `Mod+N` / `Mod+Maj+N` | Ouvrir une fenêtre / une fenêtre privée |
| `Mod+W` | Fermer l’onglet actif |
| `Ctrl+Tab` / `Ctrl+Maj+Tab`, ou `Cmd+Option+→` / `←` sur macOS | Passer à l’onglet suivant / précédent |
| `Mod+1` à `Mod+8`, `Mod+9` | Activer l’onglet numéroté / le dernier onglet |
| `Mod+R` ou `F5` | Recharger la page |
| `Mod+[` / `Mod+]`, `Alt+←` / `→`, ou `Cmd+←` / `→` sur macOS | Page précédente / suivante |
| `Mod+F` ou `Ctrl+F` sur macOS | Rechercher dans la page |
| `Mod+G` / `Mod+Maj+G`, ou `Entrée` / `Maj+Entrée` dans la recherche | Occurrence suivante / précédente |
| `Mod++` ou `Mod+=`, `Mod+-`, `Mod+0` | Agrandir, réduire ou réinitialiser le zoom |
| `Mod+B`, ou `Ctrl+Maj+S` sur Windows | Basculer entre onglets horizontaux et verticaux |
| `Mod+Maj+E` | Épingler ou masquer automatiquement les onglets en disposition compacte |
| `Option+Cmd+D` sur macOS, `Ctrl+Alt+D` sur Windows | Ouvrir le menu « Diviser l’écran » ou regrouper les onglets sélectionnés en Vue partagée |
| `Mod+Maj+R` | Basculer en mode Lecture ou revenir au Web |
| `Alt+P` | Activer ou fermer l’incrustation vidéo |
| `Mod+D` / `Mod+Maj+D` | Ajouter ou gérer le favori de la page / ajouter tous les onglets aux favoris |
| `Mod+Maj+B` | Changer le mode d’affichage de la barre des favoris |
| `Cmd+Option+B` sur macOS, `Ctrl+Maj+O` sur Windows | Ouvrir le gestionnaire de favoris |
| `Mod+Y` ou `Ctrl+H` sur Windows | Ouvrir l’historique |
| `Cmd+Option+L` ou `Cmd+Maj+J` sur macOS, `Ctrl+J` sur Windows | Ouvrir les téléchargements |
| `Mod+Maj+P` | Ouvrir le gestionnaire de mots de passe |
| `Mod+,` | Ouvrir les paramètres |
| `Mod+Maj+M` / `Mod+Maj+K` | Ouvrir le moniteur mémoire / hiberner les onglets d’arrière-plan éligibles |
| `Mod+Maj+Retour arrière` ou `Mod+Maj+Suppr` | Demander confirmation, puis effacer les données de navigation |
| `Mod+P` / `Mod+S` | Imprimer / enregistrer la page |
| `Cmd+Maj+S` sur macOS | Capturer la page |
| `F12`, `Cmd+Option+I/J/C` sur macOS ou `Ctrl+Maj+I/J/C` sur Windows | Basculer les outils de développement |
| `Cmd+Option+U` sur macOS, `Ctrl+U` sur Windows | Afficher le code source |
| `Alt+Maj+I` | Signaler un problème |
| `Cmd+Q` sur macOS | Quitter Imagine |
| `F10` (ou `Alt+F` sur Windows) | Ouvrir ou fermer le menu ⋯ (sauf si la page Web utilise `F10`) |
| `↑` / `↓`, `←` / `→`, `Tab`, `Début` / `Fin`, `Page↑` / `Page↓`, `Entrée` / `Espace`, `Échap` | Parcourir le menu ⋯ et les menus contextuels, activer une entrée ou fermer (`←` / `→` servent aux sous-menus du menu ⋯) |
| `Échap`, `Tab` ou `←` / `→`, `Entrée` / `Espace` | Dans une confirmation : annuler, changer de bouton, activer le bouton sélectionné (**Annuler** par défaut) |
| `Tab` / `Maj+Tab`, `Entrée` / `Espace`, `Page↑` / `Page↓`, `Début` / `Fin` | Parcourir la coque, les pages internes et l’assistant au clavier (avec défilement automatique) et activer le contrôle sélectionné |
| `↑` / `↓`, `Tab`, `Entrée`, `Échap` | Parcourir les suggestions, compléter, valider ou fermer selon le contexte |
| `Mod+A` / `C` / `X` / `V` | Sélectionner tout, copier, couper ou coller dans les champs |
| `←` / `→`, `Début` / `Fin`, `Retour arrière` / `Suppr` | Déplacer le curseur ou supprimer du texte dans les champs |
| `Option+Retour arrière` sur macOS, `Ctrl+Retour arrière` sur Windows | Effacer le mot précédent |

## Compiler et tester

Installez Rust stable avec Cargo et Clippy. Sur macOS, installez les outils en ligne de commande de Xcode. Sur Windows x64, utilisez la chaîne MSVC avec les outils C++ et le SDK Windows.

```bash
cargo fmt --all -- --check
cargo check --workspace --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release -p imagine-app
cargo run --release -p imagine-app -- --url https://example.org
cargo run --release -p imagine-app -- --smoke-test
```

Le test de démarrage `--smoke-test` ouvre une fenêtre, initialise le rendu et affiche un relevé mémoire. Le profil de compilation release active la LTO fine et retire les symboles. Avec le sysroot, le compilateur C et le SDK MSVC configurés sur la machine hôte, le contrôle Windows x64 en compilation croisée s’exécute ainsi.

```bash
cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings
```

### Mesurer la mémoire

```bash
cargo run --release -p xtask -- bench-ram
cargo run --release -p xtask -- bench-ram --csv ram.csv
cargo run --release -p xtask -- bench-ram --launch-imagine --duration-secs 15 --csv demarrage.csv
```

Le mode comparatif affiche le relevé de `xtask` et agrège les processus Imagine et Chrome détectés par `ps`. Le lancement instrumenté requiert `ps` et un binaire `imagine-app` déjà compilé. Il rapporte le dernier échantillon et le pic RSS du processus principal. Pour la mémoire des sous-processus Web sur les deux plateformes, utilisez le moniteur intégré.

### Empaqueter une version

```bash
# macOS ARM64
cargo run --release -p xtask -- bundle-macos
cargo run --release -p xtask -- package-macos

# Windows x64
cargo run --release -p xtask -- package-windows
```

Les commandes réutilisent le binaire release de `target/release/` ou le compilent s’il manque sur la plateforme cible. Après un changement de code, exécutez `cargo build --release -p imagine-app` avant de réempaqueter. `bundle-macos` crée et signe ad hoc `Imagine.app`, `package-macos` crée le DMG et `package-windows` produit l’EXE autonome et le ZIP. Les artefacts et leurs empreintes sont déposés dans `target/release/`. Les ressources `assets/Imagine.icns` et `assets/imagine.ico` fournissent les icônes du Finder et de l’Explorateur.

## CI et publications

- **CI.** Les pushes sur `main` et les pull requests lancent `cargo fmt --all -- --check`, `cargo check`, les tests et Clippy strict, tous avec `--locked` sauf le format, sur `macos-latest` et `windows-latest`. Après validation, les binaires release sont disponibles dans les artefacts `imagine-macos-arm64` et `imagine-windows-x64`. [Workflow CI](.github/workflows/ci.yml)
- **Release.** Faites correspondre le tag `v<version>` à la version du workspace dans `Cargo.toml`. Le workflow valide d’abord que le tag correspond exactement à la version du workspace, reteste les deux plateformes, génère les paquets, vérifie les empreintes et publie le DMG, l’EXE, le ZIP et `SHA256SUMS.txt` sur GitHub Releases. Un lancement manuel sur une branche produit les paquets dans les artefacts du workflow. [Workflow de release](.github/workflows/release.yml)
