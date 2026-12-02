{
  description = "MCSM — Minecraft & Hytale Server Manager";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAll (pkgs: rec {
        mcsm = pkgs.callPackage ./packaging/nix/package.nix { };
        default = mcsm;
      });

      apps = forAll (pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.mcsm}/bin/mcsm";
        };
      });

      # À ajouter dans `nixpkgs.overlays` d'une configuration NixOS.
      overlays.default = final: _prev: {
        mcsm = final.callPackage ./packaging/nix/package.nix { };
      };
    };
}
