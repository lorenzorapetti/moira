{pkgs, ...}: let
  # The upstream release binary, because nixpkgs has only one wt version and
  # the suite runs on two. To bump the newest: change the version and hash here
  # and `NEWEST_TESTED` in src/wt.rs, adjust the versions in
  # tests/cli/version.rs, then run the suite. Get the hash with
  #   nix store prefetch-file https://github.com/max-sixty/worktrunk/releases/download/v<version>/worktrunk-x86_64-unknown-linux-musl.tar.xz
  worktrunk = version: hash:
    pkgs.stdenvNoCC.mkDerivation {
      pname = "worktrunk";
      inherit version;
      src = pkgs.fetchurl {
        url = "https://github.com/max-sixty/worktrunk/releases/download/v${version}/worktrunk-x86_64-unknown-linux-musl.tar.xz";
        inherit hash;
      };
      installPhase = "install -Dm755 wt $out/bin/wt";
      meta.platforms = ["x86_64-linux"];
    };

  oldestWt = worktrunk "0.84.0" "sha256-amsv4fxjD5RAK5MbcSDI/uzW0QdhxvNrOqkTwEHGH9U=";
  newestWt = worktrunk "0.85.1" "sha256-q9qcwuXxGT02NN7zxNoL3c/gDFwiO9eYJPO0EiybgSI=";
in {
  languages.rust = {
    enable = true;
    # Resolved through rust-overlay.
    toolchainFile = ./rust-toolchain.toml;
  };

  packages = [
    pkgs.git
    newestWt
    pkgs.zoxide
    # The Lua version Rex runs, for the tests of the plugin.
    (pkgs.lua5_1.withPackages (lua: [lua.dkjson]))
  ];

  scripts.test-oldest-wt = {
    description = "Run the suite on the oldest supported wt";
    exec = ''
      export PATH="${oldestWt}/bin:$PATH"
      wt --version
      exec cargo test "$@"
    '';
  };

  enterTest = ''
    wt --version
    cargo test
  '';
}
