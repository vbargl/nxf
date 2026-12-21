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

  runtime = {
    inherit
      config
      lib
      cfg
      runPath
      runEnvironment
      runService
      ;
  };
in
{
  options.services.nxf = import ./options.nix {
    inherit
      self
      lib
      pkgs
      cfg
      ;
  };

  config = lib.mkMerge [
    (lib.mkIf cfg.managed { services.nxf.enable = true; })
    (lib.mkIf cfg.api.enable (import ./api.nix (runtime // { inherit group; })))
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

    (lib.mkIf auto.enable (import ./auto-update.nix (runtime // { inherit pkgs; })))
  ];
}
