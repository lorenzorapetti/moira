# The binary, and the Rex plugin in share/moira/lua.
{
  lib,
  rustPlatform,
  makeBinaryWrapper,
  pkg-config,
  aws-lc,
  git,
  worktrunk,
}: let
  cargoToml = lib.importTOML ../Cargo.toml;
in
  rustPlatform.buildRustPackage {
    pname = cargoToml.package.name;
    inherit (cargoToml.package) version;

    src = lib.fileset.toSource {
      root = ../.;
      fileset = lib.fileset.unions [
        ../Cargo.toml
        ../Cargo.lock
        ../src
        ../lua
      ];
    };

    cargoLock.lockFile = ../Cargo.lock;

    nativeBuildInputs = [makeBinaryWrapper pkg-config];
    # For aws-lc-sys, the crypto of ureq's TLS: nixpkgs has it link the system's.
    buildInputs = [aws-lc];

    # The suite runs in devenv, on both wt versions.
    doCheck = false;

    # At the end of PATH, so that the user's own git and wt win.
    postInstall = ''
      mkdir -p $out/share/moira
      cp -r lua $out/share/moira/lua
      wrapProgram $out/bin/moira \
        --inherit-argv0 \
        --suffix PATH : ${lib.makeBinPath [git worktrunk]}
    '';

    meta = {
      description = "Follows a piece of work from an Issue to its Worktree, Tabs, PR and cleanup";
      mainProgram = cargoToml.package.name;
      platforms = lib.platforms.linux;
    };
  }
