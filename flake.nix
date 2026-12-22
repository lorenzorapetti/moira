{
  description = "moira — follows a piece of work from an Issue to its Worktree, Tabs, PR and cleanup";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    systems.url = "github:nix-systems/default-linux";
    rust-overlay.url = "github:oxalica/rust-overlay";
    rust-overlay.inputs.nixpkgs.follows = "nixpkgs";
    # Only for the check that evaluates homeModules.default.
    home-manager.url = "github:nix-community/home-manager";
    home-manager.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = {
    self,
    nixpkgs,
    systems,
    rust-overlay,
    home-manager,
  }: let
    forEachSystem = f:
      nixpkgs.lib.genAttrs (import systems) (system:
        f (import nixpkgs {
          inherit system;
          overlays = [rust-overlay.overlays.default];
        }));
  in {
    # The dev shell lives in devenv.nix; this flake is for installing moira.
    packages = forEachSystem (pkgs: let
      # The toolchain pinned by rust-toolchain.toml, as in the dev shell.
      toolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
    in {
      moira = pkgs.callPackage ./nix/package.nix {
        rustPlatform = pkgs.makeRustPlatform {
          cargo = toolchain;
          rustc = toolchain;
        };
      };
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.moira;
    });

    apps = forEachSystem (pkgs: {
      default = {
        type = "app";
        meta.description = "Run moira";
        program = pkgs.lib.getExe self.packages.${pkgs.stdenv.hostPlatform.system}.moira;
      };
    });

    homeModules.default = import ./nix/home-module.nix self;

    checks = forEachSystem (pkgs: let
      package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
    in {
      package = pkgs.callPackage ./nix/package-check.nix {moira = package;};
      home-module = pkgs.callPackage ./nix/home-module-check.nix {
        inherit home-manager package;
        module = self.homeModules.default;
      };
    });

    formatter = forEachSystem (pkgs: pkgs.alejandra);
  };
}
