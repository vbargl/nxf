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

  # The identity of the lockfile commits first: the name nxf and an address of
  # the machine that nobody receives mail at, as the commits stay on the
  # machine. The machine's own settings come after it and so override it.
  gitConfig = [
    {
      key = "user.name";
      value = "nxf";
    }
    {
      key = "user.email";
      value = "nxf@${config.networking.hostName}.local";
    }
  ]
  ++ lib.optional (auto.git.configFile != null) {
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
  );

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
    NXF_MANAGED = if cfg.managed then "1" else "0";
    NXF_HOOK_TIMEOUT = toString auto.hooks.timeout;
    # Unattended: never ask, never hang.
    GIT_TERMINAL_PROMPT = "0";
    GIT_SSH_COMMAND = "${pkgs.openssh}/bin/ssh -o BatchMode=yes -o ConnectTimeout=30";
  }
  // gitConfigEnvironment
  // {
    GIT_CONFIG_COUNT = toString (lib.length gitConfig);
  }
  // lib.optionalAttrs (auto.nixConfigFile != null) {
    NIX_CONFIG = "!include ${auto.nixConfigFile}";
  };
  runService = {
    User = group;
    Group = group;
    UMask = "0077";
    # Wants + After avoids stopping a switch that restarts the permissions unit.
    ExecStartPre = [
      "${config.systemd.package}/bin/systemctl is-active --quiet nxf-permissions.service"
      (pkgs.writeShellScript "nxf-check-permissions" ''
        set -eu
        for dir in "$NXF_FLAKE" "$NXF_STATE" "$NXF_STATE/systems" "$HOME"; do
          if [ "$(${pkgs.coreutils}/bin/stat -c '%a:%U:%G' -- "$dir")" != 700:nxf:nxf ]; then
            echo "Expected a private nxf directory at $dir. Restart nxf-permissions.service." >&2
            exit 1
          fi
        done
      '')
    ];
    # systemd creates /var/cache/nxf for the user of the service.
    CacheDirectory = "nxf";
    CacheDirectoryMode = "0700";
  };
