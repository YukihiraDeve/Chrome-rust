# Créer une extension Imagine

Une extension déclarative `.imagine-ext` est un fichier JSON qui personnalise Imagine. Commencez par ce format pour changer l’apparence, ajouter un mot-clé de recherche ou masquer des éléments sur un site. Si vous devez exécuter du JavaScript ou appliquer votre propre CSS dans une page, Imagine accepte aussi un sous-ensemble expérimental de Manifest V3 (MV3), en import local. L’Imagine Store est le catalogue déclaratif livré avec le navigateur.

## Votre première extension

1. Dans un éditeur de texte, créez `mon-theme.imagine-ext` en UTF-8 sans BOM. Copiez le JSON ci-dessous ou téléchargez le fichier d’exemple depuis la vue **Raw** sur GitHub. Vérifiez que l’éditeur n’ajoute pas `.txt` au nom. [Fichier `examples/extensions/mon-theme.imagine-ext`](../examples/extensions/mon-theme.imagine-ext)

   ```json
   {"id":"mon-theme","name":"Mon thème","version":"1.0.0","description":"Active le thème sombre et un accent framboise.","theme":"Dark","accent":"Raspberry"}
   ```

2. Dans une fenêtre normale d’Imagine, notez votre apparence actuelle. Pour voir le changement, partez d’un thème clair avec un accent différent et désactivez les autres extensions d’apparence si nécessaire.
3. Saisissez `imagine://extensions` dans la barre d’adresse. Dans **Installées**, cliquez sur **+ Ajouter un fichier** et choisissez `mon-theme.imagine-ext`. Lisez les permissions affichées et cliquez sur **Installer**. L’extension apparaît comme **Activée**.
4. Vérifiez que l’interface d’Imagine devient sombre et que ses accents prennent la couleur framboise. Cliquez sur l’interrupteur de l’extension pour retrouver l’apparence précédente, puis réactivez-la pour revoir l’effet.
5. Pour retirer l’extension, cliquez sur **Supprimer** (ou **✕** sur une carte étroite) et confirmez. Le fichier source reste à votre disposition.

Pour mettre à jour un import local, gardez son `id`, passez par exemple sa `version` à `1.0.1`, puis supprimez l’ancienne installation et importez le fichier modifié. Modifier le fichier seul ne change pas la copie installée. Une installation déclarative locale avec le même `id` bloque le nouvel import, même si sa version est supérieure.

## Le format déclaratif `.imagine-ext`

Utilisez un objet JSON de 64 Kio au plus, sans commentaire ni virgule finale. Les clés inconnues sont refusées, y compris dans `search` et `hide`. Renseignez `id`, `name` et `version`, ainsi qu’au moins un effet parmi `theme`, `accent`, `search` et une liste `hide` non vide.

| Clé | Valeur acceptée |
| --- | --- |
| `id` | De 2 à 48 caractères parmi `a-z`, `0-9` et `-`. Le tiret est interdit au début, à la fin et en double. Chaque extension installée a son propre identifiant. |
| `name` | Nom non vide de 60 caractères au plus, sans espace aux extrémités. |
| `version` | Trois nombres `x.y.z` de 1 à 9 chiffres chacun, sans zéro initial sauf `0`. Exemple valide `1.0.0`. |
| `description` | Texte facultatif de 280 caractères au plus. Les caractères de contrôle et certains caractères invisibles sont refusés dans le nom et la description. |
| `theme` | `System`, `Light` ou `Dark`. |
| `accent` | `Rust`, `Blue`, `Green`, `Purple`, `Raspberry` ou `Graphite`. |
| `search` | Un objet avec `keyword` et `url`. |
| `hide` | Une liste d’objets avec `origin` et `selectors`. |

Imagine accepte jusqu’à 20 installations déclaratives par profil. Pour le thème comme pour l’accent, la dernière extension active qui définit le champ l’emporte. Le format déclare des effets prédéfinis, sans JavaScript ni CSS libre. [Validateur déclaratif](../crates/imagine-core/src/extensions.rs)

