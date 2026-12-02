self:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.nxf;
  auto = cfg.autoUpdate;
  # The group, and the user of the same name that runs the update.
  group = "nxf";
  # The user has no home. Nix needs a place for the clones of Git inputs and
  # for what it remembers between runs; all of it can be deleted at any time.
  cache = "/var/cache/nxf";
  # The socket of the tasks. Whoever is in the group may connect to it, and
  # what is behind it runs as the user nxf.
  socket = "/run/nxf/nxf.sock";

  strategy = lib.types.enum [
    "off"
    "flag"
    "report"
  ];

  # The machine's own settings first, so that its credential helpers answer
  # before the credentials file for the hosts they name.
  gitConfig =
    lib.optional (auto.git.configFile != null) {
      key = "include.path";
      value = toString auto.git.configFile;
    }
    ++ lib.concatLists (
      lib.mapAttrsToList (
        key: value:
        map (v: {
          inherit key;
          value = if builtins.isBool v then lib.boolToString v else toString v;
        }) (lib.toList value)
      ) auto.git.config
    )
    ++ lib.optional (auto.git.credentialsFile != null) {
      key = "credential.helper";
      value = "store --file=${auto.git.credentialsFile}";
    };

  # Only the user nxf has sudo, for the switch; the group only reaches the socket.
  sudoRules = [
    {
      users = [ group ];
      commands = [
        {
          command = "ALL";
          options = [ "NOPASSWD" ];
        }
      ];
    }
  ];

  # A file with tokens must stay out of the store, which everyone can read. A
  # path literal is copied there when it is interpolated.
  secretFile =
    option: example: file:
    let
      name = "services.nxf.autoUpdate.${option}";
    in
    [
      {
        assertion = file == null || !lib.hasPrefix "${builtins.storeDir}/" (toString file);
        message = "${name} is in the Nix store, where everyone can read the tokens: set it to a path outside the store, such as \"${example}\".";
      }
      {
        assertion = !builtins.isPath file;
        message = "${name} is a Nix path, which Nix copies into the store, where everyone can read the tokens: give it as a string, such as \"${example}\".";
      }
    ];

  # systemd takes the seconds as a time span.
  span = seconds: "${toString seconds}s";

  # The update may have started before a switch; use the running system's tools.
  tools = ''
    export PATH=${
      lib.makeBinPath [
        config.systemd.package
        pkgs.coreutils
      ]
    }:/run/current-system/sw/bin:$PATH
  '';

  # One hook as an executable in /etc/nxf/hooks, when the configuration has it.
  # Modules may each add lines, so every command must succeed.
  hook =
    name: script:
    lib.optionalAttrs (script != "") {
      "nxf/hooks/${name}".source = pkgs.writeShellScript "nxf-${name}-hook" ''
        set -e
        ${tools}
        ${script}
      '';
    };

  # Git reads configuration from numbered environment variables.
  gitConfigEnvironment = lib.listToAttrs (
    lib.concatLists (
      lib.imap0 (index: entry: [
        (lib.nameValuePair "GIT_CONFIG_KEY_${toString index}" entry.key)
        (lib.nameValuePair "GIT_CONFIG_VALUE_${toString index}" entry.value)
      ]) gitConfig
    )
  );

  # What every run as the user nxf has: the unit of the timer and the unit of
  # each connection of the socket. A task is the same whoever asked for it
  # because it runs here and takes nothing from the one who asked.
  runPath = [
    cfg.package
    config.nix.package
    pkgs.git
    pkgs.openssh
    # sudo, with which nh switches.
    "/run/wrappers"
  ];
  runEnvironment = {
    # Tools that want a home get the cache: Nix warns about a home
    # that another user owns.
    HOME = cache;
    XDG_CACHE_HOME = cache;
    NXF_FLAKE = cfg.flake;
    # Build records every member's `nxf status` can read.
    NXF_STATE = "/var/lib/nxf";
    NXF_HOOK_TIMEOUT = toString auto.hooks.timeout;
    # Unattended: never ask, never hang.
    GIT_TERMINAL_PROMPT = "0";
    GIT_SSH_COMMAND = "${pkgs.openssh}/bin/ssh -o BatchMode=yes -o ConnectTimeout=30";
  }
  // lib.optionalAttrs (gitConfig != [ ]) (
    gitConfigEnvironment // { GIT_CONFIG_COUNT = toString (lib.length gitConfig); }
  )
  // lib.optionalAttrs (auto.git.identity != null) {
    GIT_AUTHOR_NAME = auto.git.identity.name;
    GIT_AUTHOR_EMAIL = auto.git.identity.email;
    GIT_COMMITTER_NAME = auto.git.identity.name;
    GIT_COMMITTER_EMAIL = auto.git.identity.email;
  }
  // lib.optionalAttrs (auto.nixConfigFile != null) {
    NIX_CONFIG = "!include ${auto.nixConfigFile}";
  };
  runService = {
    User = group;
    Group = group;
    # What a run writes stays writable by the group.
    UMask = "0002";
    # systemd creates /var/cache/nxf for the user of the service.
    CacheDirectory = "nxf";
    CacheDirectoryMode = "0750";
  };