in
{
  options.services.nxf = {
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
  };

  config = lib.mkMerge [
    (lib.mkIf cfg.managed { services.nxf.enable = true; })
    (lib.mkIf cfg.api.enable {
      systemd.sockets.nxf-worker = {
        wantedBy = [ "sockets.target" ];
        listenStreams = [ "/run/nxf/worker.sock" ];
        socketConfig = {
          Accept = true;
          SocketMode = "0600";
          SocketUser = group;
          MaxConnections = 16;
          RemoveOnStop = true;
        };
      };
      systemd.services."nxf-worker@" = {
        wants = [ "nxf-permissions.service" ];
        after = [ "nxf-permissions.service" ];
        restartIfChanged = false;
        stopIfChanged = false;
        unitConfig.X-StopOnRemoval = false;
        path = runPath;
        environment = runEnvironment;
        serviceConfig = runService // {
          StandardInput = "socket";
          StandardOutput = "socket";
          StandardError = "journal";
          ExecStart = "${lib.getExe cfg.package} api-worker";
        };
      };
      systemd.paths.nxf-credentials = {
        wantedBy = [ "multi-user.target" ];
        pathConfig.PathChanged = [
          cfg.api.ca
          cfg.api.cert
          cfg.api.key
        ];
      };
      systemd.services.nxf-credentials = {
        serviceConfig = {
          Type = "oneshot";
          ExecStart = "${config.systemd.package}/bin/systemctl try-restart nxf-api.service";
        };
      };
      assertions = [
        {
          assertion =
            cfg.managed
            && builtins.all (p: lib.hasPrefix "/" p && !(lib.hasPrefix "/nix/store/" p)) [
              cfg.api.ca
              cfg.api.cert
              cfg.api.key
            ];
          message = "The nxf API needs managed mode and absolute credential paths outside the Nix store.";
        }
      ];
      systemd.services.nxf-api = {
        requires = [ "nxf-worker.socket" ];
        description = "Manage this machine over mutual TLS";
        wantedBy = [ "multi-user.target" ];
        wants = [
          "network-online.target"
          "nxf-permissions.service"
        ];
        after = [
          "network-online.target"
          "nxf-permissions.service"
        ];
        environment = runEnvironment // {
          NXF_API_SOCKET = "/run/nxf/worker.sock";
        };
        serviceConfig = runService // {
          LoadCredential = [
            "ca:${cfg.api.ca}"
            "cert:${cfg.api.cert}"
            "key:${cfg.api.key}"
          ];
          ExecStart = "${lib.getExe cfg.package} api --listen ${lib.escapeShellArg cfg.api.listen} --ca %d/ca --cert %d/cert --key %d/key";
          Restart = "on-failure";
          RestartSec = 5;
        };
      };
    })
    (lib.mkIf (cfg.enable || auto.enable) {
      systemd.services.nxf-recover = {
        description = "Recover interrupted nxf changes and expire trials";
        wants = [ "nxf-permissions.service" ];
        after = [ "nxf-permissions.service" ];
        unitConfig = {
          ConditionPathExists = "/var/lib/nxf/transaction.json";
          StartLimitIntervalSec = 0;
          X-StopOnRemoval = false;
        };
        restartIfChanged = false;
        stopIfChanged = false;
        path = runPath;
        environment = runEnvironment;
        serviceConfig = runService // {
          Type = "oneshot";
          TimeoutStartSec = "infinity";
          ExecStart = "${lib.getExe cfg.package} recover";
        };
      };
      systemd.timers.nxf-recover = {
        unitConfig.X-StopOnRemoval = false;
        wantedBy = [ "timers.target" ];
        timerConfig = {
          OnCalendar = "*-*-* *:*:*";
          AccuracySec = "100ms";
        };
      };
      environment.systemPackages = [ cfg.package ];
      environment.variables.NXF_FLAKE = cfg.flake;

      # Membership grants access to the socket.
      users.groups.${group} = { };

      # Every task runs as this user, not as root and not as the one who asked
      # for it: by the timer, and by hand through the socket. It is the owner
      # of the process and no person: it has no home, and what it needs to
      # reach private inputs is given to it by path. Only the switch is
      # elevated, with sudo, and that needs no password: nh calls sudo for it,
      # and an unattended run cannot answer. The group has no sudo: it reaches
      # the user nxf only through the socket.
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
        description = "Manage the local machine through nxf";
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
        description = "Run an nxf request as the user ${group}";
        wants = [ "nxf-permissions.service" ];
        after = [ "nxf-permissions.service" ];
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

      # Root can inspect the repository owned by nxf.
      programs.git.enable = lib.mkDefault true;
      programs.git.config.safe.directory = [ cfg.flake ];

      systemd.tmpfiles.rules = [
        "d /var/lib/nxf 0700 ${group} ${group} -"
        "d /var/lib/nxf/systems 0700 ${group} ${group} -"
        "d ${cache} 0700 ${group} ${group} -"
      ];

      # Only what nxf changes is handed over: the directory, the lockfile, the
      # repository and the state. The other files, such as secrets, keep their
      # owner and mode.
      systemd.services.nxf-permissions = {
        description = "Make the machine flake and state private to ${group}";
        wantedBy = [ "multi-user.target" ];
        after = [
          "local-fs.target"
          "systemd-tmpfiles-setup.service"
        ];
        path = [
          pkgs.coreutils
          pkgs.git
        ];
        serviceConfig = {
          Type = "oneshot";
          RemainAfterExit = true;
        };
        script = ''
          umask 0077
          reject_link() {
            if [ -L "$1" ]; then
              echo "Refusing to manage symlink $1" >&2
              exit 1
            fi
          }
          private_tree() {
            chown --recursive --no-dereference ${group}:${group} "$1"
            chmod --recursive go-rwx,g-s "$1"
          }
          state=/var/lib/nxf
          reject_link "$state"
          reject_link "$state/systems"
          private_tree "$state"
          flake=${lib.escapeShellArg cfg.flake}
          [ -n "$flake" ] || exit 0
          if [ "$flake" = / ] || [ "$(realpath -m -- "$flake")" != "$flake" ]; then
            echo "Expected an absolute, canonical machine flake directory other than /" >&2
            exit 1
          fi
          [ -d "$flake" ] || exit 0
          # Five digits also clear the old setgid bit on directories.
          chmod 00700 "$flake"
          chown ${group}:${group} "$flake"
          ${lib.optionalString cfg.managed ''
            # Atomic replacement needs write access to the parent, including legacy directories.
            ${pkgs.findutils}/bin/find "$flake" -xdev -mindepth 1 -name .git -prune -o \
              -type d -exec chown --no-dereference ${group}:${group} {} + -exec chmod u+rwx {} +
          ''}
          reject_link "$flake/flake.lock"
          if [ -e "$flake/flake.lock" ]; then
            chown ${group}:${group} "$flake/flake.lock"
            chmod 0600 "$flake/flake.lock"
          fi
          reject_link "$flake/.git"
          if [ -d "$flake/.git" ]; then
            reject_link "$flake/.git/config"
            # Git returns 5 if the setting was already absent.
            git config --file "$flake/.git/config" --unset-all core.sharedRepository || [ "$?" = 5 ]
            private_tree "$flake/.git"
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
