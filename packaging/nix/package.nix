# Paquet Nix de MCSM (application PC). Utilisé par ../../flake.nix.
{
  lib,
  rustPlatform,
  makeWrapper,
  pkg-config,
  # Fournisseur TLS de rustls (aws-lc-rs) : nixpkgs impose la bibliothèque système
  # (AWS_LC_SYS_USE_SYSTEM=1 dans cargoSetupHook) au lieu de la compiler depuis les sources.
  aws-lc,
  dbus,
  # Chargées au démarrage par l'interface (egui / winit) : absentes du chemin de
  # recherche des bibliothèques sur NixOS, elles sont ajoutées par le lanceur.
  libGL,
  libxkbcommon,
  wayland,
  xorg,
  # Outils appelés par MCSM.
  coreutils,
  gnutar,
  gzip,
  util-linux,
  xdg-utils,
}:

let
  manifest = (lib.importTOML ../../Cargo.toml).workspace.package;
in
rustPlatform.buildRustPackage {
  pname = "mcsm";
  inherit (manifest) version;

  src = lib.cleanSourceWith {
    src = ../..;
    # Le dossier target/ et les fichiers de makepkg n'ont rien à faire dans la source.
    filter =
      path: _type:
      let
        rel = lib.removePrefix (toString ../.. + "/") (toString path);
      in
      !(builtins.elem rel [
        "target"
        "packaging/pkg"
        "packaging/src"
      ])
      && !(lib.hasSuffix ".pkg.tar.zst" rel);
  };

  cargoLock.lockFile = ../../Cargo.lock;

  cargoBuildFlags = [
    "-p"
    "mcsm"
  ];
  # Les tests tournent dans la CI ; certains attendent un système de fichiers ordinaire.
  doCheck = false;

  nativeBuildInputs = [
    makeWrapper
    pkg-config
  ];
  buildInputs = [ aws-lc ];

  postInstall = ''
    install -Dm644 packaging/mcsm.desktop $out/share/applications/mcsm.desktop
    install -Dm644 packaging/mcsm.svg $out/share/icons/hicolor/scalable/apps/mcsm.svg
    install -Dm644 packaging/mcsm-headless.service $out/lib/systemd/user/mcsm-headless.service
    substituteInPlace $out/lib/systemd/user/mcsm-headless.service \
      --replace-fail /usr/bin/mcsm $out/bin/mcsm
  '';

  postFixup = ''
    wrapProgram $out/bin/mcsm \
      --prefix LD_LIBRARY_PATH : ${
        lib.makeLibraryPath [
          dbus
          libGL
          libxkbcommon
          wayland
          xorg.libX11
          xorg.libXcursor
          xorg.libXi
          xorg.libXrandr
        ]
      } \
      --suffix PATH : ${
        lib.makeBinPath [
          coreutils
          gnutar
          gzip
          util-linux
          xdg-utils
        ]
      }
  '';

  # rfd charge libdbus par son nom lors de l'ouverture d'un sélecteur de fichiers.
  # Vérifier sa résolution dans l'environnement du lanceur, sans session graphique.
  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    env -i LD_DEBUG=libs LD_PRELOAD=libdbus-1.so.3 "$out/bin/mcsm" --version 2>loader.log
    grep -F 'calling init: ${lib.getLib dbus}/lib/libdbus-1.so.3' loader.log
    runHook postInstallCheck
  '';

  meta = {
    description = "Minecraft & Hytale server manager with a GUI, remote access and Claude Code integration";
    homepage = "https://github.com/BaRian29/MCSM";
    license = lib.licenses.mit;
    platforms = lib.platforms.linux;
    mainProgram = "mcsm";
  };
}