### Ajouter un mot-clé de recherche

Enregistrez cet exemple dans `recherche-wiki.imagine-ext`, puis importez-le comme le thème.

```json
{"id":"recherche-wiki","name":"Recherche Wikipédia","version":"1.0.0","search":{"keyword":"imw","url":"https://fr.wikipedia.org/w/index.php?search=%s"}}
```

Saisissez `imw système solaire` dans la barre d’adresse et validez avec Entrée sans choisir de suggestion. Imagine encode `système solaire` comme valeur du paramètre et l’envoie à `fr.wikipedia.org`. Le raccourci demande du texte après le mot-clé, dans la limite de 256 caractères pour la requête normalisée.

Choisissez un mot-clé de 2 à 16 lettres ASCII minuscules ou chiffres, commençant par une lettre et distinct des mots-clés des autres extensions actives. Le modèle d’URL fait au plus 512 octets. Utilisez un domaine HTTPS complet en ASCII minuscule, sans port ni identifiants. Placez `%s` une seule fois, comme valeur entière d’un paramètre après `?`, par exemple `?q=%s`. Les fragments `#` sont interdits et les autres `%` doivent faire partie d’un encodage `%HH` valide.

### Masquer un élément

Enregistrez cet exemple dans `wiki-epure.imagine-ext`. Après l’import, ouvrez de nouveau un article sur `https://fr.wikipedia.org` et vérifiez que le pied de page disparaît si la page contient un élément de classe `mw-footer-container`. Désactivez l’extension et rechargez la page pour comparer.

```json
{"id":"wiki-epure","name":"Wiki épuré","version":"1.0.0","hide":[{"origin":"https://fr.wikipedia.org","selectors":[".mw-footer-container"]}]}
```

Indiquez une origine exacte `https://domaine`, sans slash final, chemin, port ni joker. Un autre sous-domaine demande sa propre règle. Les adresses IP, les domaines internes et le punycode sont refusés. Le masquage s’applique au port HTTPS par défaut. Vous pouvez déclarer jusqu’à 16 origines distinctes et 32 sélecteurs distincts par origine. Chaque sélecteur fait au plus 64 caractères et commence par `#` (un identifiant HTML) ou `.` (une classe HTML). Le nom commence par une lettre ASCII ou `_`, puis accepte aussi les chiffres et les tirets. Les espaces, les combinaisons comme `div .classe` et les pseudo-classes comme `:hover` sont refusés.

## Créer une WebExtension MV3 locale

Avant de commencer, vérifiez que vous disposez de **macOS 15.4 ou ultérieur** ou, sous Windows, du **runtime WebView2 120.0.2210.55 ou ultérieur**. Ces versions minimales concernent les WebExtensions MV3. Vous pouvez utiliser les extensions déclaratives sur les autres versions prises en charge par Imagine.

Créez un dossier contenant les trois fichiers ci-dessous. Vous pouvez aussi récupérer le dossier `examples/extensions/mv3/` en téléchargeant le ZIP du dépôt, puis en le décompressant. Conservez les fichiers ensemble. [Exemple MV3 dans le dépôt](../examples/extensions/mv3/)

`manifest.json`

```json
{
  "manifest_version": 3,
  "name": "Exemple Imagine MV3",
  "version": "1.0.0",
  "description": "Ajoute un bandeau discret sur https://example.org (exemple minimal de content script).",
  "content_scripts": [
    {
      "matches": ["https://example.org/*"],
      "js": ["content.js"],
      "css": ["content.css"],
      "run_at": "document_idle"
    }
  ]
}
```

`content.js`

```js
// Content script d'exemple : s'exécute dans un monde isolé sur https://example.org/*.
(() => {
  const banner = document.createElement("div");
  banner.className = "imagine-example-banner";
  banner.textContent = "Extension d'exemple Imagine active";
  document.body.prepend(banner);
})();
```

`content.css`

```css
.imagine-example-banner {
  padding: 4px 8px;
  font: 12px sans-serif;
  background: #e8f0fe;
  color: #1a3a6b;
}
```

