# Evaluates the module with its defaults and with the options set, and checks
# the generated units, the group and the permissions of the flake, the
# refusals of a configuration that cannot work, the rule of sudo-rs, and the
# types of the durations.
{
  self,
  nixpkgs,
  pkgs,
}:

let
  system =
    module:
    (nixpkgs.lib.nixosSystem {
      inherit (pkgs.stdenv.hostPlatform) system;
      modules = [
        self.nixosModules.default
        module
        {
          networking.hostName = "machine";
          boot.loader.grub.enable = false;
          fileSystems."/" = {
            device = "none";
            fsType = "tmpfs";
          };
          system.stateVersion = "26.05";
        }
      ];
    }).config;

  root = system {
    services.nxf.autoUpdate = {
      enable = true;
      git.credentialsFile = "/run/secrets/git-credentials";
      nixConfigFile = "/run/secrets/nix.conf";
      health.checks."10-units" = "test -z \"$(systemctl --failed --no-legend)\"";
      health.timeout = 600;
      hooks.check = "test -e /run/rollout-open";
      hooks.failure = "cp \"$NXF_RESULTS\" /run/rollout-paused";
      hooks.timeout = 30;
      strategy = "flag";
      inputs.work = "off";
    };
  };

  plain = system {
    services.nxf = {
      flake = "/srv/machine";
      autoUpdate = {
        enable = true;
        schedule = "hourly";
        randomizedDelay = 1200;
        fixedDelay = false;
        updateTimeout = 2700;
        git.identity = null;
      };
    };
  };

  # The command alone, with no timer.
  command = system { services.nxf.enable = true; };

  unit = config: name: config.systemd.units.${name}.text;

  # The messages of the assertions a configuration fails, as JSON.
  refusals =
    config:
    builtins.toJSON (
      map (assertion: assertion.message) (
        builtins.filter (assertion: !assertion.assertion) config.assertions
      )
    );

  # Whether the types of the options take a configuration.
  accepts =
    module: (builtins.tryEval (builtins.deepSeq (system module).services.nxf.autoUpdate true)).success;

  autoUpdateWith = autoUpdate: {
    services.nxf = {
      autoUpdate = {
        enable = true;
      }
      // autoUpdate;
    };
  };

  # The sudo of the system is the one of sudo-rs.
  sudoRs = {
    security.sudo.enable = false;
    security.sudo-rs.enable = true;
  };
  withSudoRs = system {
    imports = [
      sudoRs
      (autoUpdateWith { })
    ];
  };

  # The module is imported and off: nothing it asserts may apply.
  disabled = system { security.sudo.enable = false; };
  noSudo = system {
    imports = [ (autoUpdateWith { }) ];
    security.sudo.enable = false;
  };
  noFlake = system {
    imports = [ (autoUpdateWith { }) ];
    services.nxf.flake = "";
  };
  storeToken = system (autoUpdateWith {
    git.credentialsFile = builtins.toFile "git-credentials" "https://machine:token@git.example.org";
  });
  storeNixConfig = system (autoUpdateWith {
    nixConfigFile = builtins.toFile "nix.conf" "access-tokens = github.com=token";
  });
  pathNixConfig = system (autoUpdateWith {
    nixConfigFile = /. + "/run/secrets/nix.conf";
  });
  pathToken = system (autoUpdateWith {
    git.credentialsFile = /. + "/run/secrets/git-credentials";
  });
  # The machine's own Git settings come before the credentials file.
  gitSettings = system (autoUpdateWith {
    git.config = {
      "credential.https://git.example.org.helper" = "/run/helper forgejo";
      "credential.https://git.example.org.useHttpPath" = true;
      "url.ssh://git@git.example.org/.insteadOf" = [
        "https://git.example.org/a/"
        "https://git.example.org/b/"
      ];
    };
    git.credentialsFile = "/run/secrets/git-credentials";
  });
  gitConfigFile = system (autoUpdateWith {
    git.configFile = "/etc/nixos/git.config";
  });
  gitBoth = system (autoUpdateWith {
    git.config."core.askPass" = "";
    git.configFile = "/etc/nixos/git.config";
  });
