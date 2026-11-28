{
  description = "snip: a personal activity timer for Linux (CLI, TUI and a small sync server)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      inherit (nixpkgs) lib;
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      packagesFor = pkgs: {
        snip = pkgs.callPackage ./nix/package.nix { crate = "snip"; };
        snip-server = pkgs.callPackage ./nix/package.nix { crate = "snip-server"; };
      };
    in
    {
      packages = forAllSystems (
        pkgs:
        let
          packages = packagesFor pkgs;
        in
        packages
        // {
          default = packages.snip;
          # `nix build .#snip-server-image && podman load < result`
          snip-server-image = pkgs.callPackage ./nix/image.nix { inherit (packages) snip-server; };
        }
      );

      overlays.default = final: _prev: packagesFor final;

      # programs.snip for home-manager, services.snip-server for NixOS.
      homeManagerModules.default = import ./nix/home-manager.nix self;
      nixosModules.default = import ./nix/nixos.nix self;

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ (packagesFor pkgs).snip ];
          packages = with pkgs; [
            clippy
            rustfmt
            rust-analyzer
          ];
        };
      });

      checks = forAllSystems packagesFor;

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
