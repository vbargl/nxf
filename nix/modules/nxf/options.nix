{
  self,
  lib,
  pkgs,
  cfg,
}:
let
  strategy = lib.types.enum [
    "off"
    "flag"
    "report"
  ];
in
{
  enable = lib.mkEnableOption "the nxf command for the machine's local flake";

  managed = lib.mkOption {
    type = lib.types.bool;
    default = cfg.api.enable;
    description = "Use staged automatic upgrades and restrict the socket to machine operations.";
  };

  api = {
    enable = lib.mkEnableOption "the direct mutual TLS machine API";
    listen = lib.mkOption {
      type = lib.types.str;
      default = "127.0.0.1:7443";
      description = "IP address and port for the machine API.";
    };
    ca = lib.mkOption {
      type = lib.types.str;
      default = "/etc/nxf/pki/ca.pem";
      description = "Path to a PEM bundle of trusted client CAs. Include both issuers during a planned rotation.";
    };
    cert = lib.mkOption {
      type = lib.types.str;
      default = "/etc/nxf/pki/server.pem";
    };
    key = lib.mkOption {
      type = lib.types.str;
      default = "/etc/nxf/pki/server-key.pem";
    };
  };

  package = lib.mkOption {
    type = lib.types.package;
    default = self.packages.${pkgs.stdenv.hostPlatform.system}.nxf;
    defaultText = lib.literalExpression "nxf.packages.\${system}.nxf";
    description = "The nxf package.";
  };

  flake = lib.mkOption {
    type = lib.types.str;
    default = "/etc/nixos";
    description = ''
      Directory of the machine flake: a local Git repository with a
      `flake.lock` and one configuration under `nixosConfigurations`. The
      user `nxf` owns this private directory. Members of the group `nxf`
      use the local socket to manage the machine.
    '';
  };

  autoUpdate = {
    enable = lib.mkEnableOption ''
      a timer that updates the inputs of the machine flake with nxf, commits
      each update that builds, and switches to the result
    '';

    schedule = lib.mkOption {
      type = lib.types.str;
      default = "*-*-* 00/6:00:00";
      example = "hourly";
      description = "When the update starts, as a systemd calendar expression.";
    };

    randomizedDelay = lib.mkOption {
      type = lib.types.ints.unsigned;
      default = 3600;
      description = "The update starts up to this many seconds after the schedule.";
    };

    fixedDelay = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Keep the same delay on every run. systemd derives it from the
        machine ID, so machines spread out and each keeps its own slot.
      '';
    };

    updateTimeout = lib.mkOption {
      type = lib.types.ints.positive;
      default = 10800;
      description = "The update is stopped after this many seconds.";
    };

    strategy = lib.mkOption {
      type = strategy;
      default = "report";
      description = ''
        What the automatic update does with an input that has no entry in
        `inputs`. With `off` it leaves the input alone, which is then
        updated by hand. With `flag` it tries, and an update that cannot be
        fetched or does not build is only recorded: the run goes on and
        does not fail, and `nxf status` shows the record. With `report` it
        does the same, and the `hooks.failure` runs after the run.
      '';
    };

    inputs = lib.mkOption {
      type = lib.types.attrsOf strategy;
      default = { };
      example = lib.literalExpression ''
        {
          work = "off";
          unstable = "flag";
        }
      '';
      description = ''
        The strategy of single inputs of the machine flake, by name. nxf
        reads the strategies from the configuration in the checkout, so a
        commit changes them, without a switch.
      '';
    };

    health = {
      checks = lib.mkOption {
        type = lib.types.attrsOf lib.types.lines;
        default = { };
        example = lib.literalExpression ''
          {
            "10-units" = "test -z \"$(systemctl --failed --no-legend)\"";
            "20-k3s" = "systemctl is-active --quiet k3s";
          }
        '';
        description = ''
          Shell scripts that must all succeed after an automatic switch. They
          are those of the new configuration, run in name order, and are
          repeated until all pass or `health.timeout` runs out. Then the
          previous system is activated again and the revision is not tried
          again until a newer one comes.
        '';
      };

      timeout = lib.mkOption {
        type = lib.types.ints.positive;
        default = 300;
        description = "Seconds the health checks have to pass.";
      };

      interval = lib.mkOption {
        type = lib.types.ints.unsigned;
        default = 10;
        description = "Seconds between two rounds of health checks.";
      };
    };

    hooks = {
      check = lib.mkOption {
        type = lib.types.lines;
        default = "";
        example = ''
          test "$(curl --fail --silent https://example.org/rollout)" = open
        '';
        description = ''
          A shell script that is asked before an automatic update starts.
          When one of its commands fails, the run is skipped: it reports
          `skipped` with the last line the script printed, and nothing is
          fetched, built or activated. Updates run by hand do not ask it.
        '';
      };

      failure = lib.mkOption {
        type = lib.types.lines;
        default = "";
        example = ''
          curl --fail --silent --request POST --data @"$NXF_RESULTS" https://example.org/rollout/pause
        '';
        description = ''
          A shell script that runs after an automatic update in which a
          task failed, such as a switch or a health check, which could not
          update an input whose strategy is `report`, or which could not go
          on, before or after its tasks. It finds the results of the run as
          JSON in the file `$NXF_RESULTS`.
          When it fails itself, that is reported as the result `hook`.
        '';
      };

      timeout = lib.mkOption {
        type = lib.types.ints.positive;
        default = 60;
        description = "Seconds the `hooks.check` and the `hooks.failure` each have to end.";
      };
    };

    git = {
      config = lib.mkOption {
        type = lib.types.attrsOf (
          lib.types.oneOf [
            lib.types.str
            lib.types.bool
            lib.types.int
            (lib.types.listOf lib.types.str)
          ]
        );
        default = { };
        example = lib.literalExpression ''
          {
            "user.email" = "machine@example.org";
            "credential.helper" = "store --file=/run/secrets/nxf-git-credentials";
            "credential.https://git.example.org.helper" = "/run/current-system/sw/bin/my-helper";
          }
        '';
        description = ''
          Git settings of every task, by the timer and by hand, and so of every
          Git input that Nix fetches for them: `section.key` or
          `section.subsection.key`, as `git config` names them. A list gives a
          key several values. The lockfile commits carry the name `nxf` and
          the e-mail `nxf@<hostname>.local` unless `user.name` or `user.email`
          says otherwise. Not
          together with `configFile`.
        '';
      };

      configFile = lib.mkOption {
        type = lib.types.nullOr (lib.types.either lib.types.path lib.types.str);
        default = null;
        example = lib.literalExpression "./git.config";
        description = ''
          A Git configuration file for every task, read as `include.path`: a
          file committed beside the flake, or one outside the store. The user
          `nxf` must be able to read it. Not together with `config`. Keep
          tokens out of the store: name a file outside it, such as
          `credential.helper = store --file=/run/secrets/nxf-git-credentials`.
        '';
      };
    };

    nixConfigFile = lib.mkOption {
      type = lib.types.nullOr lib.types.path;
      default = null;
      example = "/run/secrets/nxf-nix.conf";
      description = ''
        A nix.conf fragment for the update only, such as
        `access-tokens = github.com=<token>` for `github:` inputs or
        `netrc-file = <path>` for tarball inputs. It may be anywhere outside the
        Nix store; the user `nxf` must be able to read it, and nobody else
        should. Give it as a string: Nix copies a path literal into the store.
      '';
    };
  };
}