in
pkgs.runCommand "nxf-module-check"
  {
    rootService = unit root "nxf-auto-update.service";
    rootTimer = unit root "nxf-auto-update.timer";
    plainService = unit plain "nxf-auto-update.service";
    plainTimer = unit plain "nxf-auto-update.timer";
    permissions = root.systemd.services.nxf-permissions.script;
    plainPermissions = plain.systemd.services.nxf-permissions.script;
    permissionsUnit = unit root "nxf-permissions.service";
    gitconfig = root.environment.etc.gitconfig.source;
    plainGitconfig = plain.environment.etc.gitconfig.source;
    commandGitconfig = command.environment.etc.gitconfig.source;
    tmpfiles = builtins.concatStringsSep "\n" root.systemd.tmpfiles.rules;
    rootGroup = builtins.toJSON (builtins.hasAttr "nxf" root.users.groups);
    commandGroup = builtins.toJSON (builtins.hasAttr "nxf" command.users.groups);
    rootUser = root.users.users.nxf.group;
    # What nxf reads from the configuration in the checkout.
    rootStrategies = builtins.toJSON {
      inherit (root.services.nxf.autoUpdate) strategy inputs;
    };
    plainStrategies = builtins.toJSON {
      inherit (plain.services.nxf.autoUpdate) strategy inputs;
    };
    rootHome = root.users.users.nxf.home;
    rootCreateHome = builtins.toJSON root.users.users.nxf.createHome;
    # Only the user nxf has sudo, and the group has none.
    rootSudo = builtins.toJSON (
      builtins.any (
        rule: rule.users == [ "nxf" ] && (builtins.head rule.commands).options == [ "NOPASSWD" ]
      ) root.security.sudo.extraRules
    );
    commandSudo = builtins.toJSON (
      builtins.any (rule: rule.users == [ "nxf" ]) command.security.sudo.extraRules
    );
    groupSudo = builtins.toJSON (
      builtins.any (rule: rule ? groups && builtins.elem "nxf" rule.groups) (
        root.security.sudo.extraRules ++ command.security.sudo.extraRules
      )
    );
    # The socket and the unit of each connection, for the machine with only the command too.
    rootSocket = unit root "nxf.socket";
    commandSocket = unit command "nxf.socket";
    rootTask = unit root "nxf@.service";
    commandTask = unit command "nxf@.service";
    plainTask = unit plain "nxf@.service";
    rootRefusals = refusals root;
    plainRefusals = refusals plain;
    commandRefusals = refusals command;
    sudoRsRefusals = refusals withSudoRs;
    disabledRefusals = refusals disabled;
    noSudoRefusals = refusals noSudo;
    noFlakeRefusals = refusals noFlake;
    storeTokenRefusals = refusals storeToken;
    pathTokenRefusals = refusals pathToken;
    storeNixConfigRefusals = refusals storeNixConfig;
    pathNixConfigRefusals = refusals pathNixConfig;
    gitSettingsService = unit gitSettings "nxf-auto-update.service";
    gitSettingsTask = unit gitSettings "nxf@.service";
    gitConfigFileService = unit gitConfigFile "nxf-auto-update.service";
    gitBothRefusals = refusals gitBoth;
    sudoRsRule = builtins.toJSON (
      builtins.any (rule: rule.users == [ "nxf" ]) withSudoRs.security.sudo-rs.extraRules
    );
    sudoDisabledRule = builtins.toJSON (
      builtins.any (rule: rule.users == [ "nxf" ]) withSudoRs.security.sudo.extraRules
    );
    durationsAccepted = builtins.toJSON (
      accepts (autoUpdateWith {
        randomizedDelay = 0;
        updateTimeout = 60;
      })
    );
    systemdStringRefused = builtins.toJSON (
      accepts (autoUpdateWith {
        randomizedDelay = "20min";
      })
    );
    zeroTimeoutRefused = builtins.toJSON (
      accepts (autoUpdateWith {
        health.timeout = 0;
      })
    );
    commandHasTimer = builtins.toJSON (builtins.hasAttr "nxf-auto-update" command.systemd.timers);
    healthCheck = root.environment.etc."nxf/health.d/10-units".source;
    healthSettings = root.environment.etc."nxf/health.conf".text;
    checkHook = root.environment.etc."nxf/hooks/check".source;
    failureHook = root.environment.etc."nxf/hooks/failure".source;
    plainEtc = builtins.concatStringsSep " " (builtins.attrNames plain.environment.etc);
    passAsFile = [
      "healthSettings"
      "gitSettingsService"
      "gitSettingsTask"
      "gitConfigFileService"
      "rootService"
      "rootTimer"
      "plainService"
      "plainTimer"
      "rootSocket"
      "commandSocket"
      "rootTask"
      "commandTask"
      "plainTask"
      "permissions"
      "plainPermissions"
      "permissionsUnit"
      "tmpfiles"
    ];
  }
  ''
    has() { grep --quiet --fixed-strings -- "$2" "$1" || { echo "missing in $1: $2"; cat "$1"; exit 1; }; }
    lacks() { ! grep --quiet --fixed-strings -- "$2" "$1" || { echo "unexpected in $1: $2"; cat "$1"; exit 1; }; }

    has "$rootServicePath" 'User=nxf'
    has "$rootServicePath" 'bin/nxf auto-update'
    has "$rootServicePath" '"NXF_FLAKE=/etc/nixos"'
    has "$rootServicePath" '"NXF_STATE=/var/lib/nxf"'
    has "$rootServicePath" '"GIT_COMMITTER_NAME=nxf"'
    # No e-mail by default: the variable is there and empty.
    has "$rootServicePath" '"GIT_COMMITTER_EMAIL="'
    has "$rootServicePath" '"GIT_CONFIG_COUNT=1"'
    has "$rootServicePath" '"GIT_CONFIG_KEY_0=credential.helper"'
    has "$rootServicePath" '"GIT_CONFIG_VALUE_0=store --file=/run/secrets/git-credentials"'
    has "$rootServicePath" '"NIX_CONFIG=!include /run/secrets/nix.conf"'
    # The times are in /etc, which the switch replaces; the unit keeps running.
    lacks "$rootServicePath" 'NXF_HEALTH'
    has "$healthSettingsPath" 'timeout=600'
    has "$healthSettingsPath" 'interval=10'
    has "$rootServicePath" 'X-StopOnRemoval=false'
    has "$rootServicePath" 'X-RestartIfChanged=false'
    test -x "$healthCheck"
    # Lines that modules add to one check must each succeed.
    has "$healthCheck" 'set -e'
    test -x "$checkHook"
    has "$checkHook" 'set -e'
    has "$checkHook" 'test -e /run/rollout-open'
    test -x "$failureHook"
    has "$failureHook" 'cp "$NXF_RESULTS" /run/rollout-paused'
    has "$rootServicePath" '"NXF_HOOK_TIMEOUT=30"'
    has "$plainServicePath" '"NXF_HOOK_TIMEOUT=60"'
    case " $plainEtc " in *" nxf/"*) echo "unexpected scripts: $plainEtc"; exit 1 ;; esac
    has "$healthCheck" 'systemctl --failed --no-legend'
    # The group keeps what the update writes, and only the switch is elevated.
    has "$rootServicePath" 'Group=nxf'
    has "$rootServicePath" 'UMask=0002'
    # The user has no home; what tools write there goes to the cache.
    test "$rootHome" = /var/empty
    test "$rootCreateHome" = false
    has "$rootServicePath" '"HOME=/var/cache/nxf"'
    has "$rootServicePath" '"XDG_CACHE_HOME=/var/cache/nxf"'
    has "$rootServicePath" 'CacheDirectory=nxf'
    has "$rootServicePath" 'CacheDirectoryMode=0750'
    has "$rootServicePath" '/run/wrappers'
    has "$rootServicePath" 'nxf-permissions.service'
    lacks "$rootServicePath" 'StateDirectory'
    has "$permissionsPath" 'chown --recursive nxf:nxf "$state"'
    test "$rootUser" = nxf
    test "$rootStrategies" = '{"inputs":{"work":"off"},"strategy":"flag"}'
    test "$plainStrategies" = '{"inputs":{},"strategy":"report"}'
    test "$rootSudo" = true
    test "$commandSudo" = true
    test "$groupSudo" = false

    # A task a person starts runs as the user nxf, through the socket that only the group reaches.
    for socket in "$rootSocketPath" "$commandSocketPath"; do
      has "$socket" 'ListenStream=/run/nxf/nxf.sock'
      has "$socket" 'Accept=true'
      has "$socket" 'SocketMode=0660'
      has "$socket" 'SocketGroup=nxf'
    done
    for task in "$rootTaskPath" "$commandTaskPath" "$plainTaskPath"; do
      has "$task" 'User=nxf'
      has "$task" 'Group=nxf'
      has "$task" 'UMask=0002'
      has "$task" 'StandardInput=socket'
      has "$task" 'StandardOutput=socket'
      has "$task" 'bin/nxf serve'
      has "$task" 'CacheDirectory=nxf'
      has "$task" 'X-StopOnRemoval=false'
      has "$task" 'X-RestartIfChanged=false'
      has "$task" '"HOME=/var/cache/nxf"'
    done
    # The environment is that of the timer's unit: a task is the same by hand and by the timer.
    for variable in 'NXF_FLAKE=/etc/nixos' 'NXF_STATE=/var/lib/nxf' 'GIT_COMMITTER_NAME=nxf' \
      'GIT_CONFIG_VALUE_0=store --file=/run/secrets/git-credentials' \
      'NIX_CONFIG=!include /run/secrets/nix.conf' 'GIT_TERMINAL_PROMPT=0' 'NXF_HOOK_TIMEOUT=30'; do
      has "$rootTaskPath" "\"$variable\""
      has "$rootServicePath" "\"$variable\""
    done
    has "$plainTaskPath" '"NXF_FLAKE=/srv/machine"'
    has "$tmpfilesPath" 'd /var/lib/nxf 2775 nxf nxf -'
    has "$tmpfilesPath" 'd /var/lib/nxf/systems 2775 nxf nxf -'
    has "$permissionsUnitPath" 'Type=oneshot'
    has "$permissionsPath" 'chown nxf:nxf "$flake"'
    has "$permissionsPath" 'chmod 2775 "$flake"'
    has "$permissionsPath" 'core.sharedRepository group'
    # Git rewrites its configuration as root, so the owner is set after it.
    line() { grep --line-number --fixed-strings -- "$1" "$permissionsPath" | cut -d: -f1; }
    test "$(line 'core.sharedRepository group')" -lt "$(line 'chown --recursive nxf:nxf "$flake/.git"')"
    has "$permissionsPath" "flake=/etc/nixos"
    test "$rootGroup" = true
    test "$commandGroup" = true
    test "$commandHasTimer" = false
    # Git trusts the checkout the user nxf owns, for root and every member.
    has "$gitconfig" 'directory = "/etc/nixos"'
    has "$commandGitconfig" 'directory = "/etc/nixos"'
    has "$rootTimerPath" 'OnCalendar=*-*-* 00/6:00:00'
    has "$rootTimerPath" 'RandomizedDelaySec=3600s'
    has "$rootTimerPath" 'FixedRandomDelay=true'
    has "$rootTimerPath" 'Persistent=true'
    # A oneshot is starting for as long as it runs, so this ends the update.
    has "$rootServicePath" 'Type=oneshot'
    has "$rootServicePath" 'TimeoutStartSec=10800s'

    has "$plainServicePath" 'User=nxf'
    has "$plainServicePath" '"NXF_FLAKE=/srv/machine"'
    lacks "$plainServicePath" 'GIT_COMMITTER_EMAIL'
    lacks "$plainServicePath" 'GIT_CONFIG_COUNT'
    lacks "$plainServicePath" 'NIX_CONFIG'
    has "$plainPermissionsPath" "flake=/srv/machine"
    has "$plainGitconfig" 'directory = "/srv/machine"'
    has "$plainTimerPath" 'OnCalendar=hourly'
    has "$plainTimerPath" 'RandomizedDelaySec=1200s'
    has "$plainTimerPath" 'FixedRandomDelay=false'
    has "$plainServicePath" 'TimeoutStartSec=2700s'

    # A configuration that cannot work is refused with the option and the fix.
    test "$rootRefusals" = '[]'
    test "$plainRefusals" = '[]'
    test "$commandRefusals" = '[]'
    test "$sudoRsRefusals" = '[]'
    test "$disabledRefusals" = '[]'
    test "$noSudoRefusals" = '["services.nxf needs sudo: the user nxf switches the system with it. Set security.sudo.enable or security.sudo-rs.enable to true."]'
    test "$noFlakeRefusals" = '["services.nxf.autoUpdate.enable needs services.nxf.flake: set it to the directory of the machine flake, such as \"/etc/nixos\"."]'
    test "$storeTokenRefusals" = '["services.nxf.autoUpdate.git.credentialsFile is in the Nix store, where everyone can read the tokens: set it to a path outside the store, such as \"/run/secrets/nxf-git-credentials\"."]'
    test "$pathTokenRefusals" = '["services.nxf.autoUpdate.git.credentialsFile is a Nix path, which Nix copies into the store, where everyone can read the tokens: give it as a string, such as \"/run/secrets/nxf-git-credentials\"."]'
    test "$storeNixConfigRefusals" = '["services.nxf.autoUpdate.nixConfigFile is in the Nix store, where everyone can read the tokens: set it to a path outside the store, such as \"/run/secrets/nxf-nix.conf\"."]'
    test "$gitBothRefusals" = '["services.nxf.autoUpdate.git.config and git.configFile are both set: give the settings in one of them."]'
    # Each setting is one numbered variable, a list one per value, the credentials file last.
    for service in "$gitSettingsServicePath" "$gitSettingsTaskPath"; do
      has "$service" '"GIT_CONFIG_COUNT=5"'
      has "$service" '"GIT_CONFIG_VALUE_4=store --file=/run/secrets/git-credentials"'
      has "$service" '=credential.https://git.example.org.helper"'
      has "$service" '=/run/helper forgejo"'
      has "$service" '=credential.https://git.example.org.useHttpPath"'
      has "$service" '=true"'
      has "$service" '=https://git.example.org/a/"'
      has "$service" '=https://git.example.org/b/"'
    done
    has "$gitConfigFileServicePath" '"GIT_CONFIG_COUNT=1"'
    has "$gitConfigFileServicePath" '"GIT_CONFIG_KEY_0=include.path"'
    has "$gitConfigFileServicePath" '"GIT_CONFIG_VALUE_0=/etc/nixos/git.config"'
    test "$pathNixConfigRefusals" = '["services.nxf.autoUpdate.nixConfigFile is a Nix path, which Nix copies into the store, where everyone can read the tokens: give it as a string, such as \"/run/secrets/nxf-nix.conf\"."]'
    # The rule for the user goes to the sudo that is enabled.
    test "$sudoRsRule" = true
    test "$sudoDisabledRule" = false
    # Every duration is a number of seconds.
    test "$durationsAccepted" = true
    test "$systemdStringRefused" = false
    test "$zeroTimeoutRefused" = false

    touch $out
  ''
