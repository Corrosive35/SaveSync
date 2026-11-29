# SaveSync

**Français** · [English](README.en.md)

Application de bureau qui **sauvegarde automatiquement les saves de vos jeux PC**, Steam et non-Steam, sur votre
propre serveur [SaveSync-Server](https://github.com/Corrosive35/SaveSync-Server). Elle garde leurs versions et remet
tout en place sur une nouvelle installation. Pour Windows 10/11 et Linux, SteamOS compris.

> **État : en développement.** Ce qui fonctionne aujourd'hui : la **détection des jeux et de leurs saves**, et la
> **sauvegarde vers votre serveur depuis un terminal**, avec la commande `savesync` (voir
> [La commande savesync](#la-commande-savesync)). La restauration et l'interface graphique arrivent ensuite.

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
| `crates/savesync-agent` | Cœur de l'app : `detect` (jeux et saves), `client` (découverte, appairage, échanges avec le serveur), `state` (données locales), `engine` (sauvegarde et surveillance des parties) ; `restore` à venir |
| `crates/savesync-cli` | Commande `savesync`, pour essayer la sauvegarde de bout en bout avant l'interface graphique |

Rust stable récent :

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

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

`--steam dossier` indique le dossier de Steam s'il n'est pas trouvé. Seuls les fichiers modifiés sont envoyés ; si le
serveur est injoignable, la sauvegarde est gardée sur l'appareil et part plus tard. L'accès de l'appareil au serveur
est rangé dans le trousseau du système, ou à défaut dans un fichier réservé à votre compte. Les données de l'app sont
dans `%LOCALAPPDATA%\SaveSync` (Windows) ou `~/.local/share/savesync` (Linux) ; la variable `SAVESYNC_DATA_DIR`
permet d'en choisir un autre, par exemple pour un essai.
