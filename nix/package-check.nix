# Checks what `nix build` made: the plugin, and which wt moira runs.
{
  runCommand,
  writeShellScriptBin,
  coreutils,
  jq,
  moira,
}: let
  usersWt = writeShellScriptBin "wt" "echo 'wt v0.0.1'";
in
  runCommand "moira-package-check" {nativeBuildInputs = [jq];} ''
    set -eu
    export HOME=$PWD

    test -f ${moira}/share/moira/lua/moira/init.lua

    # With no wt on PATH, it runs the one of the package. Its version comes from
    # nixpkgs, so this fails when an update of flake.lock leaves the range.
    PATH=${coreutils}/bin ${moira}/bin/moira version --json >own.json
    jq -e '.wt.supported' own.json || { cat own.json; exit 1; }

    # The user's own wins.
    PATH=${usersWt}/bin:$PATH ${moira}/bin/moira version --json >users.json
    jq -e '.wt.version == "0.0.1"' users.json || { cat users.json; exit 1; }

    touch $out
  ''
