# Code map

One line per source file: line count, path, and the file's `//!` summary. Read this before
searching the code; open only the files a task needs.

Regenerate after adding, removing or renaming files:

```bash
for f in $(git ls-files 'crates/*.rs' | grep -v '/tests'); do printf '%5s %s — %s\n' "$(wc -l <"$f")" "${f#crates/}" "$(grep -m1 '^//!' "$f" | sed 's#^//! *##' | cut -c1-100)"; done
```

## mcsm-core

```
  264 mcsm-core/src/adoptium.rs — Installation de Java (JDK Eclipse Temurin) depuis Adoptium, sans droits administrateur.
  104 mcsm-core/src/ansi.rs — Nettoyage des sorties de console : séquences d'échappement ANSI (couleurs, curseur) et
  267 mcsm-core/src/archive.rs — Extraction sûre d'une archive zip (restauration de sauvegarde, puis migration).
  813 mcsm-core/src/audit.rs — Journal des actions : qui a fait quoi, d'où et quand (`actions.jsonl`, privé).
  961 mcsm-core/src/backup.rs — Sauvegardes zip des serveurs (mondes + configuration, sans les bibliothèques).
  233 mcsm-core/src/backup/pack.rs — Compression d'une archive sur plusieurs cœurs.
   63 mcsm-core/src/console.rs — Historique partagé par le gestionnaire et les consoles de bureau et mobile.
 1825 mcsm-core/src/control.rs — Protocole de contrôle (JSON par ligne sur socket Unix) partagé par la GUI, la CLI et le serveur MCP.
  779 mcsm-core/src/crash.rs — Explication des plantages : à partir du rapport de plantage, de la fin de la console et
  198 mcsm-core/src/error.rs — Erreurs du cœur MCSM.
  701 mcsm-core/src/files.rs — Accès aux fichiers d'un serveur, confiné à son dossier.
  178 mcsm-core/src/fsutil.rs — Écritures de fichiers sûres.
 1098 mcsm-core/src/horizon.rs — Serveurs Horizon : Minecraft Java 26.3 réécrit en Rust (<https://playhorizon.dev>).
  535 mcsm-core/src/horizon_mods.rs — Mods Horizon (`.hmod`) du registre officiel, relu par l'équipe d'Horizon
  359 mcsm-core/src/http.rs — Client HTTP minimal (bloquant) avec téléchargements vérifiés.
 1069 mcsm-core/src/hytale.rs — Serveurs dédiés Hytale : installation via le `hytale-downloader` officiel,
  189 mcsm-core/src/i18n.rs — Langue de l'interface : français ou anglais.
  536 mcsm-core/src/install.rs — Création de serveurs (vanilla et moddés).
   91 mcsm-core/src/install/fabric.rs — Fabric via meta.fabricmc.net (lanceur serveur autonome).
  287 mcsm-core/src/install/forge.rs — Forge et `NeoForge` : téléchargement et exécution de l'installeur officiel.
  114 mcsm-core/src/install/mojang.rs — Manifeste officiel Mojang (versions, jar serveur vanilla, Java requis).
   78 mcsm-core/src/install/paper.rs — `PaperMC` via l'API Fill v3.
  193 mcsm-core/src/java.rs — Détection des JVM installées : celles du système (`/usr/lib/jvm/*`, `$JAVA_HOME`) et celles
  220 mcsm-core/src/jvmargs.rs — Filtrage des arguments JVM reçus par le protocole (Claude, PC distants).
   49 mcsm-core/src/lib.rs — Cœur de MCSM (Minecraft Server Manager).
  268 mcsm-core/src/logparse.rs — Analyse des lignes de console Minecraft et Hytale.
  815 mcsm-core/src/manager.rs — Le gestionnaire : registre + processus en cours + tâches de fond.
  344 mcsm-core/src/manager/catalog.rs — Création, import et suppression de serveurs.
  367 mcsm-core/src/manager/config.rs — EULA, propriétés et réglages des serveurs.
  965 mcsm-core/src/manager/content.rs — Mods et plugins.
  391 mcsm-core/src/manager/crash_ops.rs — Plantages d'un serveur : diagnostic du dernier, rapport brut, plantages identiques à la suite.
  407 mcsm-core/src/manager/duplicate.rs — Copie d'un serveur sur ce même PC : nouveau nom, premier port libre, avec ou sans le monde.
  408 mcsm-core/src/manager/content/horizon_content.rs — Onglet Mods d'un serveur Horizon : registre officiel au lieu de Modrinth.
  276 mcsm-core/src/manager/content/rollback.rs — Une copie par mod mis à jour, hors du dossier parcouru par le chargeur.
   49 mcsm-core/src/manager/horizon_ops.rs — Opérations propres aux serveurs Horizon.
  181 mcsm-core/src/manager/hytale_ops.rs — Opérations propres aux serveurs Hytale.
  120 mcsm-core/src/manager/jobs.rs — Tâches de fond visibles dans l'interface.
  854 mcsm-core/src/manager/migration.rs — Copie d'un serveur arrêté et publication atomique sur une autre machine.
  247 mcsm-core/src/manager/player_lists.rs — Listes Minecraft (liste blanche, opérateurs, bannis) : lecture, et modification directe
  725 mcsm-core/src/manager/players.rs — Présence et modération des joueurs.
  377 mcsm-core/src/manager/ports.rs — Ports réseau des serveurs : deux serveurs gérés par MCSM n'utilisent jamais le même.
  943 mcsm-core/src/manager/process.rs — Cycle de vie des processus : démarrage, arrêt, console.
  443 mcsm-core/src/manager/runtime.rs — État d'exécution d'un serveur (processus, console, joueurs, authentification Hytale).
  215 mcsm-core/src/manager/sampler.rs — Échantillonnage des ressources et allocation CPU.
 1162 mcsm-core/src/manager/scheduler.rs — Exécution des tâches planifiées, dans le processus qui fait tourner les serveurs (interface
 1222 mcsm-core/src/manager/storage.rs — Fichiers des serveurs et sauvegardes.
  240 mcsm-core/src/manager/transfer.rs — Instantanés privés et persistants des transferts entre hôtes.
  253 mcsm-core/src/manager/uploads.rs — Envoi d'un gros fichier vers l'hôte par morceaux (monde à importer) : reprise possible après
  689 mcsm-core/src/manager/worlds.rs — Mondes d'un serveur Minecraft Java : lister, créer, changer, supprimer, importer (zip, dossier
  463 mcsm-core/src/metrics.rs — Mesure des ressources **allouées** à un serveur : CPU rapporté aux cœurs autorisés
  398 mcsm-core/src/metrics/diagnose.rs — Diagnostic « d'où vient le lag ? », avec les seuils et conseils de chaque jeu.
  342 mcsm-core/src/metrics/jvm.rs — Mesures JVM : compteurs `hsperfdata` (lecture passive) et `jcmd` (heap, vidage de
  102 mcsm-core/src/metrics/procfs.rs — Analyse des fichiers `/proc` (fonctions pures).
  170 mcsm-core/src/metrics/storage.rs — Occupation disque d'un serveur (mondes Minecraft et Hytale, mods, journaux…).
  395 mcsm-core/src/metrics/threads.rs — Threads Java : rôle d'après le nom (y compris les noms abrégés par le noyau), vrais noms
  691 mcsm-core/src/mod_updates.rs — Mises à jour et retour à la version précédente des mods et plugins Modrinth.
  651 mcsm-core/src/model.rs — Modèle de données : un serveur, sa saveur (vanilla / moddé) et son état.
  614 mcsm-core/src/modrinth.rs — Client Modrinth : recherche et installation de mods/plugins (avec dépendances) et de modpacks.
  481 mcsm-core/src/mrpack.rs — Import de modpacks Modrinth (`.mrpack`) en serveur.
  369 mcsm-core/src/nbt.rs — Lecture minimale du format NBT de Minecraft (`level.dat`).
  126 mcsm-core/src/paths.rs — Emplacements XDG utilisés par MCSM.
  211 mcsm-core/src/players.rs — Joueurs des serveurs Minecraft et Hytale.
  384 mcsm-core/src/properties.rs — Lecture/écriture de `server.properties` en préservant l'ordre et les commentaires.
  448 mcsm-core/src/registry.rs — Registre des serveurs connus : dossiers gérés + serveurs importés.
  882 mcsm-core/src/remote.rs — Accès distant : un PC « hôte » expose son gestionnaire en TLS, un autre PC s'y connecte
  828 mcsm-core/src/remote/client.rs — Côté client : hôtes mémorisés, appairage et connexion épinglée.
 1769 mcsm-core/src/remote/host.rs — Côté hôte : écoute TLS, authentification et sessions.
  379 mcsm-core/src/remote/migration.rs — Réception par morceaux sur le PC de destination.
  963 mcsm-core/src/remote/redact.rs — Ce que l'hôte masque aux codes Lecture et Opérateur : secrets des fichiers de
  525 mcsm-core/src/schedule.rs — Tâches planifiées d'un serveur : modèle, validation et calcul des échéances.
   10 mcsm-core/src/sync.rs — Outils de synchronisation partagés.
   51 mcsm-core/src/timestamp.rs — Formats d'heure locale utilisés sur disque et dans le journal d'accès.
  181 mcsm-core/src/topology.rs — Topologie CPU de la machine (cœurs physiques, SMT, groupes de cache L3, cœurs P/E).
  286 mcsm-core/src/transfer.rs — Format partagé des transferts de serveurs entre PC.
```

## mcsm

```
  547 mcsm/src/claude.rs — Pilotage de Claude Code en mode non interactif (`claude -p --output-format stream-json`)
  833 mcsm/src/cli.rs — Commandes en ligne : pilotage de ce PC (via l'instance ouverte) ou d'un hôte distant.
  246 mcsm/src/cli/world.rs — `mcsm world …` : mondes d'un serveur Minecraft Java.
  819 mcsm/src/main.rs — MCSM — Minecraft & Hytale Server Manager pour Linux.
  857 mcsm/src/mcp.rs — Serveur MCP (stdio, JSON-RPC 2.0) exposant MCSM à Claude Code.
   50 mcsm/src/signals.rs — Arrêt propre sur signal.
  468 mcsm/src/target.rs — Cible des actions : ce PC (gestionnaire local) ou un hôte distant (TLS).
  883 mcsm/src/ui.rs — Interface graphique egui.
  232 mcsm/src/ui/actions.rs — Actions des boutons : en arrière-plan vers un hôte distant, dans l'ordre des clics.
  482 mcsm/src/ui/claude_tab.rs — Onglet Claude : conversation avec Claude Code, qui agit sur MCSM via le serveur MCP.
  920 mcsm/src/ui/create.rs — Fenêtre de création / import de serveur.
  359 mcsm/src/ui/hytale.rs — Éléments d'interface propres aux serveurs Hytale : authentification, options de lancement,
   60 mcsm/src/ui/journal.rs — Page « Journal » : qui a fait quoi sur les serveurs de l'hôte affiché, d'où et quand.
  557 mcsm/src/ui/migration.rs — Copie d'un hôte appairé vers ce PC.
  287 mcsm/src/ui/poller.rs — Un seul fil par hôte pour les lectures périodiques de l'interface.
  710 mcsm/src/ui/remote_ui.rs — Cartes « Accès à distance » : ce PC comme hôte, et connexion à d'autres PC.
  774 mcsm/src/ui/resources.rs — Onglet « Ressources » : CPU (cœurs alloués, threads, cœurs), mémoire, disque, diagnostic,
  473 mcsm/src/ui/servers.rs — Page « Serveurs » : liste, console, configuration, mods/plugins, sauvegardes.
  372 mcsm/src/ui/servers/backups.rs — Onglet Sauvegardes : créer, restaurer, supprimer ; rotation et sauvegarde à l'arrêt.
  643 mcsm/src/ui/servers/config.rs — Onglet Configuration.
  277 mcsm/src/ui/servers/console.rs — Onglet Console.
  352 mcsm/src/ui/servers/content.rs — Onglet Mods / Plugins.
  114 mcsm/src/ui/servers/duplicate.rs — Copier un serveur sur l'hôte affiché : carte de l'onglet Configuration et fenêtre de choix.
   68 mcsm/src/ui/servers/players.rs — Onglet Joueurs. Les commandes et les lectures réseau ne bloquent pas le dessin.
  330 mcsm/src/ui/servers/schedule.rs — Onglet Planning : tâches planifiées, prochaines exécutions et historique.
  480 mcsm/src/ui/servers/worlds.rs — Onglet Mondes : lister, créer, changer, supprimer, importer (zip ou dossier solo), exporter.
  423 mcsm/src/ui/settings.rs — Page « Paramètres » : accès distant, Claude Code, Java, emplacements.
   72 mcsm/src/ui/single.rs — Une seule fenêtre MCSM à la fois.
  204 mcsm/src/ui/theme.rs — Thème de MCSM : fond ardoise profond, accent sarcelle/cyan.
  290 mcsm/src/ui/tray.rs — Icône dans la zone de notification (protocole `StatusNotifierItem`, KDE Plasma et
```

## mcsm-widgets

```
  234 mcsm-widgets/src/action_log.rs — Journal des actions, commun au bureau et au téléphone : qui a fait quoi, d'où et quand.
  267 mcsm-widgets/src/crash.rs — Explication d'un plantage, commune au bureau et au téléphone : causes reconnues,
  625 mcsm-widgets/src/files.rs — Fichiers d'un serveur : parcourir, lire, modifier, créer et supprimer, sur PC et téléphone.
   20 mcsm-widgets/src/lib.rs — Composants communs aux deux interfaces. Le client gère les requêtes en arrière-plan.
  393 mcsm-widgets/src/players.rs — Onglet commun au bureau et au téléphone.
   53 mcsm-widgets/src/task.rs — Calcul de fond avec réveil de l'interface à la fin.
   54 mcsm-widgets/src/ui_test.rs — Simulation des gestes pour les tests des deux clients.
  421 mcsm-widgets/src/ui_tests.rs — Gestes sur un écran de téléphone, sans fenêtre ni réseau.
  350 mcsm-widgets/src/updates.rs — Recherche Modrinth et retour à la version précédente, sur PC et téléphone.
```

## mcsm-android

```
    5 mcsm-android/examples/desktop.rs — Aperçu de l'application mobile sur PC.
  453 mcsm-android/src/app.rs — Application : navigation entre les hôtes, la liste des serveurs et un serveur.
  331 mcsm-android/src/backups.rs — Onglet Sauvegardes : créer, restaurer, supprimer ; rotation et sauvegarde à l'arrêt.
  530 mcsm-android/src/create.rs — Assistant de création d'un serveur sur le PC hôte.
  290 mcsm-android/src/create/catalog.rs — Catalogues de versions et de modpacks consultés par le PC hôte.
   32 mcsm-android/src/horizon.rs — Horizon sur le téléphone : lien de connexion Microsoft.
  173 mcsm-android/src/host.rs — Connexion à un hôte MCSM et actions envoyées depuis l'interface.
  442 mcsm-android/src/hosts.rs — Hôtes appairés et appairage d'un nouvel hôte (empreinte TLS puis code de connexion).
  404 mcsm-android/src/hytale.rs — Serveurs Hytale : authentification du serveur, options de lancement et mise à jour.
   98 mcsm-android/src/insets.rs — Zone sûre : l'espace pris par la barre d'état (en haut) et la barre de navigation (en bas).
  204 mcsm-android/src/intent.rs — Fichier transmis par Android au lancement : « Ouvrir avec MCSM » (`VIEW`) ou
  126 mcsm-android/src/lib.rs — MCSM mobile : client Android de l'accès distant de MCSM.
  168 mcsm-android/src/pack.rs — Modpack `.mrpack` venu du téléphone : fichier ouvert avec MCSM, ou lien téléchargé.
  771 mcsm-android/src/resources.rs — Onglet « Ressources » : CPU, thread principal, mémoire et disque rapportés à ce qui est
  319 mcsm-android/src/schedule.rs — Onglet Planning : tâches planifiées, prochaines exécutions et historique.
 1827 mcsm-android/src/server.rs — Page d'un serveur : console, configuration, mods / plugins, sauvegardes.
  737 mcsm-android/src/session.rs — Session sur un hôte : liste des serveurs, tâches de fond, page d'un serveur.
   99 mcsm-android/src/task.rs — Travail en arrière-plan : le réseau ne bloque jamais l'interface.
  228 mcsm-android/src/theme.rs — Thème de MCSM (ardoise profonde, accent sarcelle), dimensionné pour le tactile.
  252 mcsm-android/src/worlds.rs — Onglet Mondes : lister, créer, changer, supprimer. L'import et l'export de fichiers se font
```

