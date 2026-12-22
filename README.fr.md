# MCSM — gestionnaire de serveurs Minecraft, Hytale et Horizon

🇬🇧 [English](README.md) · 🇫🇷 **Français**

MCSM est une application Linux (Rust, egui) qui installe et fait tourner des serveurs de jeu sur ton PC. Une application Android et d'autres PC peuvent la piloter à distance, et Claude peut la piloter par MCP. Elle s'utilise aussi en ligne de commande : voir le [guide de la ligne de commande](docs/cli.fr.md).

[![Liste des serveurs et console en direct](docs/screenshots/fr/console.png)](docs/screenshots/fr/console.png)

## Sommaire

- [Fonctions](#fonctions)
- [Serveurs pris en charge](#serveurs-pris-en-charge)
- [Captures d'écran](#captures-décran)
- [Installation](#installation)
- [Premiers pas](#premiers-pas)
- [Java](#java)
- [Serveurs Hytale](#serveurs-hytale)
- [Serveurs Horizon](#serveurs-horizon)
- [Mods et plugins](#mods-et-plugins)
- [Mondes](#mondes)
- [Sauvegardes](#sauvegardes)
- [Tâches planifiées](#tâches-planifiées)
- [Joueurs](#joueurs)
- [Fichiers des serveurs](#fichiers-des-serveurs)
- [Explication des plantages](#explication-des-plantages)
- [Ressources et diagnostic du lag](#ressources-et-diagnostic-du-lag)
- [Accès à distance](#accès-à-distance)
- [Journal des actions](#journal-des-actions)
- [Dupliquer un serveur](#dupliquer-un-serveur)
- [Copier un serveur sur un autre PC](#copier-un-serveur-sur-un-autre-pc)
- [Application Android](#application-android)
- [Intégration Claude](#intégration-claude)
- [Ligne de commande](#ligne-de-commande)
- [Arrière-plan et icône de notification](#arrière-plan-et-icône-de-notification)
- [Emplacements](#emplacements)
- [Limites connues](#limites-connues)
- [Développement](#développement)
- [Licence](#licence)

## Fonctions

- Créer, importer, dupliquer, démarrer, arrêter, redémarrer et tuer des serveurs.
- Console en direct : niveaux de log en couleur, saisie de commandes, joueurs en ligne, RAM, durée.
- Configuration : `server.properties` (booléens en cases à cocher), mémoire, Java, arguments JVM, redémarrage après un crash.
- Un port par serveur : un nouveau serveur reçoit le premier port libre ; un port pris par un autre serveur est refusé.
- Java téléchargé à la demande (Eclipse Temurin), sans droits root.
- Mods et plugins depuis Modrinth, avec dépendances, vérification des empreintes, mises à jour et retour arrière.
- Mondes : importer un monde solo ou un zip, en créer un (graine, type), changer de monde, exporter au format solo.
- Sauvegardes zip avec rotation, épinglage et restauration (serveur entier ou monde seul).
- Redémarrages, sauvegardes et commandes console planifiés.
- Joueurs : qui est en ligne, historique, liste blanche, opérateurs, bannis.
- Explorateur et éditeur de fichiers texte, limités au dossier du serveur.
- Explication des plantages : cause en clair (Java, mémoire, dépendance manquante, mod en cause…) et bouton pour corriger.
- Ressources rapportées à ce que le serveur a le droit d'utiliser, avec un diagnostic du lag.
- Accès à distance en TLS, avec un code par appareil et trois rôles.
- Journal des actions : qui a démarré, arrêté, modifié ou supprimé quoi, d'où et quand.
- Application Android (client distant), copie d'un serveur entre PC, onglet Claude et serveur MCP.
- Ligne de commande, et un mode sans fenêtre pour un PC sans écran.
- Interface en français et en anglais.

## Serveurs pris en charge

| Jeu | Types | Source |
|---|---|---|
| Minecraft Java | Vanilla | manifeste Mojang |
| | Paper (plugins) | API PaperMC |
| | Fabric | meta.fabricmc.net |
| | Forge, NeoForge | installeurs officiels |
| | modpacks Modrinth | recherche dans MCSM ou fichier `.mrpack` (pas Quilt) |
| | serveur existant | n'importe quel dossier déjà sur le disque |
| Hytale | serveur dédié, canal `release` ou `pre-release` | `hytale-downloader` officiel |
| Horizon | Minecraft Java 26.3 réécrit en Rust | lanceur officiel, canal Nightly |

Ports par défaut : 25565 (Minecraft, TCP), 5520 (Hytale, UDP).

## Captures d'écran

| Création d'un serveur | Ressources et diagnostic du lag |
|---|---|
| [![Nouveau serveur : Minecraft, Hytale ou Horizon](docs/screenshots/fr/create.png)](docs/screenshots/fr/create.png) | [![Ressources et diagnostic du lag](docs/screenshots/fr/resources.png)](docs/screenshots/fr/resources.png) |
| **Mods et recherche Modrinth** | **Sauvegardes** |
| [![Mods et recherche Modrinth](docs/screenshots/fr/mods.png)](docs/screenshots/fr/mods.png) | [![Sauvegardes](docs/screenshots/fr/backups.png)](docs/screenshots/fr/backups.png) |
| **Tâches planifiées** | **Configuration** |
| [![Tâches planifiées](docs/screenshots/fr/schedule.png)](docs/screenshots/fr/schedule.png) | [![Configuration](docs/screenshots/fr/config.png)](docs/screenshots/fr/config.png) |

**Accès à distance (côté hôte)**

[![Accès à distance : codes et rôles](docs/screenshots/fr/remote.png)](docs/screenshots/fr/remote.png)

**Application Android : serveurs, console, ressources, appairage**

[![Application Android](docs/screenshots/fr/android.png)](docs/screenshots/fr/android.png)

<sub>Serveurs de test sur MCSM 1.5.1. Clique sur une image pour l'agrandir.</sub>

## Installation

Les paquets sont joints à chaque [version GitHub](https://github.com/BaRian29/MCSM/releases/latest).

| Système | Fichier | Commande |
|---|---|---|
| Debian 12+, Ubuntu 22.04+, Mint, Pop!_OS | `mcsm_<version>_amd64.deb` | `sudo apt install ./mcsm_<version>_amd64.deb` |
| Arch Linux et dérivées | `mcsm-<version>-1-x86_64.pkg.tar.zst` | `sudo pacman -U mcsm-<version>-1-x86_64.pkg.tar.zst` |
| NixOS, ou Nix ailleurs | flake de ce dépôt | `nix profile install github:BaRian29/MCSM` |
| Autres distributions glibc (Fedora, openSUSE…) | `mcsm-<version>-linux-x86_64.tar.gz` | extraire, puis `./install.sh` (dans `~/.local`, sans root) |
| Android 8+ (ARM 64 bits) | `mcsm-<version>.apk` | l'ouvrir sur le téléphone |

- Les paquets Linux contiennent le même binaire : x86-64, glibc 2.35 ou plus récente, Wayland ou X11.
- Ils installent `mcsm`, une entrée de menu, l'icône et le service utilisateur systemd `mcsm-headless`.
- Pour mettre à jour, installe le nouveau paquet. Si MCSM est dans la zone de notification, quitte-le depuis son menu et relance-le. Mets à jour l'hôte et ses téléphones ensemble.
- Pour retirer la version en archive : `./install.sh --uninstall`. Les serveurs et les réglages sont gardés, comme avec les autres paquets.
- Les versions après la 1.6.0 sont accompagnées d'un fichier `SHA256SUMS` : `sha256sum --ignore-missing -c SHA256SUMS`.

### NixOS

```bash
nix run github:BaRian29/MCSM                 # essayer sans installer
nix profile install github:BaRian29/MCSM     # installer pour ton utilisateur
```

Dans une configuration en flake, ajoute l'entrée `mcsm.url = "github:BaRian29/MCSM";` et `mcsm.packages.${pkgs.system}.default` (ou `mcsm.overlays.default`). Installe Java avec Nix (`programs.java.enable = true;`, `pkgs.jdk21`…) : le JDK d'Adoptium et `hytale-downloader` sont des binaires Linux génériques que NixOS ne lance pas sans `programs.nix-ld.enable = true;`.

### Depuis les sources

Rust 1.95 ou plus récent.

```bash
cargo build --release --locked -p mcsm && ./target/release/mcsm
cd packaging && makepkg -si       # paquet Arch, pour ce PC seulement
```

### Ce qu'il faut sur le système

| Besoin | Fourni par | Sans lui |
|---|---|---|
| Java | paquets de la distribution, SDKMAN, Nix… | MCSM le télécharge (pas sur NixOS) |
| `tar`, `taskset`, `xdg-open` | `tar`, `util-linux`, `xdg-utils` | pas de téléchargement de Java / pas de choix des cœurs / dossiers et liens ne s'ouvrent pas |
| Fenêtres « Parcourir… » | `xdg-desktop-portal` | saisir les chemins à la main |
| Icône de notification | StatusNotifierItem (KDE, Xfce, Cinnamon ; GNOME avec AppIndicator) | fermer la fenêtre quitte MCSM |
| Service `mcsm-headless` | systemd | lancer `mcsm headless` soi-même |

Pour un PC sans écran, voir [Serveur sans écran](docs/cli.fr.md#serveur-sans-écran).

## Premiers pas

1. Lance MCSM et choisis la langue.
2. Clique sur **Nouveau serveur**, choisis Minecraft, Hytale ou Horizon, puis le type et la version.
3. Accepte l'EULA Minecraft quand elle est demandée. MCSM télécharge le serveur et, si besoin, Java.
4. Sélectionne le serveur et clique sur **Démarrer**. Les joueurs se connectent à `<ton IP>:<port>`.

## Java

Chaque version de Minecraft demande le Java indiqué par le manifeste Mojang (par exemple 8 jusqu'à 1.16, 17 pour 1.18–1.20.4, 21 à partir de 1.20.5). Hytale demande Java 25. Horizon n'a pas besoin de Java.

- MCSM trouve les JVM dans `/usr/lib/jvm`, `/usr/lib64/jvm`, `/opt`, `~/.sdkman`, `~/.jdks`, `$JAVA_HOME` et `PATH`.
- « Télécharger Java automatiquement s'il manque » (coché par défaut à la création) installe la version exacte.
- **Paramètres → Java sur ce PC** liste les JVM, télécharge 8, 17, 21 ou 25, et met à jour celles installées par MCSM.
- Les téléchargements viennent d'Adoptium en HTTPS, sont vérifiés avec le SHA-256 publié et vont dans `~/.local/share/mcsm/java/<version>/`.

## Serveurs Hytale

1. **Nouveau serveur → Hytale**, puis le canal. MCSM télécharge `hytale-downloader` depuis `downloader.hytale.com`.
2. Le premier téléchargement affiche un lien d'autorisation dans la barre des tâches : connecte-toi avec ton compte Hytale.
3. Démarre le serveur, clique sur **Authentifier le serveur** dans la console et valide le lien. MCSM enregistre ensuite les identifiants chiffrés (`auth.enc`).
4. Ouvre le port UDP 5520 sur ton pare-feu et ta box.

- Onglet Configuration : champs de `config.json`, port UDP, mode `authenticated` ou `offline`, sauvegardes intégrées.
- Mods : fichiers `.zip` et `.jar` ajoutés avec **Ajouter un fichier…** (Modrinth n'a pas de mods Hytale).
- **Mettre à jour Hytale** (serveur arrêté) télécharge la dernière version du canal et garde les `.json` existants.
- Les ressources montrent la charge de chaque monde (objectif 30 TPS) et l'espace disque par monde.

## Serveurs Horizon

[Horizon](https://playhorizon.dev) est Minecraft Java 26.3 réécrit en Rust. Il n'a pas besoin de Java et accepte les clients Java 26.3 et Horizon.

1. **Nouveau serveur → Horizon** (PC, ou Android avec un code Admin).
2. MCSM installe le lanceur d'Horizon depuis sa liste de versions signée (clé Ed25519 épinglée, SHA-256 vérifié), puis la dernière Nightly, dans `~/.local/share/mcsm/horizon/`.
3. La première fois, la tâche affiche un lien et un code Microsoft. Connecte-toi avec le compte qui possède Minecraft: Java Edition. Les fichiers du jeu 26.3 (environ 2 Go) sont ensuite téléchargés une fois par hôte. Le code expire au bout d'environ 15 minutes.
4. MCSM crée le serveur avec `horizon-server init` et le lance avec `horizon-server run`.

- MCSM coupe le panneau web, les sauvegardes et le redémarrage propres à Horizon : il s'en charge lui-même.
- La configuration modifie `server.toml` via `horizon-server config`. Les sections `engine`, `api`, `panel`, `backups` et `updates` restent gérées par MCSM.
- Les mods viennent du registre officiel d'Horizon : mods de contenu et WebAssembly pour serveur. Chaque fichier est vérifié (SHA-256, signature de l'auteur quand elle est publiée, liste des retraits, `horizon-mod.toml`).
- **Mettre à jour Horizon** installe la dernière Nightly signée ; **Revenir à …** remet la précédente.
- Un serveur créé avec `horizon-server init` s'importe avec **Serveur existant**.

## Mods et plugins

- Recherche Modrinth filtrée sur le chargeur et la version du serveur.
- Les dépendances obligatoires sont installées aussi. Chaque fichier est vérifié avec son SHA-512 publié (ou SHA-1).
- Activer ou désactiver un mod (`.jar.disabled`), le supprimer, ou ajouter un fichier à la main.
- **Mises à jour** : vérifiées à l'ouverture de l'onglet, gardées une heure tant que le dossier des mods ne change pas. Il faut une version connue et Fabric, Forge, NeoForge ou Paper.
- **Mettre à jour** ou **Tout mettre à jour** (Admin) : sauvegarde complète d'abord (cochée par défaut), une copie précédente gardée par fichier, **Version précédente** la restaure.
- Les fichiers inconnus de Modrinth sont listés sous **Source inconnue**.
- Redémarre le serveur pour charger les changements.

## Mondes

Onglet **Mondes** (serveurs Minecraft Java), ou [`mcsm world`](docs/cli.fr.md#mondes).

| Action | Détail | Rôle |
|---|---|---|
| Lister | nom, monde actif, taille (dimensions Paper comprises), version, graine | Lecture |
| Nouveau monde | nom, graine, type (normal, plat, amplifié, grands biomes), structures ; généré au prochain démarrage | Admin, serveur arrêté |
| Utiliser | change `level-name` ; l'ancien monde est gardé | Admin, serveur arrêté |
| Importer | zip (monde à la racine ou dans un dossier) ou dossier solo (`~/.minecraft/saves`) ; les dossiers `_nether` et `_the_end` d'un serveur Paper suivent leur monde ; un zip avec plusieurs mondes est refusé | Admin |
| Exporter | zip au format solo : `<nom>/level.dat`, dimensions Paper remises dans `DIM-1` et `DIM1` | Admin |
| Supprimer | sauvegarde complète d'abord ; jamais le monde actif | Admin |

- Un monde enregistré par une version de Minecraft plus récente que le serveur est refusé (l'ouvrir l'abîmerait). Les instantanés (`24w14a`) ne sont pas comparés.
- Import vers un hôte distant : envoi par morceaux de 2 Mio, repris après une coupure ; un dossier est d'abord zippé. Export : téléchargement par morceaux, empreinte SHA-256 vérifiée.
- Importer et exporter à distance demandent **Autoriser la modification des fichiers à distance** sur l'hôte. Importer un chemin de l'hôte est réservé à l'hôte lui-même.
- Archives piégées refusées (`../`, liens, bombe zip), `level.dat` lu avec des limites. Verrou `session.lock` jamais copié.
- Android : lister, créer, changer et supprimer. L'import et l'export se font depuis un PC.
- Hytale et Horizon : pas encore.

## Sauvegardes

- Zip du monde, de la configuration et des mods. Bibliothèques, logs et fichiers retéléchargeables sont exclus.
- Un serveur Minecraft en marche reçoit `save-off` et `save-all flush` avant la copie. Un redémarrage demandé pendant ce temps attend la fin de la sauvegarde.
- La compression utilise la moitié des cœurs du processeur, 8 au plus.
- Les dossiers rangés ailleurs par un lien symbolique ne sont pas dans la sauvegarde : MCSM les nomme, sauvegarde-les à part. Une restauration garde les liens.
- **Rotation** : garde les 10 dernières sauvegardes par défaut (0 = toutes). Les zip ajoutés à la main ne sont jamais supprimés.
- **Épingler** : une sauvegarde épinglée n'est jamais supprimée par la rotation.
- **Sauvegarde à l'arrêt** (décochée par défaut) : après un arrêt demandé, au plus une fois toutes les 10 minutes, jamais après un crash.
- **Restaurer** (serveur arrêté) : le serveur entier, ou le monde seul.
- Avant une restauration, MCSM enregistre l'état actuel en `…-pre-restore.zip` (3 gardées). La restaurer annule la restauration.
- Les archives avec `../`, chemins absolus ou liens sont refusées. 2 Gio restent toujours libres.
- Les réglages MCSM (`mcsm.toml`) et les identifiants Hytale ne sont jamais remplacés.

En ligne de commande : [`mcsm backup`](docs/cli.fr.md#sauvegardes).

## Tâches planifiées

- **Quand** : tous les jours ou certains jours à `HH:MM`, ou toutes les N heures depuis minuit. Heure de l'hôte, changements d'heure gérés.
- **Quoi** : redémarrer, arrêter, démarrer, sauvegarder, ou une commande console d'une ligne.
- Les joueurs Minecraft sont prévenus 15, 5 et 1 minute avant un redémarrage ou un arrêt planifié.
- Une sauvegarde manquée pendant que le PC était éteint est faite une fois au retour de MCSM. Les autres tâches manquées sont seulement notées.
- **Lancer** exécute une tâche tout de suite. Les 50 dernières exécutions sont gardées par serveur.
- 20 tâches au plus par serveur. Le planning tourne dans l'application ouverte ou dans `mcsm headless`.

En ligne de commande : [`mcsm schedule`](docs/cli.fr.md#tâches-planifiées).

## Joueurs

- Joueurs en ligne, et les 200 dernières arrivées et départs par serveur.
- Par joueur : première et dernière visite, temps de jeu, sessions (jusqu'à 5 000 joueurs par serveur).
- Actions : expulser, bannir, débannir, op, deop, ajouter ou retirer de la liste blanche, activer ou couper la liste blanche.
- Les listes Minecraft (`whitelist.json`, `ops.json`, `banned-players.json`, `banned-ips.json`) sont affichées et, serveur arrêté, modifiées directement.
- Les listes Hytale se gèrent avec les actions pendant que le serveur tourne.

## Fichiers des serveurs

- Onglet **Fichiers** (PC et Android) : parcourir, lire, modifier, créer et supprimer les fichiers texte du dossier du serveur.
- Fichiers texte jusqu'à 1 Mio. Les versions écrasées ou supprimées sont copiées dans l'historique du serveur, qui garde les 20 dernières de chaque fichier.
- `mcsm.toml`, `libraries/`, les fichiers de lancement et les identifiants Hytale ne sont pas modifiables.
- Un fichier modifié depuis son ouverture n'est pas écrasé.
- À distance : modifier demande un code Admin et la case **Autoriser la modification des fichiers à distance** de l'hôte.

## Explication des plantages

Après un plantage, la console affiche la cause probable et un encadré propose le correctif. Serveur arrêté : **Analyser le dernier plantage**. En ligne de commande : [`mcsm crash`](docs/cli.fr.md#plantages).

| Repéré | Correctif proposé |
|---|---|
| `UnsupportedClassVersionError` | installer la bonne version de Java |
| `OutOfMemoryError`, mémoire impossible à réserver | régler la mémoire |
| `FAILED TO BIND TO PORT` | changer de port |
| EULA non acceptée | accepter l'EULA |
| dépendance manquante ou de mauvaise version (Fabric, Quilt, Forge, NeoForge) | chercher la dépendance sur Modrinth, ou désactiver le mod |
| mod prévu pour une autre version de Minecraft | désactiver le mod |
| mod nommé dans le rapport (mixin, `-- MOD x --`, `Mod File:`) | revenir à sa version d'avant s'il vient d'être mis à jour, ou le désactiver |
| même mod installé deux fois | désactiver l'un des fichiers |
| mod pour un autre chargeur (Fabric sur Forge, mod sur Paper…) | désactiver le fichier |
| serveur bloqué (watchdog) | diagnostic du lag |
| monde illisible | restaurer une sauvegarde |

- Sources lues : le rapport de `crash-reports/` du dernier lancement, la fin de la console (ou de `logs/latest.log`), les métadonnées des mods (`fabric.mod.json`, `quilt.mod.json`, `mods.toml`, `neoforge.mods.toml`, `plugin.yml`).
- Rien n'est fait sans clic : chaque correctif demande confirmation et garde le rôle de l'opération (désactiver un mod : Admin).
- 3 plantages identiques à la suite : le redémarrage automatique est suspendu. Un démarrage à la main remet le compteur à zéro, comme une exécution de plus de 30 minutes.
- Diagnostic visible par tous les rôles, sans les chemins de l'hôte. Rapport brut : codes Admin.
- Cause non reconnue : la ligne d'erreur la plus parlante est citée.

## Ressources et diagnostic du lag

Les valeurs sont rapportées à ce que le serveur peut utiliser (ses cœurs autorisés et son `-Xmx`), pas à toute la machine.

| Mesure | Détail |
|---|---|
| CPU | charge sur les cœurs autorisés |
| Tick | charge de la boucle de jeu, en % d'un cœur (100 % = 20 TPS plus tenus ; Hytale : 30 TPS par monde) |
| Répartition | tick, chunks, GC, JIT, réseau, E/S disque, pool parallèle, autres |
| Cœurs | par cœur : part du serveur et des autres programmes |
| Threads | les 20 plus actifs |
| Mémoire | heap Java / `-Xmx`, mémoire du processus, temps passé en GC |
| Disque | Mo/s, espace par monde, mods, logs, sauvegardes, espace libre |

- Les graphiques couvrent 6 minutes (un point toutes les 2 s). Sources : `/proc` et les compteurs `hsperfdata` de la JVM, avec `jcmd` en secours.
- Le diagnostic nomme la cause : tick saturé, cœurs saturés, cœur partagé avec d'autres programmes, GC, génération de chunks, réseau, disque, JIT.
- **Cœurs alloués** (Admin) : choisir les cœurs du serveur, groupés par cache L3, avec les cœurs P/E, 3D V-Cache et SMT signalés. Appliqué à chaud avec `taskset`.

## Accès à distance

### Hôte (le PC qui fait tourner les serveurs)

1. **Paramètres → Ce PC comme hôte** : coche **Activer l'accès à distance**.
2. Crée un code par appareil : un nom, un rôle, **Générer**. Le code (`XXXX-XXXX-XXXX-XXXX`) n'est affiché qu'une fois.
3. Donne à l'appareil l'adresse (port 47820 par défaut) et l'empreinte TLS.

En ligne de commande : [`mcsm host`](docs/cli.fr.md#ouvrir-ce-pc-à-distance).

### Client (un autre PC)

1. **Paramètres → Se connecter à un autre PC** : saisis l'adresse, **Vérifier l'hôte**.
2. Compare l'empreinte avec celle de l'hôte, saisis un nom et le code, **Appairer**.
3. Le sélecteur en haut à droite bascule entre **Ce PC** et l'hôte.

En ligne de commande : [`mcsm remote`](docs/cli.fr.md#piloter-un-hôte-distant), puis `mcsm --remote <hôte> …`.

### Rôles

| Rôle | Peut |
|---|---|
| Lecture | voir les serveurs, la console, les ressources, les propriétés, les mods, les sauvegardes, le planning, les joueurs ; lire les fichiers |
| Opérateur | Lecture, plus démarrer, arrêter, redémarrer, tuer, commandes console, actions sur les joueurs, faire des sauvegardes, lancer une tâche planifiée |
| Admin | tout : créer, configurer, mods, fichiers, Java, restaurer, supprimer ou épingler des sauvegardes, modifier le planning, supprimer des serveurs, lire le journal des actions |

L'hôte vérifie le rôle à chaque requête. Un changement de rôle ou une révocation s'applique tout de suite aux sessions ouvertes.

### Sécurité

- TLS 1.3, certificat auto-signé. L'empreinte est épinglée à l'appairage.
- Le code n'est jamais stocké. L'hôte garde `SHA-256(Argon2id(code, sel))` (64 Mio, 3 passes) ; le client garde le jeton Argon2id (fichier en mode 600).
- Les codes Admin ne sont acceptés que depuis le réseau local ou un VPN (plages privées, Tailscale `100.64.0.0/10`, IPv6 ULA), sauf si tu coches **Accepter les codes Admin depuis Internet**.
- Une adresse est bloquée 15 minutes après 8 échecs, plus longtemps en cas de récidive (jusqu'à 24 h). Connexions et requêtes sont limitées en débit.
- Les codes Lecture et Opérateur voient les secrets masqués (mots de passe, jetons, URL de webhooks) dans les fichiers, les propriétés et les logs.
- Les commandes et liens `auth` de Hytale sont réservés aux codes Admin.
- Les arguments JVM qui lancent du code ou ouvrent des ports, et les chemins Java qui ne sont pas des JVM détectées, sont refusés aux clients distants et à Claude.
- Les connexions sont notées dans `remote-access.log` (Paramètres, ou `mcsm host status`).
- Un code Admin peut installer des mods, qui exécutent du code sur l'hôte : ne le donne qu'à des appareils de confiance.

## Journal des actions

Page **📜 Journal** sur le PC, **Journal des actions** sur Android (codes Admin), [`mcsm log`](docs/cli.fr.md#journal-des-actions) en ligne de commande.

- Une ligne par action qui change quelque chose : démarrer, arrêter, commande console, propriétés, mods, fichiers, sauvegardes, planning, codes d'accès, paramètres…
- Origine : ce PC, ligne de commande, Claude, planning, ou accès distant avec le nom du code, son rôle et l'adresse IP.
- Aussi : connexions distantes, codes refusés, actions refusées faute de rôle.
- Pas noté : les consultations (listes, console, lecture de fichiers).
- Jamais écrit : le contenu des fichiers, les valeurs des réglages sensibles (mots de passe, jetons, webhooks), les arguments des commandes console (seul le premier mot est gardé).
- Gardé 90 jours, 10 Mo au plus. Filtres par serveur et par origine.
- Lecture à distance réservée aux codes Admin. Hôtes antérieurs à 1.6 : pas de journal.

## Dupliquer un serveur

Onglet **Configuration** → **Dupliquer…** (PC et Android, codes Admin), ou [`mcsm duplicate`](docs/cli.fr.md#dupliquer-un-serveur).

- Copie sur le même PC, pour tester une mise à jour ou un mod sans toucher à l'original.
- Possible même si le serveur tourne : `save-off` et `save-all flush` avant la copie, `save-on` après (comme une sauvegarde).
- **Copier le monde** (par défaut) ou monde neuf : la copie génère alors un monde à son premier démarrage, avec la même graine si `server.properties` en fixe une.
- La copie arrive arrêtée, sur le premier port libre, sous le nom choisi (« (2) » ajouté s'il est pris). Planning et redémarrage automatique sont coupés. Java, mémoire et arguments JVM sont gardés.
- Copiés : mods, configuration, bibliothèques et binaires (rien à retélécharger). Non copiés : identifiants Hytale (nouvelle connexion à faire), journaux, rapports de plantage, sauvegardes.
- Refusée si un lien symbolique est dans le dossier, ou s'il resterait moins de 2 Gio libres.
- Sur Btrfs ou XFS, les fichiers partagent leurs blocs : la copie d'un gros monde est presque instantanée.

## Copier un serveur sur un autre PC

1. Sur la source : active l'accès à distance, **Autoriser la modification des fichiers à distance** et **Autoriser les transferts de serveurs**. Arrête le serveur.
2. Sur la destination : connecte-toi avec un code Admin, sélectionne le serveur, **Copier sur ce PC**.
3. Choisis un nom. **Déplacer** en option : garder l'original (par défaut), le retirer de MCSM, ou le supprimer avec ses fichiers.

- Les deux PC doivent avoir MCSM 1.4 ou plus récent.
- La copie est un instantané envoyé par morceaux de 2 Mio en TLS et vérifié en SHA-256. **Pause** et **Reprendre** gardent les octets déjà reçus.
- La copie arrive arrêtée, avec un nom et un port libres. Planning et redémarrage automatique sont coupés.
- Non copiés : identifiants d'appairage, autorisation Hytale, sauvegardes, logs. Les mondes en lien symbolique sont refusés.
- En ligne de commande, MCSM fermé : [`mcsm remote transfer`](docs/cli.fr.md#copier-un-serveur-vers-ce-pc).

## Application Android

Le téléphone ne fait tourner aucun serveur. C'est un client distant : même protocole, même TLS épinglé, mêmes codes et rôles qu'un PC.

- Appairage (adresse, empreinte, code), plusieurs hôtes.
- Liste des serveurs, console avec commandes rapides, démarrer, arrêter, redémarrer, tuer.
- Ressources et diagnostic du lag, configuration, mods (recherche Modrinth, mises à jour), sauvegardes, planning, joueurs, fichiers.
- Authentification et mise à jour Hytale ; lien de connexion Microsoft pour Horizon (Admin).
- **Créer un serveur** (Admin) : Minecraft, Hytale, Horizon ou modpack Modrinth.
- Modpacks `.mrpack` : colle un lien de téléchargement, ou ouvre le fichier avec MCSM (Partager → MCSM).
- Les boutons que le rôle n'autorise pas sont grisés.

Mise en route : sur l'hôte, génère un code (Opérateur suffit pour démarrer, arrêter et envoyer des commandes) ; sur le téléphone, **Appairer un hôte**. Hors de chez toi, utilise une adresse VPN (Tailscale) ou redirige le port 47820.

### Construire l'APK

```bash
crates/mcsm-android/build-apk.sh             # → target/release/apk/mcsm.apk
crates/mcsm-android/build-apk.sh --install   # et l'installe avec adb
```

Le premier lancement télécharge le SDK Android et le NDK r26d (environ 3 Go) et crée une clé de signature dans `~/.config/mcsm/android/`. Garde cette clé : sans elle, un nouvel APK ne s'installe pas par-dessus l'ancien.

Aperçu sur PC : `cargo run -p mcsm-android --example desktop` (`MCSM_PREVIEW_BARS=1` simule les barres système).

## Intégration Claude

### Onglet Claude

L'onglet **Claude** lance `claude -p` avec seulement le serveur MCP de MCSM, dans un dossier privé vide, sans shell, web ni outils de fichiers du PC. Cases dans les Paramètres, toutes décochées par défaut :

| Case | Autorise |
|---|---|
| Fichiers | écrire les fichiers des serveurs (sinon lecture seule) |
| Console | commandes console, arrêter, redémarrer, tuer |
| Configuration | propriétés, réglages, mods, EULA, cœurs, création, Hytale |

Les secrets sont masqués pour Claude. Supprimer un serveur et importer un dossier ne sont jamais proposés à Claude.

### Claude Code dans un terminal

```bash
mcsm register-claude --safe   # recommandé : mcsm mcp --redact --lock-config --lock-console
mcsm register-claude          # accès complet
mcsm --remote salon register-claude   # ajoute « mcsm-salon »
```

Demande ensuite à `claude`, par exemple : « démarre mon serveur Fabric et préviens-moi quand il est prêt ».

- MCSM ne protège que ses propres outils. Dans une session Claude Code sans demandes de permission, Claude a aussi ton shell et tes fichiers : n'y lis pas de logs de serveurs.
- Les actions sur les processus (démarrer, arrêter, console) demandent l'application ou `mcsm headless` en marche.
- Options pour autoriser plus ou moins : [guide de la ligne de commande](docs/cli.fr.md#claude-code).

## Ligne de commande

```bash
mcsm list                     # les serveurs et leur état
mcsm start survie             # stop, restart
mcsm logs survie -f           # suivre la console
mcsm cmd survie say Bonjour   # commande console
mcsm backup create survie
mcsm --remote salon list      # la même chose sur un hôte distant
mcsm headless                 # héberger les serveurs sans fenêtre
```

Démarrer, arrêter et utiliser la console demandent l'application (ou `mcsm headless`) en marche sur le PC qui héberge le serveur.

**[Guide de la ligne de commande](docs/cli.fr.md)** : toutes les commandes avec des exemples, serveur sans écran, accès à distance, création d'un serveur, scripts et dépannage. `mcsm --help` donne l'aide intégrée.

## Arrière-plan et icône de notification

- Fermer la fenêtre laisse MCSM tourner dans la zone de notification : serveurs, accès à distance et socket Claude restent actifs.
- Clic gauche sur l'icône : la fenêtre revient ; clic droit → **Quitter** arrête proprement les serveurs (jusqu'à 60 s), laisse finir les sauvegardes et tâches en cours (jusqu'à 60 s), puis ferme.
- Relancer MCSM affiche l'instance ouverte au lieu d'en ouvrir une deuxième.
- Sur SIGTERM, SIGINT ou SIGHUP, MCSM arrête d'abord les serveurs.

## Emplacements

| Quoi | Où |
|---|---|
| Serveurs | `~/.local/share/mcsm/servers/<id>/` (avec `mcsm.toml`) |
| Sauvegardes et historique des fichiers | `~/.local/share/mcsm/backups/<id>/` |
| Configuration | `~/.config/mcsm/config.toml` (langue, accès à distance) |
| Hôtes appairés | `~/.config/mcsm/remotes.toml` (mode 600) |
| Certificat TLS de l'hôte | `~/.config/mcsm/remote/` |
| Journal des connexions distantes | `~/.local/share/mcsm/remote-access.log` |
| Journal des actions | `~/.local/share/mcsm/actions.jsonl` (mode 600) |
| JDK installés par MCSM | `~/.local/share/mcsm/java/<version>/` |
| Socket | `$XDG_RUNTIME_DIR/mcsm.sock` |

`MCSM_HOME=/chemin` met tout dans un seul dossier (pratique pour les tests).

## Limites connues

- Linux uniquement (les mesures lisent `/proc`). Le TPS exact n'est pas lu : utilise `spark` pour profiler.
- Lance l'application ou `mcsm headless` sur un PC, pas les deux.
- Les modpacks Quilt ne sont pas pris en charge.
- Les mods Horizon natifs (code Rust hors bac à sable) ne sont pas pris en charge.
- Le téléchargeur officiel Hytale n'existe que pour x86_64 et arm64.
- Forge avant 1.17 demande exactement Java 8.
- Sous Wayland, la fenêtre peut se rouvrir à un autre endroit.
- L'onglet Claude n'existe que sur PC. Sur Android, « Ouvrir avec MCSM » ne reçoit un fichier que si MCSM était fermé.
- L'APK vise les téléphones ARM 64 bits, Android 8 et plus récents.

## Développement

```bash
cargo fmt --all
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run -p mcsm                            # application PC
cargo run -p mcsm-android --example desktop  # aperçu Android
```

- Commence par [docs/code-map.md](docs/code-map.md) (une ligne par fichier) et [AGENTS.md](AGENTS.md) (ajouter une opération, conventions).
- Chaque texte de l'interface existe dans les deux langues : `tr!("français", "English")`.
- Les classements de sécurité sont des `match` exhaustifs : une nouvelle requête du protocole ne compile pas tant qu'elle n'y est pas classée.
- Version : augmente `version` dans `Cargo.toml` et `pkgver` dans `packaging/PKGBUILD`, puis pousse une étiquette `v<version>`. Le workflow **Release** construit et teste le `.deb`, le paquet Arch, l'archive et le flake Nix, et crée une version brouillon.

## Licence

© 2026 BaRian29. [Licence MIT](LICENSE).
