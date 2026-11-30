# SaveSync

**Français** · [English](README.en.md)

Application de bureau qui **sauvegarde automatiquement les saves de vos jeux PC**, Steam et non-Steam, sur votre
propre serveur [SaveSync-Server](https://github.com/Corrosive35/SaveSync-Server). Elle garde leurs versions et remet
tout en place sur une nouvelle installation. Pour Windows 10/11 et Linux, SteamOS compris.

> **État : en développement, pas encore de version publiée.** L'application avec son interface graphique fonctionne
> de bout en bout : trouver et relier votre serveur, sauvegarder chaque jeu à sa fermeture, consulter ses versions,
> restaurer et annuler, et tout restaurer sur un nouvel appareil. Les installeurs sont construits par l'intégration
> continue, mais n'ont pas encore été essayés sur un vrai PC Windows ni sur un vrai Steam Deck. La commande `savesync`
> (voir [La commande savesync](#la-commande-savesync)) fait la même chose depuis un terminal.

## L'application

- **Premier lancement** : SaveSync cherche votre serveur sur le réseau local (5 s au plus) et propose
  « SaveSync sur Tower » ; s'il ne le trouve pas, il rappelle les trois vérifications utiles et accepte une adresse
  (`tower`, `192.168.1.20` ou une URL). L'app affiche ensuite un **code de vérification** à 6 chiffres : vérifiez
  qu'il est identique dans l'interface web du serveur, puis autorisez l'appareil.
- **Première sauvegarde** : « 23 jeux avec des sauvegardes trouvés » → **Tout sauvegarder**. Si le serveur a déjà
  des sauvegardes, l'assistant **nouvel appareil** propose de **tout restaurer** (ou de choisir les jeux) ; une
  sauvegarde différente sur l'appareil est toujours gardée avant d'être remplacée.
- **Tableau de bord** : l'état en une ligne (« Tout est sauvegardé · Serveur Tower · il y a 3 min », serveur
  injoignable, jeu à vérifier) et la liste des jeux. Les jeux sans sauvegarde trouvée sont repliés à part.
- **Fiche d'un jeu** : ses versions jour par jour (appareil, actuelle, gardée lors d'un conflit, avant restauration),
  **Sauvegarder maintenant**, **Restaurer** avec un aperçu des fichiers ajoutés et remplacés, puis **Annuler**.
  La section « Avancé » ouvre le dossier des sauvegardes et liste les emplacements des fichiers.
- **Au quotidien** : rien à faire. Chaque jeu est sauvegardé 10 s après sa fermeture, tous les jeux sont vérifiés
  toutes les 30 min, et les sauvegardes en attente partent dès le retour du serveur. Fermer la fenêtre range l'app
  dans la zone de notification ; son icône indique l'état (à jour, sauvegarde en cours, à vérifier, serveur
  injoignable) et son menu propose « Ouvrir SaveSync », « Sauvegarder maintenant » et « Quitter ».
- **Réglages** : serveur (changer de serveur délie l'appareil, rien n'est supprimé sur le serveur), nom de l'appareil,
  démarrage avec l'ordinateur (activé par défaut, l'app démarre alors cachée), notifications (problèmes seulement par
  défaut, toutes ou aucune) et thème. « Avancé » : dossier de Steam, dossier des données de l'app, version.

L'interface est en français, utilisable au clavier et à la manette du Steam Deck (flèches, Entrée, Échap), avec des
cibles larges et un thème clair ou sombre selon le système.

## Installer l'application

Les installeurs sont les artefacts de l'intégration continue (onglet *Actions* du dépôt, job « Installeurs ») :

- **Windows** : `SaveSync-windows`, un installeur NSIS qui s'installe pour votre compte seulement, sans droits
  d'administrateur. WebView2, présent sur Windows 10 et 11 à jour, est installé au besoin.