in
{
  options.services.nxf = {
    enable = lib.mkEnableOption "the nxf command for the machine's local flake";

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
        user `nxf`, which runs the update, owns it, and the group `nxf` may
        write it, so every member of the group can work with nxf.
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
        identity = lib.mkOption {
          type = lib.types.nullOr (
            lib.types.submodule {
              options = {
                name = lib.mkOption {
                  type = lib.types.str;
                  description = "The name of the author and the committer.";
                };
                email = lib.mkOption {
                  type = lib.types.str;
                  description = "The e-mail address of the author and the committer; it may be empty.";
                };
              };
            }
          );
          default = {
            name = "nxf";
            email = "";
          };
          defaultText = lib.literalExpression ''{ name = "nxf"; email = ""; }'';
          description = ''
            The identity of the lockfile commits of every task, by the timer
            and by hand: tasks run as the user `nxf`, whoever starts them. The
            e-mail is empty by default: the commits stay on the machine and
            nobody writes to their author. With null, Git's own configuration
            decides.
          '';
        };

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
              "credential.https://git.example.org.helper" = "/run/current-system/sw/bin/my-helper";
              "url.ssh://git@git.example.org/.insteadOf" = "https://git.example.org/";
            }
          '';
          description = ''
            Git settings of every task, by the timer and by hand, and so of every
            Git input that Nix fetches for them: `section.key` or
            `section.subsection.key`, as `git config` names them. A list gives a
            key several values. Not together with `configFile`.
          '';
        };

        configFile = lib.mkOption {
          type = lib.types.nullOr (lib.types.either lib.types.path lib.types.str);
          default = null;
          example = lib.literalExpression "./git.config";
          description = ''
            A Git configuration file for every task, read as `include.path`: a
            file committed beside the flake, or one outside the store. The user
            `nxf` must be able to read it. Not together with `config`; put
            tokens in `credentialsFile`, not here.
          '';
        };

        credentialsFile = lib.mkOption {
          type = lib.types.nullOr lib.types.path;
          default = null;
          example = "/run/secrets/nxf-git-credentials";
          description = ''
            A file in the format of git-credential-store, one
            `https://user:token@host` line per host, for inputs fetched with Git
            over HTTPS. It may be anywhere outside the Nix store; the user
            `nxf` must be able to read it, and nobody else should. Give it as a
            string: Nix copies a path literal into the store.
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
  };

  config = lib.mkMerge [
    (lib.mkIf (cfg.enable || auto.enable) {
      environment.systemPackages = [ cfg.package ];
      environment.variables.NXF_FLAKE = cfg.flake;

      # Whoever is in this group works with nxf: they write the flake and the
      # state of the updater. The user nxf owns both, always.
      users.groups.${group} = { };

      # Every task runs as this user, not as root and not as the one who asked
      # for it: by the timer, and by hand through the socket. It is the owner
      # of the process and no person: it has no home, and what it needs to
      # reach private inputs is given to it by path. Only the switch is
      # elevated, with sudo, and that needs no password: nh calls sudo for it,
      # and an unattended run cannot answer. The group has no sudo: it reaches
      # the user nxf only through the socket, which runs tasks and nothing else.
      users.users.${group} = {
        isSystemUser = true;
        inherit group;
        description = "nxf automatic updates";
      };
      security.sudo.extraRules = lib.mkIf config.security.sudo.enable sudoRules;
      security.sudo-rs.extraRules = lib.mkIf config.security.sudo-rs.enable sudoRules;

      assertions = [
        {
          assertion = config.security.sudo.enable || config.security.sudo-rs.enable;
          message = "services.nxf needs sudo: the user ${group} switches the system with it. Set security.sudo.enable or security.sudo-rs.enable to true.";
        }
      ];

      # A task that a person starts is run by this unit, once for each
      # connection, with the connection as its input and output. nxf finds the
      # socket at this place, with no variable.
      systemd.sockets.nxf = {
        description = "Run nxf tasks as the user ${group}";
        wantedBy = [ "sockets.target" ];
        listenStreams = [ socket ];
        socketConfig = {
          Accept = true;
          SocketMode = "0660";
          SocketUser = "root";
          SocketGroup = group;
          MaxConnections = 8;
        };
      };
      systemd.services."nxf@" = {
        description = "Run an nxf task as the user ${group}";
        # The switch a task performs must not stop or restart it.
        restartIfChanged = false;
        stopIfChanged = false;
        unitConfig.X-StopOnRemoval = false;
        path = runPath;
        environment = runEnvironment;
        serviceConfig = runService // {
          StandardInput = "socket";
          StandardOutput = "socket";
          StandardError = "journal";
          ExecStart = "${lib.getExe cfg.package} serve";
        };
      };

      # Git refuses a checkout another user owns, and the user nxf owns this
      # one: root and the other members of the group would be refused.
      programs.git.enable = lib.mkDefault true;
      programs.git.config.safe.directory = [ cfg.flake ];

      systemd.tmpfiles.rules = [
        "d /var/lib/nxf 2775 ${group} ${group} -"
        "d /var/lib/nxf/systems 2775 ${group} ${group} -"
      ];

      # Only what nxf changes is handed over: the directory, the lockfile, the
      # repository and the state. The other files, such as secrets, keep their
      # owner and mode.
      systemd.services.nxf-permissions = {
        description = "Give the user and the group ${group} the machine flake";
        wantedBy = [ "multi-user.target" ];
        after = [ "local-fs.target" ];
        path = [
          pkgs.coreutils
          pkgs.findutils
          pkgs.git
        ];
        serviceConfig = {
          Type = "oneshot";
          RemainAfterExit = true;
        };
        script = ''
          state=/var/lib/nxf
          if [ -d "$state" ]; then
            chown --recursive ${group}:${group} "$state"
            chmod --recursive g+rwX "$state"
            find "$state" -type d -exec chmod g+s {} +
          fi
          flake=${lib.escapeShellArg cfg.flake}
          [ -d "$flake" ] || exit 0
          chown ${group}:${group} "$flake"
          chmod 2775 "$flake"
          if [ -e "$flake/flake.lock" ]; then
            chown ${group}:${group} "$flake/flake.lock"
            chmod 664 "$flake/flake.lock"
          fi
          if [ -d "$flake/.git" ]; then
            # New objects and refs of any member stay usable by the others.
            # Before the owner is set: Git writes its configuration anew, as
            # root.
            git -C "$flake" config core.sharedRepository group
            chown --recursive ${group}:${group} "$flake/.git"
            chmod --recursive g+rwX "$flake/.git"
            find "$flake/.git" -type d -exec chmod g+s {} +
          fi
        '';
      };
    })

    (lib.mkIf auto.enable {
      assertions = [
        {
          assertion = cfg.flake != "";
          message = "services.nxf.autoUpdate.enable needs services.nxf.flake: set it to the directory of the machine flake, such as \"/etc/nixos\".";
        }
      ]
      ++ [
        {
          assertion = auto.git.config == { } || auto.git.configFile == null;
          message = "services.nxf.autoUpdate.git.config and git.configFile are both set: give the settings in one of them.";
        }
      ]
      ++ secretFile "git.credentialsFile" "/run/secrets/nxf-git-credentials" auto.git.credentialsFile
      ++ secretFile "nixConfigFile" "/run/secrets/nxf-nix.conf" auto.nixConfigFile;

      environment.etc =
        lib.mapAttrs' (
          name: script:
          lib.nameValuePair "nxf/health.d/${name}" {
            # Modules may each add lines to a check, so every command must succeed.
            source = pkgs.writeShellScript "nxf-health-${name}" ''
              set -e
              ${tools}
              ${script}
            '';
          }
        ) auto.health.checks
        // lib.optionalAttrs (auto.health.checks != { }) {
          # nxf reads the times after the switch, so those of the new system count.
          "nxf/health.conf".text = ''
            timeout=${toString auto.health.timeout}
            interval=${toString auto.health.interval}
          '';
        }
        // hook "check" auto.hooks.check
        // hook "failure" auto.hooks.failure;

      systemd.services.nxf-auto-update = {
        description = "Update the machine flake with nxf, build it and switch to it";
        # The switch this service performs must not stop or restart it.
        restartIfChanged = false;
        unitConfig.X-StopOnRemoval = false;
        wants = [
          "network-online.target"
          "nxf-permissions.service"
        ];
        after = [
          "network-online.target"
          "nxf-permissions.service"
        ];
        path = runPath;
        environment = runEnvironment;
        serviceConfig = runService // {
          Type = "oneshot";
          ExecStart = "${lib.getExe cfg.package} auto-update";
          TimeoutStartSec = span auto.updateTimeout;
          Nice = 10;
          IOSchedulingClass = "idle";
        };
      };

      systemd.timers.nxf-auto-update = {
        wantedBy = [ "timers.target" ];
        timerConfig = {
          OnCalendar = auto.schedule;
          RandomizedDelaySec = span auto.randomizedDelay;
          FixedRandomDelay = auto.fixedDelay;
          Persistent = true;
        };
      };
    })
  ];
}
