# programs.moira: installs moira, writes config.toml from `settings`, links the
# plugin into Rex's config folder, adds the worktrunk hook, and runs the daemon
# beside Rex. The flake passes itself in, for the default package.
self: {
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.programs.moira;
  moira = lib.getExe cfg.package;
  toml = pkgs.formats.toml {};
  # No settings, no config.toml: moira keeps its defaults.
  hasSettings = cfg.settings != {};
  # A config moira refuses fails the build.
  configFile = pkgs.runCommand "moira-config.toml" {} ''
    ${moira} config check ${toml.generate "config.toml" cfg.settings}
    cp ${toml.generate "config.toml" cfg.settings} $out
  '';
in {
  options.programs.moira = {
    enable = lib.mkEnableOption "moira, which follows a piece of work from an Issue to its cleanup";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "moira.packages.\${pkgs.stdenv.hostPlatform.system}.default";
      description = "The moira package to use.";
    };

    settings = lib.mkOption {
      inherit (toml) type;
      default = {};
      example = lib.literalExpression ''
        {
          tracker.work = {
            kind = "linear";
            token_file = "/run/secrets/linear_api_key";
          };
          project."/home/me/code/shop" = {
            account = "work";
            scope = ["ENG"];
          };
        }
      '';
      description = ''
        The contents of `config.toml`. Nothing is written when empty. The
        build checks them with `moira config check`, which doesn't look at
        whether paths and tokens exist. They end up in the Nix store, which
        everyone can read, so give a token by its `token_file` or
        `token_command`.
      '';
    };

    worktrunkHook.enable =
      lib.mkEnableOption "the worktrunk hook that has moira forget a Worktree removed with `wt`, and close its Tabs"
      // {default = true;};

    daemon.enable =
      lib.mkEnableOption "the systemd user service that runs `moira daemon` while Rex runs"
      // {default = true;};
  };

  config = lib.mkIf cfg.enable (lib.mkMerge [
    {
      home.packages = [cfg.package];

      xdg.configFile = {
        "moira/config.toml" = lib.mkIf hasSettings {source = configFile;};
        # Rex finds `require("moira")` in its config folder.
        "rex/moira".source = "${cfg.package}/share/moira/lua/moira";
      };
    }

    (lib.mkIf cfg.worktrunkHook.enable {
      # A named entry, so that it can sit beside other post-remove hooks.
      programs.worktrunk.settings.post-remove.moira = "${moira} forget --project {{ repo_path }} {{ branch }} --close-tab";

      warnings = lib.optional (!config.programs.worktrunk.enable) ''
        programs.moira.worktrunkHook has no effect, because programs.worktrunk
        is off and so its config isn't written. Turn that on, with
        `package = null` if wt comes from elsewhere, or turn the hook off.
      '';
    })

    (lib.mkIf cfg.daemon.enable {
      systemd.user.services.moira = {
        Unit = {
          Description = "moira daemon, which follows Rex";
          After = ["rex.service"];
          # Never Requires= or BindsTo=, which would start Rex.
          Requisite = ["rex.service"];
          PartOf = ["rex.service"];
          StartLimitIntervalSec = 60;
          StartLimitBurst = 5;
          # Restart on `home-manager switch` when the settings change.
          X-Restart-Triggers = lib.optional hasSettings configFile;
        };
        Service = {
          ExecStart = "${moira} daemon";
          Restart = "on-failure";
          RestartSec = 5;
          # A newer moira wrote the state: starting again wouldn't help.
          RestartPreventExitStatus = 7;
        };
        Install.WantedBy = ["rex.service"];
      };

      # home-manager only starts new units that a target wants, and Rex keeps
      # running across switches. So start it here, unless Rex is stopped.
      home.activation.moiraDaemon = lib.hm.dag.entryAfter ["reloadSystemd"] ''
        moiraSystemctl() {
          XDG_RUNTIME_DIR="''${XDG_RUNTIME_DIR:-/run/user/$(id -u)}" \
            ${config.systemd.user.systemctlPath} --user "$@"
        }
        if moiraSystemctl is-active --quiet rex.service; then
          run moiraSystemctl start moira.service \
            || warnEcho "Can't start moira.service. See: journalctl --user -u moira"
        fi
        unset -f moiraSystemctl
      '';
    })
  ]);
}