- **Linux et SteamOS** : `SaveSync-linux`, une AppImage (rendez-la exécutable, puis lancez-la ; sur le Steam Deck, en
  mode Bureau) et un paquet `.deb`.

## Ce que SaveSync détecte

- **Steam** sous Windows (dossier lu dans le registre) et sous Linux, y compris Steam en Flatpak ou Snap, avec toutes
  les bibliothèques de jeux et tous les comptes de la machine.
- **Jeux non-Steam** ajoutés à Steam (`shortcuts.vdf`), identifiés par leur nom, car leur identifiant Steam change
  d'une machine à l'autre.
- **Jeux Windows lancés avec Proton** (Steam Deck, Linux) : leurs saves sont retrouvées dans le prefix du jeu, sans
  les fichiers de Windows, les caches ni les journaux.
- **Steam Cloud** : les jeux qu'il suit déjà sont repérés, pour ne jamais restaurer par-dessus lui.

Les emplacements des saves viennent du manifeste communautaire Ludusavi (voir [Données](#données-des-emplacements-de-saves)).
Pour un jeu Proton absent du manifeste, SaveSync retient le profil Windows du jeu et marque le résultat « à confirmer ».

Chaque fichier reçoit un **chemin portable** (par exemple `<winDocuments>/My Games/Jeu/save.sav`) : une save
sauvegardée sous Windows pourra être restaurée sur un Steam Deck, et inversement.

## Essayer la détection

Avec Rust installé, depuis un clone des deux dépôts côte à côte (voir [Développer](#développer)) :

```bash
cargo run --example scan -- --download
```

| Option | Effet |
|---|---|
| `--download` | Télécharge ou met à jour le manifeste Ludusavi (avec `curl`), puis détecte |
| `--manifest fichier.yaml` | Utilise un manifeste Ludusavi local |
| `--files` | Liste les fichiers de saves trouvés |
| `--config` | Inclut aussi les fichiers de réglages |
| `--steam dossier` | Indique le dossier de Steam s'il n'est pas trouvé |

Sans option, le manifeste déjà en cache est utilisé s'il existe.

## Données des emplacements de saves

SaveSync s'appuie sur le [manifeste Ludusavi](https://github.com/mtkennerly/ludusavi-manifest), dont les données
proviennent de [PCGamingWiki](https://www.pcgamingwiki.com) et sont publiées sous licence
[CC BY-NC-SA 3.0](https://creativecommons.org/licenses/by-nc-sa/3.0/). Ces données ne sont pas incluses dans
SaveSync : elles sont téléchargées depuis leur source, puis gardées en cache sur votre machine.

## Développer

Le format échangé avec le serveur (`savesync-core`) vit dans le dépôt du serveur et est utilisé par un chemin relatif :
clonez les deux dépôts **côte à côte**.

```
projets/
├── SaveSync/
└── SaveSync-Server/
```

| Crate | Rôle |
|---|---|
| `crates/savesync-agent` | Cœur de l'app : `detect` (jeux et saves), `client` (découverte, appairage, échanges avec le serveur), `state` (données locales), `engine` (sauvegarde et surveillance des parties), `restore` (restauration, copies de sécurité, annulation) |
| `crates/savesync-cli` | Commande `savesync` : sauvegarde et restauration depuis un terminal |
| `crates/savesync-app` | Application Tauri 2 (binaire `SaveSync`) : agent en arrière-plan, icône de notification, commandes appelées par l'interface |
| `ui/` | Interface en Svelte 5, Vite et TypeScript, construite dans `ui/dist` |

Il faut Rust stable récent et Node.js 22. Sous Linux, l'application a besoin de WebKitGTK et d'AppIndicator ; sous
Debian ou Ubuntu :

```bash
sudo apt-get install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev
```

L'application embarque l'interface à la compilation : construisez `ui/` avant cargo.

```bash
(cd ui && npm ci && npm run check && npm test && npm run build)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p savesync-app
```

Pour construire les installeurs du système courant (`target/release/bundle/`) :

```bash
cd crates/savesync-app && ../../ui/node_modules/.bin/tauri build
```

Pour un essai sans toucher à vos données, `SAVESYNC_DATA_DIR` choisit le dossier des données de l'app et
`SAVESYNC_STEAM_DIR` le dossier de Steam.

Les tests de bout en bout démarrent le vrai serveur en mémoire, d'où le clone côte à côte.

### La commande savesync

```bash
cargo run -p savesync-cli -- find
```

| Commande | Effet |
|---|---|
| `savesync find` | Cherche les serveurs SaveSync du réseau local (5 s au plus) |
| `savesync link [adresse] [--name nom]` | Relie cet appareil au serveur : un code à 6 chiffres s'affiche, vérifiez qu'il est identique dans l'interface web du serveur, puis autorisez l'appareil. Sans adresse, le serveur est cherché sur le réseau. L'adresse peut être un nom (`tower`, `tower.local`), une IP (`192.168.1.20`, `192.168.1.20:7420`) ou une URL |
| `savesync status` | État du serveur, sauvegardes en attente, jeux détectés |
| `savesync backup --all` ou `savesync backup <jeu>` | Sauvegarde maintenant tous les jeux, ou un seul (nom ou identifiant, par exemple `steam:504230`) |
| `savesync versions <jeu>` | Versions du jeu gardées sur le serveur |
| `savesync watch` | Reste au premier plan : chaque jeu Steam est sauvegardé 10 s après sa fermeture, tous les jeux sont vérifiés toutes les 30 min, et les sauvegardes en attente partent dès le retour du serveur (Ctrl+C pour arrêter) |
| `savesync restore <jeu> [--version n°]` | Restaure la dernière version du jeu, ou la version indiquée (numéro affiché par `savesync versions`). Un aperçu indique les fichiers ajoutés et remplacés, puis une confirmation est demandée |
| `savesync restore --all` | Nouvel appareil : restaure la dernière version de chaque jeu installé ici. Les jeux pas encore installés, ou jamais lancés sur cet appareil, attendent : relancez la commande après leur installation |
| `savesync undo <jeu>` | Annule la dernière restauration du jeu : ses fichiers d'avant sont remis en place. L'annulation peut elle-même être annulée |
| `savesync unlink` | Délie cet appareil du serveur : il oublie l'adresse du serveur et son accès. Rien n'est supprimé sur le serveur |

`restore` accepte `--dry-run` (aperçu seul, rien n'est écrit), `--yes` (sans question) et `--steam-cloud` : un jeu
suivi par Steam Cloud n'est restauré que sur cette demande explicite, puisque Steam remet lui-même ses sauvegardes en
place. Une restauration est refusée tant que le jeu est ouvert. Elle ne perd jamais rien : si les sauvegardes de
l'appareil ne sont pas encore sur le serveur, elles y sont d'abord envoyées (version « avant restauration ») et la
restauration est refusée si le serveur ne répond pas ; les fichiers remplacés sont aussi copiés sur l'appareil pendant
30 jours (dossier `safety` des données de l'app) ; chaque fichier téléchargé est vérifié avant d'être mis en place, et
tout est remis comme avant en cas d'échec. Une save Windows se restaure dans un jeu lancé avec Proton, et inversement.

`--steam dossier` indique le dossier de Steam s'il n'est pas trouvé. Seuls les fichiers modifiés sont envoyés ; si le
serveur est injoignable, la sauvegarde est gardée sur l'appareil et part plus tard. L'accès de l'appareil au serveur
est rangé dans le trousseau du système, ou à défaut dans un fichier réservé à votre compte. Les données de l'app sont
dans `%LOCALAPPDATA%\SaveSync` (Windows) ou `~/.local/share/savesync` (Linux) ; la variable `SAVESYNC_DATA_DIR`
permet d'en choisir un autre, par exemple pour un essai.
