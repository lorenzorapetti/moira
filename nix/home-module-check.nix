# Evaluates homeModules.default through home-manager's own modules and checks
# what it writes: the config, the plugin's link, the worktrunk hook, the systemd
# user unit and the activation step.
{
  lib,
  runCommand,
  writeText,
  writeShellScript,
  python3,
  testers,
  home-manager,
  pkgs,
  module,
  package,
}: let
  # The home-manager config of a user who enables moira, with the home-manager
  # module `extra` on top.
  eval = extra:
    (home-manager.lib.homeManagerConfiguration {
      inherit pkgs;
      modules = [
        module
        {
          home = {
            username = "test";
            homeDirectory = "/home/test";
            stateVersion = "25.11";
          };
          programs.moira.enable = true;
        }
        extra
      ];
    }).config;

  # A systemctl that logs its calls. Rex runs if $REX_RUNS is set, and a start
  # fails if $START_FAILS is.
  systemctl = writeShellScript "systemctl" ''
    echo "$*" >>"$CALLS"
    case "$*" in
      "--user is-active --quiet rex.service") [ -n "''${REX_RUNS:-}" ] ;;
      "--user start moira.service") [ -z "''${START_FAILS:-}" ] ;;
      *) echo "unexpected: $*" >&2; exit 1 ;;
    esac
  '';

  full = eval {
    programs.moira.settings = {
      # A missing file is only a warning.
      include = ["private.toml"];
      refresh.interval = "5m";
      state_category = [
        {
          name = "Todo";
          kind = "open";
        }
        {
          name = "Doing";
          kind = "started";
        }
      ];
      tracker.lab = {
        kind = "orbit";
        base_url = "https://orbit.example.com";
        token_file = "/run/secrets/orbit_token";
      };
      project."/home/test/code/shop" = {
        account = "lab";
        scope = ["SHOP"];
      };
    };
    programs.worktrunk = {
      enable = true;
      package = null;
      settings.post-remove.other = "true";
    };
    systemd.user.systemctlPath = "${systemctl}";
  };
  minimal = eval {
    programs.moira = {
      worktrunkHook.enable = false;
      daemon.enable = false;
    };
    programs.worktrunk = {
      enable = true;
      package = null;
    };
  };
  noWorktrunk = eval {};
  # A name moira doesn't know.
  bad = eval {programs.moira.settings.refresh.intervall = "5m";};

  # The same settings, written by hand.
  expectedConfig = writeText "expected.toml" ''
    include = ["private.toml"]

    [refresh]
    interval = "5m"

    [[state_category]]
    name = "Todo"
    kind = "open"

    [[state_category]]
    name = "Doing"
    kind = "started"

    [tracker.lab]
    kind = "orbit"
    base_url = "https://orbit.example.com"
    token_file = "/run/secrets/orbit_token"

    [project."/home/test/code/shop"]
    account = "lab"
    scope = ["SHOP"]
  '';
  expectedWorktrunk = writeText "expected-worktrunk.toml" ''
    [post-remove]
    moira = "${lib.getExe package} forget --project {{ repo_path }} {{ branch }} --close-tab"
    other = "true"
  '';

  files = hm: hm.xdg.configFile;
  configFile = hm: (files hm)."moira/config.toml".source;
  unitPath = "systemd/user/moira.service";
  wantsPath = "systemd/user/rex.service.wants/moira.service";
  activation = writeText "activation.sh" full.home.activation.moiraDaemon.data;
in
  assert lib.assertMsg (full.programs.moira.package.outPath == package.outPath)
  "the package defaults to the flake's";
  assert lib.assertMsg (files full ? ${wantsPath})
  "rex.service wants the daemon";
  assert lib.assertMsg (!(files minimal ? "moira/config.toml"))
  "empty settings write no config.toml";
  assert lib.assertMsg (!(files minimal ? ${unitPath}) && !(minimal.home.activation ? moiraDaemon))
  "daemon.enable = false installs no unit and starts nothing";
  assert lib.assertMsg (!(minimal.programs.worktrunk.settings ? post-remove))
  "worktrunkHook.enable = false adds no hook";
  assert lib.assertMsg (full.warnings == [] && minimal.warnings == [] && lib.length noWorktrunk.warnings == 1)
  "only a hook that isn't written gives a warning";
    runCommand "home-module-check" {nativeBuildInputs = [python3];} ''
      set -eu

      python3 - ${configFile full} ${expectedConfig} \
        ${(files full)."worktrunk/config.toml".source} ${expectedWorktrunk} <<'EOF'
      import sys, tomllib
      files = [tomllib.load(open(p, "rb")) for p in sys.argv[1:]]
      for written, expected in zip(files[::2], files[1::2]):
          assert written == expected, f"{written} != {expected}"
      EOF

      # A setting moira refuses fails the build, and the log says which.
      grep -F intervall ${testers.testBuildFailure (configFile bad)}/testBuildFailure.log

      test -f ${(files full)."rex/moira".source}/init.lua

      has() {
        grep -qxF "$2" "$1" || { echo "$1 lacks: $2"; cat "$1"; exit 1; }
      }
      unit=${(files full).${unitPath}.source}
      has $unit "ExecStart=${lib.getExe package} daemon"
      has $unit "WantedBy=rex.service"
      has $unit "After=rex.service"
      has $unit "Requisite=rex.service"
      has $unit "PartOf=rex.service"
      has $unit "Restart=on-failure"
      has $unit "RestartSec=5"
      has $unit "StartLimitIntervalSec=60"
      has $unit "StartLimitBurst=5"
      has $unit "RestartPreventExitStatus=7"
      has $unit "X-Restart-Triggers=${configFile full}"
      # Either would start Rex.
      if grep -E "^(Requires|BindsTo)=" $unit; then exit 1; fi

      # Runs the activation step as home-manager does, and prints the calls.
      activate() {
        export CALLS=$PWD/calls
        : >"$CALLS"
        env "$@" bash -euo pipefail -c '
          run() { "$@"; }
          warnEcho() { echo "warning: $*"; }
          . ${activation}
        '
        cat "$CALLS"
      }
      active="--user is-active --quiet rex.service"
      start="--user start moira.service"
      [ "$(activate REX_RUNS=)" = "$active" ]
      [ "$(activate REX_RUNS=1)" = "$active"$'\n'"$start" ]
      # A daemon that can't start doesn't stop the activation.
      activate REX_RUNS=1 START_FAILS=1 | grep "^warning: "

      touch $out
    ''
