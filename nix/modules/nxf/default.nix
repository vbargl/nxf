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

  # Only the user nxf has sudo, for the switch.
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

  # The API worker and timer run with the same tools and credentials.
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
    # Private service state used to resolve running revisions.
    NXF_STATE = "/var/lib/nxf";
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
      ;
  };

  config = lib.mkMerge [
    (lib.mkIf (cfg.enable || auto.enable) (import ./api.nix (runtime // { inherit group; })))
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

      users.groups.${group} = { };

      # Only the service account owns the flake and private state.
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
            # Atomic replacement needs write access to the parent, including legacy directories.
            ${pkgs.findutils}/bin/find "$flake" -xdev -mindepth 1 -name .git -prune -o \
              -type d -exec chown --no-dereference ${group}:${group} {} + -exec chmod u+rwx {} +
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