Dans une fenêtre normale, ouvrez `imagine://extensions` → **Installées** → **+ Ajouter un fichier** et sélectionnez précisément `manifest.json` dans le dossier décompressé. Le consentement indique les sites auxquels le script accède. Un script isolé peut lire et modifier le contenu de ces pages, y compris les formulaires. Après confirmation, ouvrez `https://example.org/` dans un nouvel onglet. Le bandeau **Extension d’exemple Imagine active** doit apparaître en haut de la page. Pour vérifier le retrait, supprimez l’extension dans **Installées** et ouvrez de nouveau la page.

Imagine copie le manifeste canonique et les ressources dans le profil et calcule une empreinte SHA-256 qui sert d’identifiant. Il vérifie la copie avant le chargement natif. Pour mettre à jour l’exemple, modifiez les sources, augmentez `version`, supprimez l’extension installée de même nom et réimportez le nouveau `manifest.json`. Imagine conserve les sources et supprime la copie du profil après vérification. Si la vérification échoue, il laisse la copie sur disque et affiche un avertissement.

### Ce qu’Imagine valide

- **Manifeste.** `manifest_version` vaut le nombre `3`. `name` est obligatoire (75 caractères au plus, sans espace aux extrémités) et `description` est facultative (280 caractères au plus). Les chaînes localisées `__MSG_…__` sont refusées pour ces deux champs. `version` contient de 1 à 4 nombres de `0` à `65535` séparés par des points, sans zéro initial sauf `0`.
- **Scripts de contenu.** Déclarez de 1 à 8 entrées `content_scripts`. Chacune fournit une liste `matches` non vide et au moins un fichier `js` ou `css`. `exclude_matches` est facultatif. Chaque liste de motifs et chaque liste `js` ou `css` contient au plus 16 entrées. `run_at` accepte `document_start`, `document_end` et `document_idle` (par défaut). Le contexte est le cadre principal, en monde `ISOLATED`. `all_frames`, `match_about_blank` et `match_origin_as_fallback` doivent être omis ou valoir `false`.
- **Motifs d’accès.** Utilisez `https://domaine/chemin` avec un domaine exact dans le même format ASCII minuscule que pour le déclaratif. Le chemin est obligatoire, commence par `/` et accepte au plus 128 caractères ASCII parmi lettres, chiffres et `/ - . _ ~ % *`. L’unique `*` éventuel se place à la fin. Avec `https://example.org/*`, vous visez tous les chemins de cet hôte sur tous les ports HTTPS. Dans le manifeste, les ports explicites, jokers d’hôte, URL HTTP et `<all_urls>` sont refusés. Limite de 16 origines distinctes.
- **Ressources locales.** Utilisez des chemins relatifs au dossier du manifeste, avec `/`, des lettres ASCII, des chiffres, `.`, `_` et `-`, et les extensions `.js` et `.css` en minuscules. Longueur maximale de 128 caractères, 6 composants de 64 caractères au plus chacun. Imagine refuse les chemins absolus, les composants vides, `.` ou `..`, les noms masqués ou réservés par Windows, les liens symboliques et les collisions de noms lorsque seule la casse diffère. Indiquez des fichiers ordinaires présents dans le dossier ou ses sous-dossiers. Les URL de ressources distantes et le code en ligne sont refusés dans le manifeste.
- **Autres fonctionnalités.** Omettez `permissions`, `host_permissions`, `optional_permissions` et `optional_host_permissions`, ou laissez leurs listes vides. Les clés inconnues et les fonctions telles que service worker, popup, page d’options, règles réseau, API d’extension et mise à jour distante sont hors du sous-ensemble. Certaines métadonnées sont validées puis ignorées, par exemple `author`, `icons` et `homepage_url`.
- **Tailles.** Jusqu’à 10 WebExtensions installées, 64 Kio pour `manifest.json`, 32 ressources JS/CSS distinctes, 1 Mio par ressource et 4 Mio cumulés. [Validation du paquet](../crates/imagine-storage/src/webextensions.rs), [validation du nom, de la version et des motifs](../crates/imagine-core/src/webextensions.rs#L117-L215)

## Proposer une extension à l’Imagine Store

Ouvrez `imagine://store` pour parcourir le catalogue actuel. Pour proposer votre extension, ouvrez une demande d’intégration (pull request) dans le dépôt d’Imagine avec le manifeste, sa catégorie, le nom de l’éditeur et les tests ci-dessous. Décrivez le résultat attendu et les sites concernés afin que la personne chargée de la revue puisse reproduire votre essai.

L’onglet **Catalogue** montre des paquets déclaratifs embarqués dans le binaire. Il fonctionne hors ligne. **+ Ajouter un fichier** installe dans le profil local. Pour que d’autres utilisateurs retrouvent votre extension dans le Store, faites intégrer son manifeste dans le code source et distribuer une version d’Imagine qui l’embarque. Les paquets MV3 se distribuent par import local.

1. Testez le `.imagine-ext` en import local. Pour proposer `mon-theme`, partez du fichier exact de 156 octets donné plus haut. Retirez tout BOM et tout saut de ligne final pour reproduire l’empreinte de l’exemple. Dans un terminal à la racine du dépôt, calculez le SHA-256 du fichier existant.

   ```sh
   shasum -a 256 examples/extensions/mon-theme.imagine-ext
   ```

   Sous Windows, dans PowerShell, utilisez cette commande.

   ```powershell
   (Get-FileHash -Algorithm SHA256 -LiteralPath 'examples/extensions/mon-theme.imagine-ext').Hash.ToLowerInvariant()
   ```

   L’empreinte attendue est `b1d19872ccbc75bbf6f7a6e57c42fe84c1343795ee542c26a05025f64adfbf49`. Un espace, un saut de ligne, un autre encodage ou un changement d’ordre des clés modifie l’empreinte. Calculez-la sur les octets UTF-8 qui se trouveront **entre les délimiteurs** du littéral Rust, sans hacher les délimiteurs eux-mêmes.

2. Pour une contribution au navigateur, ajoutez cette entrée au tableau `RAW_ENTRIES` de `crates/imagine-storage/src/catalog.rs`. Conservez le même `id` dans les deux champs concernés et choisissez un identifiant unique dans le catalogue. `category` accepte `Appearance`, `Search` ou `Focus`. Adaptez `publisher` à l’éditeur convenu, dans la limite de 40 caractères et sans espaces aux extrémités ni caractères de contrôle. Les mots-clés de recherche du Store sont uniques dans tout le catalogue, qui accepte au plus 20 entrées. [Déclaration de `RawCatalogEntry` et `RAW_ENTRIES`](../crates/imagine-storage/src/catalog.rs#L18-L38)

   ```rust
   RawCatalogEntry {
       id: "mon-theme",
       category: CatalogCategory::Appearance,
       publisher: "Atelier Exemple",
       sha256: "b1d19872ccbc75bbf6f7a6e57c42fe84c1343795ee542c26a05025f64adfbf49",
       manifest_json: r#"{"id":"mon-theme","name":"Mon thème","version":"1.0.0","description":"Active le thème sombre et un accent framboise.","theme":"Dark","accent":"Raspberry"}"#,
   },
   ```

   Si votre JSON contient la séquence `"#`, par exemple dans `"#siteNotice"`, utilisez le délimiteur Rust à deux dièses `r##"…"##`. Les délimiteurs ne changent pas les octets du JSON.

3. Si vous ajoutez une septième entrée à la fin du tableau, passez le total attendu de `6` à `7` et ajoutez `mon-theme` à la fin de `expected_ids` dans `builtin_catalog_verifies_all_six_offline_entries`. Mettez le nom du test à jour et ajoutez les assertions du nouvel exemple en gardant celles des six entrées existantes. Ce test suppose aussi que tous les paquets ont la version `1.0.0` et l’éditeur `Imagine`. Avec l’éditeur de l’exemple, adaptez les valeurs attendues de manière ciblée pour `mon-theme`. Côté application, mettez aussi à jour le total attendu dans `builtin_catalog_loads_and_syncs_into_normal_window` et `unreadable_storage_blocks_catalog_install_without_touching_file`. Conservez la première entrée existante, utilisée par le second test. [Tests du stockage](../crates/imagine-storage/src/catalog.rs#L165), [chargement en fenêtre normale](../crates/imagine-app/src/extensions.rs#L1506), [stockage illisible](../crates/imagine-app/src/extensions.rs#L1922)

4. Depuis la racine du dépôt, lancez les tests de catalogue avec Cargo. Dans un profil normal, retirez l’import local de `mon-theme` et vérifiez dans une version d’Imagine compilée avec votre entrée que **Catalogue** → **Installer** affiche les permissions et installe le thème après confirmation. Le Store vérifie le SHA-256 du JSON embarqué au chargement, à la sélection du paquet et à la confirmation.

   ```sh
   cargo test --locked -p imagine-storage catalog::tests
   cargo test --locked -p imagine-app extensions::tests::builtin_catalog_loads_and_syncs_into_normal_window
   cargo test --locked -p imagine-app extensions::tests::unreadable_storage_blocks_catalog_install_without_touching_file
   cargo test --locked -p imagine-app extensions::tests::catalog_verified_update_preserves_enabled_state_and_survives_sync_window
   ```

Pour livrer une mise à jour du Store, gardez l’`id`, augmentez strictement la version (par exemple `1.0.0` → `1.0.1`), remplacez `manifest_json` et recalculez `sha256`. Ajustez les attentes de version du test pour ce paquet. Dans une nouvelle version d’Imagine qui l’embarque, **Mettre à jour** propose la version supérieure à l’utilisateur qui avait installé l’ancienne depuis le Store. Imagine demande confirmation, revérifie le paquet et préserve l’état activé ou désactivé. Pour l’essayer, installez la première version depuis **Catalogue**, désactivez-la puis chargez la nouvelle version du navigateur avec le même profil. Vérifiez la nouvelle version de l’extension après confirmation et son état toujours désactivé.

Un import local de même `id` dont le manifeste diffère est signalé comme conflit, et Imagine le conserve. Un manifeste local ou ancien sans provenance qui est identique au paquet vérifié peut apparaître comme installé. Pour repartir avec la provenance Store et recevoir ses mises à jour, supprimez l’import local, puis installez l’entrée depuis **Catalogue**.

## Distribuer et dépanner

- **Partager un fichier local.** Distribuez le `.imagine-ext` ou un ZIP du dossier MV3 avec `manifest.json` à la racine du dossier et les ressources aux chemins référencés. Indiquez la version, les effets ou domaines ciblés, puis les étapes d’installation et de remplacement. Pour le Store, ces paquets déclaratifs arrivent avec une version publiée d’Imagine.
- **Page privée.** Aucune extension n’y est chargée et la gestion y est désactivée. Ouvrez une fenêtre normale pour installer, activer, supprimer ou mettre à jour une extension.
- **Import refusé.** Lisez le détail dans `imagine://extensions`. Vérifiez le suffixe du fichier, les champs autorisés, l’identifiant déjà installé et les mots-clés actifs. En MV3, vérifiez aussi le nom `manifest.json`, le nom déjà installé, les motifs et la présence des ressources avec la bonne casse.
- **Aucun effet visible.** Vérifiez l’état **Activée**. Pour le thème ou l’accent, regardez si une autre extension active l’emporte. Pour un raccourci, saisissez une requête après le mot-clé sans sélectionner de suggestion. Pour le masquage ou MV3, rechargez la page ou ouvrez-la dans un nouvel onglet, puis vérifiez l’hôte exact, le chemin du motif MV3 et la présence du sélecteur attendu.
- **Catalogue indisponible ou erreur d’empreinte.** Recalculez le SHA-256 des octets exacts embarqués et vérifiez l’identifiant, l’éditeur et les doublons. Chaque registre local passe indépendamment en lecture seule si son stockage est illisible. Le message affiché indique le registre concerné.
